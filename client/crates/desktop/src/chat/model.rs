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

use agenthub_core::api::Turn;
use gpui::{AppContext, Context, Entity, SharedString};

use super::{
    prepare::{BlockCache, PrepareContext, estimate_weight, turn_rows},
    source::TurnSource,
    view::{ChatEvent, ChatView},
};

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
    source: Arc<dyn TurnSource>,
    context: PrepareContext,
    slots: HashMap<SharedString, TurnSlot>,
    loading: HashSet<SharedString>,
    visible: (usize, usize),
    /// Bumped when another conversation is opened, so late results of the old one are dropped.
    generation: u64,
}

impl ConversationModel {
    pub fn new(view: Entity<ChatView>, source: Arc<dyn TurnSource>, cx: &mut Context<Self>) -> Self {
        cx.subscribe(&view, |this, _, event, cx| match event {
            ChatEvent::Viewport { first, last } => this.viewport(*first, *last, cx),
            ChatEvent::ToggleFold { turn, group } => this.toggle(turn, group.clone(), cx),
            ChatEvent::Answer { .. } | ChatEvent::OpenLink(_) => {}
        })
        .detach();
        Self {
            view,
            source,
            context: PrepareContext::default(),
            slots: HashMap::new(),
            loading: HashSet::new(),
            visible: (usize::MAX, usize::MAX),
            generation: 0,
        }
    }

    pub fn view(&self) -> &Entity<ChatView> {
        &self.view
    }

    /// Turns whose rows are in memory.
    pub fn loaded_count(&self) -> usize {
        self.slots.len()
    }

    /// Shows the conversation of `source`, scrolled to its end.
    pub fn open(&mut self, source: Arc<dyn TurnSource>, cx: &mut Context<Self>) {
        self.generation += 1;
        self.source = source;
        self.slots.clear();
        self.loading.clear();
        self.context = PrepareContext::default();
        self.visible = (usize::MAX, usize::MAX);
        let index = self.source.index();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let index = match index.await {
                Ok(index) => index,
                Err(e) => {
                    log::error!("loading the conversation's turns: {e}");
                    return;
                }
            };
            let turns = index.into_iter().map(|s| (s.id, estimate_weight(s.weight))).collect();
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.view.update(cx, |view, cx| view.reset(turns, cx));
                }
            })
            .ok();
        })
        .detach();
    }

    /// The conversation's index grew (older history or new turns arrived): adds the turns the view does not know.
    pub fn refresh_index(&mut self, cx: &mut Context<Self>) {
        let index = self.source.index();
        let generation = self.generation;
        cx.spawn(async move |this, cx| {
            let Ok(index) = index.await.inspect_err(|e| log::error!("refreshing the conversation's turns: {e}")) else {
                return;
            };
            this.update(cx, |this, cx| {
                if this.generation == generation {
                    this.merge_index(index, cx);
                }
            })
            .ok();
        })
        .detach();
    }

    fn merge_index(&mut self, index: Vec<super::source::TurnSummary>, cx: &mut Context<Self>) {
        let first_known = self.view.read(cx).turn_id(0);
        let older = match first_known {
            Some(first) => index.iter().position(|s| s.id == first).unwrap_or(0),
            None => index.len(),
        };
        let entry = |s: &super::source::TurnSummary| (s.id.clone(), estimate_weight(s.weight));
        let before: Vec<_> = index[..older].iter().map(entry).collect();
        let newer: Vec<_> = index[older..].iter().filter(|s| self.view.read(cx).turn_by_id(&s.id).is_none()).map(entry).collect();
        self.view.update(cx, |view, cx| {
            view.prepend_turns(before, cx);
            for (id, estimate) in newer {
                view.push_turn(id, estimate, cx);
            }
        });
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
        for turn in far {
            let id = self.view.read(cx).turn_id(turn);
            if let Some(id) = id {
                self.slots.remove(&id);
            }
            self.view.update(cx, |view, cx| view.unload_turn(turn, cx));
        }
    }

    fn load(&mut self, ids: Vec<SharedString>, cx: &mut Context<Self>) {
        self.loading.extend(ids.iter().cloned());
        let fetch = self.source.load(ids.clone());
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
            self.slots.insert(id, TurnSlot { turn: Some(turn), cache: Some(cache), waiting: None });
            self.view.update(cx, |view, cx| view.load_turn(index, rows, cx));
        }
    }

    /// A turn started, grew or finished. Turns far from the reader are left to be loaded when the reader comes back.
    pub fn turn_changed(&mut self, turn: Arc<Turn>, cx: &mut Context<Self>) {
        let id: SharedString = turn.id.as_str().into();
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
                if let Some(index) = this.view.read(cx).turn_by_id(&id) {
                    this.view.update(cx, |view, cx| view.load_turn(index, rows, cx));
                }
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

    /// Opens or closes a folded group (tool steps, thinking) and rebuilds its turn.
    fn toggle(&mut self, turn: &SharedString, group: SharedString, cx: &mut Context<Self>) {
        let groups = &mut self.context.unfolded.groups;
        if !groups.remove(&group) {
            groups.insert(group);
        }
        if let Some(t) = self.slots.get(turn).and_then(|s| s.turn.clone()) {
            self.turn_changed(t, cx);
        }
    }
}
