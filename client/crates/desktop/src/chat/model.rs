//! The turns of the open conversation that are near the reader: loaded from a [`TurnSource`] and turned into rows on
//! background threads, then handed to the [`ChatView`]. Turns far from the reader are dropped again, so memory does
//! not grow with the length of the conversation.
//!
//! While a turn's rows are being built, newer versions of that turn wait; only the newest is built next, so a fast
//! stream skips intermediate states instead of queueing them.

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
};

use agenthub_core::api::{TurnPage, Turn};
use gpui::{AppContext, Context, Entity, SharedString};

use super::{
    prepare::{BlockCache, PrepareContext, estimate_weight, part_key, turn_rows, turn_state},
    row::TurnState,
    source::{SourceError, TurnSource, TurnSummary},
    view::{ChatEvent, ChatView},
};

/// Whether the conversation's list of turns is there.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum IndexStatus {
    Loading,
    Ready,
    Failed(SharedString),
}

/// Turns loaded before and after the visible ones, so scrolling finds them ready.
const KEEP_AROUND: usize = 40;
/// Turns farther than this from the visible ones are dropped.
const DROP_BEYOND: usize = 100;
/// Turns asked for at once.
const LOAD_CHUNK: usize = 20;

#[derive(Default)]
struct TurnSlot {
    turn: Option<Arc<Turn>>,
    cache: Option<BlockCache>,
    waiting: Option<Arc<Turn>>,
}

pub struct ConversationModel {
    view: Entity<ChatView>,
    /// The open conversation's turns; `None` until one is opened.
    source: Option<Arc<dyn TurnSource>>,
    context: PrepareContext,
    slots: HashMap<SharedString, TurnSlot>,
    loading: HashSet<SharedString>,
    visible: (usize, usize),
    /// Bumped when another conversation is opened, so late results of the old one are dropped.
    generation: u64,
    /// The state of every turn, loaded or not, for the stop button, the queue and "Continue".
    states: HashMap<SharedString, TurnState>,
    index: IndexStatus,
}

impl ConversationModel {
    pub fn new(view: Entity<ChatView>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&view, |this, _, event, cx| match event {
            ChatEvent::Viewport { first, last } => this.viewport(*first, *last, cx),
            ChatEvent::ToggleFold { turn, group } => this.toggle(turn, group.clone(), cx),
            ChatEvent::ToggleStep { turn, part } => this.toggle_step(turn, part, cx),
            ChatEvent::ShowAll { turn, part } => this.show_all(turn, part, cx),
            ChatEvent::Answer { .. } | ChatEvent::Cancel { .. } | ChatEvent::Download { .. } | ChatEvent::DownloadProjectFile { .. } => {}
        })
        .detach();
        Self {
            view,
            source: None,
            context: PrepareContext::default(),
            slots: HashMap::new(),
            loading: HashSet::new(),
            visible: (usize::MAX, usize::MAX),
            generation: 0,
            states: HashMap::new(),
            index: IndexStatus::Loading,
        }
    }

    /// Turns whose rows are in memory.
    pub fn loaded_count(&self) -> usize {
        self.slots.len()
    }

    pub fn index_status(&self) -> &IndexStatus {
        &self.index
    }

    /// Turns that are running now.
    pub fn running_turns(&self) -> Vec<SharedString> {
        self.states.iter().filter(|(_, s)| **s == TurnState::Running).map(|(id, _)| id.clone()).collect()
    }

    pub fn queued_count(&self) -> usize {
        self.states.values().filter(|s| **s == TurnState::Queued).count()
    }

    /// The newest turn and its state.
    pub fn last_turn(&self, cx: &gpui::App) -> Option<(SharedString, TurnState)> {
        let view = self.view.read(cx);
        let id = view.turn_id(view.turn_count().checked_sub(1)?)?;
        let state = self.states.get(&id).copied().unwrap_or(TurnState::Done);
        Some((id, state))
    }

    /// Shows the conversation of `source`, scrolled to its end.
    pub fn open(&mut self, source: Arc<dyn TurnSource>, cx: &mut Context<Self>) {
        self.generation += 1;
        self.source = Some(source);
        self.slots.clear();
        self.loading.clear();
        self.states.clear();
        self.context = PrepareContext::default();
        self.visible = (usize::MAX, usize::MAX);
        self.index = IndexStatus::Loading;
        self.view.update(cx, |view, cx| view.reset(Vec::new(), cx));
        self.fetch_index(cx);
        cx.notify();
    }

    /// Shows no conversation.
    pub fn close(&mut self, cx: &mut Context<Self>) {
        self.generation += 1;
        self.source = None;
        self.slots.clear();
        self.loading.clear();
        self.states.clear();
        self.context = PrepareContext::default();
        self.visible = (usize::MAX, usize::MAX);
        self.index = IndexStatus::Ready;
        self.view.update(cx, |view, cx| view.reset(Vec::new(), cx));
        cx.notify();
    }

    /// Reads the list of turns again, after the client stored more of the conversation's history.
    pub fn refresh_index(&mut self, cx: &mut Context<Self>) {
        self.fetch_index(cx);
    }

    fn fetch_index(&mut self, cx: &mut Context<Self>) {
        let Some(index) = self.source.as_ref().map(|s| s.index()) else { return };
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let index = index.await;
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.index_arrived(index, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn index_arrived(&mut self, index: Result<Vec<TurnSummary>, SourceError>, cx: &mut Context<Self>) {
        let index = match index {
            Ok(index) => index,
            Err(e) => {
                log::warn!("the conversation's turns could not be listed: {e}");
                if self.view.read(cx).turn_count() == 0 {
                    self.index = IndexStatus::Failed(e.0.into());
                }
                cx.notify();
                return;
            }
        };
        for summary in &index {
            self.states.entry(summary.id.clone()).or_insert(summary.state);
        }
        let turns: Vec<(SharedString, f32)> = index.into_iter().map(|s| (s.id, estimate_weight(s.weight))).collect();
        let first = self.view.read(cx).turn_count() == 0;
        self.view.update(cx, |view, cx| if first { view.reset(turns, cx) } else { view.reindex(turns, cx) });
        self.index = IndexStatus::Ready;
        cx.notify();
    }

    /// The server's newest turns, after the local store's were shown.
    pub fn newest(&mut self, page: &TurnPage, cx: &mut Context<Self>) {
        for turn in &page.turns {
            self.turn_changed(turn.clone(), cx);
        }
    }

    fn viewport(&mut self, first: usize, last: usize, cx: &mut Context<Self>) {
        self.visible = (first, last);
        let count = self.view.read(cx).turn_count();
        if count == 0 {
            return;
        }
        let want = first.saturating_sub(KEEP_AROUND)..(last + KEEP_AROUND + 1).min(count);
        self.drop_far(first, last, cx);
        let view = self.view.read(cx);
        let missing: Vec<SharedString> = want
            .filter(|&t| !view.is_loaded(t))
            .filter_map(|t| view.turn_id(t))
            .filter(|id| !self.loading.contains(id) && !self.slots.contains_key(id))
            .collect();
        for chunk in missing.chunks(LOAD_CHUNK) {
            self.load(chunk.to_vec(), cx);
        }
    }

    fn is_near(&self, turn: usize) -> bool {
        let (first, last) = self.visible;
        first != usize::MAX && turn + DROP_BEYOND >= first && turn <= last + DROP_BEYOND
    }

    fn drop_far(&mut self, first: usize, last: usize, cx: &mut Context<Self>) {
        let far: Vec<usize> = self
            .view
            .read(cx)
            .loaded_turns()
            .into_iter()
            .filter(|&t| t + DROP_BEYOND < first || t > last + DROP_BEYOND)
            .collect();
        if far.is_empty() {
            return;
        }
        for &turn in &far {
            if let Some(id) = self.view.read(cx).turn_id(turn) {
                self.slots.remove(&id);
            }
        }
        self.view.update(cx, |view, cx| view.unload_turns(&far, cx));
    }

    fn load(&mut self, ids: Vec<SharedString>, cx: &mut Context<Self>) {
        let Some(fetch) = self.source.as_ref().map(|s| s.load(ids.clone())) else { return };
        self.loading.extend(ids.iter().cloned());
        let context = self.context.clone();
        let generation = self.generation;
        let prepared = cx.background_spawn(async move {
            let turns = fetch.await?;
            Ok::<_, super::source::SourceError>(
                turns
                    .into_iter()
                    .map(|turn| {
                        let mut cache = BlockCache::default();
                        let rows = turn_rows(&turn, &context, &mut cache);
                        (turn, rows, cache)
                    })
                    .collect::<Vec<_>>(),
            )
        });
        cx.spawn(async move |this, cx| {
            let result = prepared.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                for id in &ids {
                    this.loading.remove(id);
                }
                match result {
                    Ok(prepared) => this.show_loaded(prepared, cx),
                    Err(e) => log::error!("loading turns: {e}"),
                }
            })
            .ok();
        })
        .detach();
    }

    fn show_loaded(&mut self, prepared: Vec<(Arc<Turn>, Vec<Arc<super::row::Row>>, BlockCache)>, cx: &mut Context<Self>) {
        for (turn, rows, cache) in prepared {
            let id: SharedString = turn.id.as_str().into();
            let Some(index) = self.view.read(cx).turn_by_id(&id) else { continue };
            if !self.is_near(index) {
                continue;
            }
            self.slots.insert(id.clone(), TurnSlot { turn: Some(turn), cache: Some(cache), waiting: None });
            self.view.update(cx, |view, cx| view.load_turn(id, rows, cx));
        }
    }

    /// A turn started, grew or finished. Turns far from the reader are left to be loaded when the reader comes back.
    pub fn turn_changed(&mut self, turn: Arc<Turn>, cx: &mut Context<Self>) {
        let id: SharedString = turn.id.as_str().into();
        let state = turn_state(&turn.status);
        if self.states.insert(id.clone(), state) != Some(state) {
            cx.notify();
        }
        let estimate = estimate_weight(turn.prompt.len() as u32);
        let index = match self.view.read(cx).turn_by_id(&id) {
            Some(index) => index,
            None => self.view.update(cx, |view, cx| view.push_turn(id.clone(), estimate, cx)),
        };
        if !self.is_near(index) && !self.view.read(cx).is_loaded(index) {
            return;
        }
        let slot = self.slots.entry(id.clone()).or_insert_with(|| TurnSlot { cache: Some(BlockCache::default()), ..TurnSlot::default() });
        slot.turn = Some(turn.clone());
        match slot.cache.take() {
            Some(cache) => self.prepare_one(id, turn, cache, cx),
            None => slot.waiting = Some(turn),
        }
    }

    fn prepare_one(&mut self, id: SharedString, turn: Arc<Turn>, mut cache: BlockCache, cx: &mut Context<Self>) {
        let context = self.context.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            let rows = turn_rows(&turn, &context, &mut cache);
            (rows, cache)
        });
        cx.spawn(async move |this, cx| {
            let (rows, cache) = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                if !this.slots.contains_key(&id) {
                    return;
                }
                let shown = id.clone();
                this.view.update(cx, |view, cx| view.load_turn(shown, rows, cx));
                let Some(slot) = this.slots.get_mut(&id) else { return };
                match slot.waiting.take() {
                    Some(next) => this.prepare_one(id, next, cache, cx),
                    None => slot.cache = Some(cache),
                }
            })
            .ok();
        })
        .detach();
    }

    /// Opens or closes a folded group (tool calls, thinking, file list) and rebuilds its turn.
    fn toggle(&mut self, turn: &SharedString, group: SharedString, cx: &mut Context<Self>) {
        let groups = &mut self.context.toggled;
        if !groups.remove(&group) {
            groups.insert(group);
        }
        self.rebuild(turn, cx);
    }

    fn rebuild(&mut self, turn: &SharedString, cx: &mut Context<Self>) {
        if let Some(t) = self.slots.get(turn).and_then(|s| s.turn.clone()) {
            self.turn_changed(t, cx);
        }
    }

    fn toggle_step(&mut self, turn: &SharedString, part: &SharedString, cx: &mut Context<Self>) {
        let key = part_key(turn, part);
        let steps = &mut self.context.open_steps;
        if !steps.remove(&key) {
            steps.insert(key);
        }
        self.rebuild(turn, cx);
    }

    /// Shows a long tool output whole (fetching it first when the server shortened it), or shortens it again.
    fn show_all(&mut self, turn: &SharedString, part: &SharedString, cx: &mut Context<Self>) {
        let key = part_key(turn, part);
        if self.context.whole_outputs.remove(&key) {
            self.rebuild(turn, cx);
            return;
        }
        self.context.whole_outputs.insert(key.clone());
        let shortened = self.slots.get(turn).and_then(|s| s.turn.as_ref()).is_some_and(|t| is_shortened(t, part));
        if !shortened || self.context.full_outputs.contains_key(&key) {
            self.rebuild(turn, cx);
            return;
        }
        let Some(fetch) = self.source.as_ref().map(|s| s.full_output(turn.clone(), part.clone())) else { return };
        self.context.fetching.insert(key.clone());
        self.rebuild(turn, cx);
        let (turn, generation) = (turn.clone(), self.generation);
        cx.spawn(async move |this, cx| {
            let result = fetch.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                this.context.fetching.remove(&key);
                match result {
                    Ok(output) => {
                        this.context.full_outputs.insert(key, output);
                    }
                    Err(e) => {
                        log::warn!("the full tool output could not be loaded: {e}");
                        this.context.whole_outputs.remove(&key);
                    }
                }
                this.rebuild(&turn, cx);
            })
            .ok();
        })
        .detach();
    }
}

/// Whether the server sent only the start of this tool part's output.
fn is_shortened(turn: &Turn, part: &str) -> bool {
    turn.responses
        .iter()
        .flat_map(|r| &r.parts)
        .any(|p| matches!(p, agenthub_core::api::Part::Tool(t) if t.id == part && t.truncated))
}
