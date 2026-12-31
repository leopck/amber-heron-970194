//! The turns of the open conversation, turned into rows on background threads and handed to the [`ChatView`].
//!
//! While a turn's rows are being built, newer versions of that turn wait; only the newest is built next, so a fast
//! stream skips intermediate states instead of queueing them.

use std::{collections::HashMap, sync::Arc};

use agenthub_core::api::Turn;
use gpui::{AppContext, Context, Entity, SharedString};

use super::{
    prepare::{BlockCache, PrepareContext, Unfolded, turn_rows},
    row::Row,
    view::ChatView,
};
#[derive(Default)]
struct TurnSlot {
    turn: Option<Arc<Turn>>,
    cache: Option<BlockCache>,
    waiting: Option<Arc<Turn>>,
}

pub struct ConversationModel {
    view: Entity<ChatView>,
    context: PrepareContext,
    slots: HashMap<SharedString, TurnSlot>,
    /// Bumped when another conversation is opened, so late results of the old one are dropped.
    generation: u64,
}

type Prepared = Vec<(SharedString, Vec<Arc<Row>>, BlockCache)>;

impl ConversationModel {
    pub fn new(view: Entity<ChatView>) -> Self {
        Self { view, context: PrepareContext::default(), slots: HashMap::new(), generation: 0 }
    }

    pub fn view(&self) -> &Entity<ChatView> {
        &self.view
    }

    /// Shows these turns (oldest first) instead of whatever was open.
    pub fn open(&mut self, turns: Vec<Arc<Turn>>, has_earlier: bool, cx: &mut Context<Self>) {
        self.generation += 1;
        self.slots.clear();
        self.context.unfolded = Unfolded::default();
        self.prepare_many(turns, cx, move |view, rows, cx| view.replace(rows, has_earlier, cx));
    }

    /// Adds older turns (oldest first) in front.
    pub fn prepend(&mut self, turns: Vec<Arc<Turn>>, has_earlier: bool, cx: &mut Context<Self>) {
        self.prepare_many(turns, cx, move |view, rows, cx| view.prepend(rows, has_earlier, cx));
    }

    fn prepare_many(
        &mut self,
        turns: Vec<Arc<Turn>>,
        cx: &mut Context<Self>,
        apply: impl FnOnce(&mut ChatView, Vec<(SharedString, Vec<Arc<Row>>)>, &mut Context<ChatView>) + 'static,
    ) {
        for turn in &turns {
            let slot = self.slots.entry(turn.id.as_str().into()).or_default();
            slot.turn = Some(turn.clone());
        }
        let context = self.context.clone();
        let generation = self.generation;
        let task = cx.background_spawn(async move {
            turns
                .iter()
                .map(|turn| {
                    let mut cache = BlockCache::default();
                    let rows = turn_rows(turn, &context, &mut cache);
                    (SharedString::from(turn.id.clone()), rows, cache)
                })
                .collect::<Prepared>()
        });
        cx.spawn(async move |this, cx| {
            let prepared = task.await;
            this.update(cx, |this, cx| {
                if this.generation != generation {
                    return;
                }
                let mut rows = Vec::with_capacity(prepared.len());
                for (id, turn_rows, cache) in prepared {
                    if let Some(slot) = this.slots.get_mut(&id) {
                        slot.cache = Some(cache);
                    }
                    rows.push((id, turn_rows));
                }
                this.view.update(cx, |view, cx| apply(view, rows, cx));
            })
            .ok();
        })
        .detach();
    }

    /// A turn started, grew or finished.
    pub fn turn_changed(&mut self, turn: Arc<Turn>, cx: &mut Context<Self>) {
        let id: SharedString = turn.id.as_str().into();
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
                this.view.update(cx, |view, cx| view.set_turn(id.clone(), rows, cx));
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
    pub fn toggle(&mut self, turn: &SharedString, group: SharedString, cx: &mut Context<Self>) {
        let groups = &mut self.context.unfolded.groups;
        if !groups.remove(&group) {
            groups.insert(group);
        }
        if let Some(t) = self.slots.get(turn).and_then(|s| s.turn.clone()) {
            self.turn_changed(t, cx);
        }
    }
}
