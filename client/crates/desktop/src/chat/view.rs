//! The scrolling conversation: a virtual list of the rows of loaded turns and placeholders for the others, with
//! selection across rows, follow-the-end while streaming, and a scrollbar over the whole conversation.
//!
//! Positions are anchored to list items, so loading or dropping turns away from the visible ones never moves what
//! the reader sees.

use std::{collections::HashMap, rc::Rc, sync::Arc};

use gpui::{
    App, AppContext, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FollowMode,
    InteractiveElement, IntoElement, KeyBinding, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Subscription, Window,
    actions, canvas, div, list, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, InputState};
use url::Url;

use super::{
    admission::{FrameProbe, ShapingBudget},
    items::{Item, Items, Splice},
    links::{self, LinkBase, LinkTarget},
    prepare::estimate_row,
    render,
    row::{Row, RowBody, RowKey},
    selection::{HitMap, SelectableRows, Selection, TextPoint},
};
use crate::images::ImageStore;

actions!(chat, [CopySelection, ClearSelection]);

/// Rows laid out beyond the visible area. Small, because a jump lays out the whole visible area plus this.
const OVERDRAW: Pixels = px(150.);
/// How far one autoscroll step moves while a selection is dragged past the edge.
const DRAG_SCROLL_STEP: Pixels = px(24.);
const COPY_KEY: &str = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" };
const SCROLLBAR_WIDTH: f32 = 10.0;
const THUMB_MIN: f32 = 28.0;

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(COPY_KEY, CopySelection, Some("Chat")),
        KeyBinding::new("escape", ClearSelection, Some("Chat")),
    ]);
}

/// What the reader did in the conversation; the owner of the turns acts on it.
#[derive(Clone, Debug)]
pub enum ChatEvent {
    /// A tool group, thinking or file list opened or closed; `group` is its reader-state key.
    ToggleFold { turn: SharedString, group: SharedString },
    /// A tool call opened or closed.
    ToggleStep { turn: SharedString, part: SharedString },
    /// "Show all" or "Show less" on a long tool output.
    ShowAll { turn: SharedString, part: SharedString },
    /// The answer to the agent's question, sent as the next message.
    Answer { text: SharedString },
    /// Stop a running turn or remove a queued one.
    Cancel { turn: SharedString },
    /// Fetch a file from the server with the login: `path` on the server, saved as `name`.
    Download { path: SharedString, name: SharedString },
    /// Fetch a file of the conversation's project by its workspace path.
    DownloadProjectFile { path: SharedString },
    /// Turns `first..=last` are visible: load what is near them, drop what is far.
    Viewport { first: usize, last: usize },
}

#[derive(Clone, Copy, PartialEq)]
enum Drag {
    None,
    Selecting,
    Scrollbar,
}

/// What links in the conversation resolve against.
#[derive(Clone, Debug)]
struct LinkContext {
    server: Url,
    project: Option<SharedString>,
}

impl LinkContext {
    fn base(&self) -> LinkBase<'_> {
        LinkBase { server: &self.server, project: self.project.as_deref() }
    }
}

pub struct ChatView {
    items: Items,
    list: ListState,
    selection: Selection,
    drag: Drag,
    hits: HitMap,
    images: Entity<ImageStore>,
    focus: FocusHandle,
    reported: Option<(usize, usize)>,
    /// Rows of turns waiting to be let into the list, oldest first; see [`super::admission`].
    incoming: Vec<(SharedString, Vec<Arc<Row>>)>,
    budget: ShapingBudget,
    probe: Rc<FrameProbe>,
    links: Option<LinkContext>,
    /// Where the link under the mouse leads, shown at the bottom of the conversation.
    hovered_link: Option<SharedString>,
    /// The turn whose question can be answered now.
    answerable: Option<SharedString>,
    reply: Option<(Entity<InputState>, Subscription)>,
}

impl EventEmitter<ChatEvent> for ChatView {}

impl Focusable for ChatView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

struct Rows<'a>(&'a Items);

impl SelectableRows for Rows<'_> {
    fn row_text(&self, row: usize) -> Option<&str> {
        self.0.row(row)?.copy_text()
    }
    fn joiner_before(&self, row: usize) -> &'static str {
        self.0.row(row).map_or("\n\n", |r| r.joiner_before())
    }
}

impl ChatView {
    pub fn new(images: Entity<ImageStore>, cx: &mut Context<Self>) -> Self {
        cx.observe(&images, |_, _, cx| cx.notify()).detach();
        Self {
            items: Items::default(),
            list: ListState::new(0, ListAlignment::Top, OVERDRAW),
            selection: Selection::default(),
            drag: Drag::None,
            hits: HitMap::default(),
            images,
            focus: cx.focus_handle(),
            reported: None,
            incoming: Vec::new(),
            budget: ShapingBudget::default(),
            probe: Rc::default(),
            links: None,
            hovered_link: None,
            answerable: None,
            reply: None,
        }
    }

    /// Links resolve against `server`, relative ones as files of `project`.
    pub fn set_link_base(&mut self, server: Url, project: Option<SharedString>) {
        self.links = Some(LinkContext { server, project });
    }

    /// The turn whose question the person can answer now (the last one, when nothing runs).
    pub fn set_answerable(&mut self, turn: Option<SharedString>, cx: &mut Context<Self>) {
        if self.answerable != turn {
            self.answerable = turn;
            cx.notify();
        }
    }

    pub fn set_shaping_budget(&mut self, budget: ShapingBudget) {
        self.budget = budget;
    }

    /// For `--bench-scroll`: the bytes of newly loaded text the conversation's last drawn frame shaped, and how
    /// long its render, layout and paint took. Each frame is reported once; `(0, None)` when it did not draw.
    pub fn last_frame(&self) -> (usize, Option<std::time::Duration>) {
        self.probe.take_last()
    }

    /// Whether the turns in view are all shown with their rows and nothing waits to be let in.
    pub fn is_settled(&self) -> bool {
        if !self.incoming.is_empty() {
            return false;
        }
        if self.items.turn_count() == 0 {
            return true;
        }
        let (first, last) = self.visible_turns();
        (first..=last.min(self.items.turn_count() - 1)).all(|t| self.items.is_loaded(t))
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
    }

    /// Scrolls so `turn` starts at the top.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn scroll_to_turn(&mut self, turn: usize) {
        self.list.set_follow_mode(FollowMode::Normal);
        self.list.scroll_to(ListOffset { item_ix: self.items.first_item(turn), offset_in_item: px(0.) });
    }

    /// Whether a tool output of `turn` is shown whole.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn shows_whole_output(&self, turn: &str) -> bool {
        let Some(t) = self.items.turn_by_id(turn) else { return false };
        self.items.items_of(t).filter_map(|ix| self.items.row(ix)).any(|r| {
            matches!(r.body, RowBody::ShowAll { length: super::row::OutputLength::Whole, .. })
        })
    }

    /// Whether a question in view can be answered now.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn has_answerable_question(&self) -> bool {
        let Some(t) = self.answerable.as_ref().and_then(|id| self.items.turn_by_id(id)) else { return false };
        self.items.items_of(t).filter_map(|ix| self.items.row(ix)).any(|r| matches!(r.body, RowBody::Question { .. }))
    }

    pub fn turn_count(&self) -> usize {
        self.items.turn_count()
    }

    pub fn list_state(&self) -> &ListState {
        &self.list
    }

    pub fn images(&self) -> &Entity<ImageStore> {
        &self.images
    }

    pub fn turn_by_id(&self, id: &str) -> Option<usize> {
        self.items.turn_by_id(id)
    }

    pub fn turn_id(&self, turn: usize) -> Option<SharedString> {
        self.items.turn(turn).map(|t| t.id.clone())
    }

    pub fn is_loaded(&self, turn: usize) -> bool {
        self.items.is_loaded(turn)
    }

    pub fn loaded_turns(&self) -> Vec<usize> {
        self.items.loaded_turns().collect()
    }

    /// Shows a conversation of these turns (oldest first, with estimated heights), none loaded, at its end.
    pub fn reset(&mut self, turns: Vec<(SharedString, f32)>, cx: &mut Context<Self>) {
        self.items.reset(turns);
        self.incoming.clear();
        self.list.reset(self.items.len());
        self.list.set_follow_mode(FollowMode::Tail);
        self.selection.clear();
        self.reported = None;
        cx.notify();
    }

    /// The same conversation with a newer list of turns (more history arrived): loaded turns keep their rows and
    /// the reader stays on the same row.
    pub fn reindex(&mut self, turns: Vec<(SharedString, f32)>, cx: &mut Context<Self>) {
        let following = self.list.is_following_tail();
        let top = self.list.logical_scroll_top();
        let anchor = self.items.len().checked_sub(1).map(|last| {
            let ix = top.item_ix.min(last);
            let turn = self.items.turn_of_item(ix);
            (self.items.turn(turn).map(|t| t.id.clone()), ix - self.items.first_item(turn))
        });
        self.items.rebuild(turns);
        self.list.reset(self.items.len());
        self.selection.clear();
        self.reported = None;
        if following {
            self.list.set_follow_mode(FollowMode::Tail);
        } else if let Some((Some(id), into_turn)) = anchor
            && let Some(turn) = self.items.turn_by_id(&id)
        {
            let items = self.items.items_of(turn);
            let item_ix = (items.start + into_turn).min(items.end - 1);
            self.list.scroll_to(ListOffset { item_ix, offset_in_item: top.offset_in_item });
        }
        cx.notify();
    }

    /// A new turn at the end, not loaded yet.
    pub fn push_turn(&mut self, id: SharedString, estimate: f32, cx: &mut Context<Self>) -> usize {
        let (turn, splice) = self.items.push(id, estimate);
        self.apply(splice);
        cx.notify();
        turn
    }

    /// Shows `rows` for the turn `id` once the shaping budget lets them in; a newer version of rows still waiting
    /// replaces the older one.
    pub fn load_turn(&mut self, id: SharedString, rows: Vec<Arc<Row>>, cx: &mut Context<Self>) {
        match self.incoming.iter_mut().find(|(waiting, _)| *waiting == id) {
            Some(entry) => entry.1 = rows,
            None => self.incoming.push((id, rows)),
        }
        cx.notify();
    }

    /// Lets waiting rows into the list: those of turns away from the viewport freely (they are not laid out), those
    /// near it while the frame's shaping budget lasts, and always at least one turn so the list makes progress.
    fn admit_incoming(&mut self, window: &mut Window) {
        let budget = self.budget.bytes();
        let (first, last) = if self.items.turn_count() == 0 { (0, 0) } else { self.visible_turns() };
        let viewport = self.list.viewport_bounds().size.height.as_f32();
        let mut spent = 0;
        let mut ix = 0;
        while ix < self.incoming.len() {
            let Some(turn) = self.items.turn_by_id(&self.incoming[ix].0) else {
                self.incoming.remove(ix);
                continue;
            };
            let near = turn + 1 >= first && turn <= last + 1;
            let cost = if near { self.new_text_bytes(turn, &self.incoming[ix].1, viewport) } else { 0 };
            if cost > 0 && spent > 0 && spent + cost > budget {
                ix += 1;
                continue;
            }
            let (_, rows) = self.incoming.remove(ix);
            self.show_rows(turn, rows);
            spent += cost;
        }
        self.probe.frame_started(spent);
        if !self.incoming.is_empty() {
            window.request_animation_frame();
        }
    }

    /// Bytes of text `rows` would shape in a viewport of `viewport` pixels that the turn's current rows do not
    /// already show.
    fn new_text_bytes(&self, turn: usize, rows: &[Arc<Row>], viewport: f32) -> usize {
        let old: HashMap<RowKey, &Arc<Row>> =
            self.items.items_of(turn).filter_map(|ix| self.items.row(ix)).map(|r| (r.key, r)).collect();
        let mut height = 0.;
        let mut bytes = 0;
        for row in rows {
            if height > viewport {
                break;
            }
            height += estimate_row(row);
            if !old.get(&row.key).is_some_and(|o| same(o, row)) {
                bytes += row.shaping_bytes();
            }
        }
        bytes
    }

    /// Puts `rows` in place of what `turn` shows; a turn already shown has only its changed rows replaced.
    fn show_rows(&mut self, turn: usize, rows: Vec<Arc<Row>>) {
        self.items.set_estimate(turn, super::prepare::estimate_rows(&rows));
        let anchor = self.list.logical_scroll_top();
        let before = self.items.items_of(turn);
        let old: Vec<Arc<Row>> = before.clone().filter_map(|ix| self.items.row(ix).cloned()).collect();
        let was_loaded = self.items.is_loaded(turn);
        let new_rows = rows.clone();
        let splice = self.items.load(turn, rows);
        let splice = if was_loaded { narrow(&old, &new_rows, splice) } else { Some(splice) };
        let Some(splice) = splice else { return };
        self.apply(splice.clone());
        self.keep_anchor(anchor, &splice, &new_rows, before.start);
    }

    /// Drops the rows of `turns` (ascending); they show as placeholders again.
    pub fn unload_turns(&mut self, turns: &[usize], cx: &mut Context<Self>) {
        let loaded: Vec<usize> = turns.iter().copied().filter(|&t| self.items.is_loaded(t)).collect();
        if loaded.is_empty() {
            return;
        }
        for splice in self.items.unload_many(&loaded) {
            self.apply(splice);
        }
        cx.notify();
    }

    fn apply(&mut self, splice: Splice) {
        self.list.splice(splice.range.clone(), splice.new_len);
        self.selection.rows_spliced(splice.range, splice.new_len);
    }

    /// gpui moves an anchor inside replaced items to their start. Put it back on the same row, or, for a turn that
    /// was a placeholder, on the row at the same distance into the turn.
    fn keep_anchor(&self, anchor: ListOffset, splice: &Splice, rows: &[Arc<Row>], turn_start: usize) {
        if !splice.range.contains(&anchor.item_ix) || self.list.is_following_tail() {
            return;
        }
        let target = if splice.range.start == turn_start && splice.range.len() == 1 && splice.new_len >= 1 {
            let mut offset = anchor.offset_in_item.as_f32();
            let mut ix = 0;
            while ix + 1 < rows.len() && offset > estimate_row(&rows[ix]) {
                offset -= estimate_row(&rows[ix]);
                ix += 1;
            }
            ListOffset { item_ix: turn_start + ix, offset_in_item: px(offset) }
        } else {
            let last = splice.range.start + splice.new_len.saturating_sub(1);
            ListOffset { item_ix: anchor.item_ix.min(last), offset_in_item: anchor.offset_in_item }
        };
        self.list.scroll_to(target);
    }

    /// The first and last turn in view, by item and estimated height.
    fn visible_turns(&self) -> (usize, usize) {
        let top = self.list.logical_scroll_top();
        let first = self.items.turn_of_item(top.item_ix.min(self.items.len().saturating_sub(1)));
        let height = self.list.viewport_bounds().size.height.as_f32();
        let last = self.items.turn_at(self.items.estimated_top(first) + top.offset_in_item.as_f32() + height);
        (first, last.max(first))
    }

    fn report_viewport(&mut self, cx: &mut Context<Self>) {
        if self.items.turn_count() == 0 {
            return;
        }
        let visible = self.visible_turns();
        if self.reported != Some(visible) {
            self.reported = Some(visible);
            cx.emit(ChatEvent::Viewport { first: visible.0, last: visible.1 });
        }
    }

    pub fn selected_text(&self) -> String {
        self.selection.text(&Rows(&self.items))
    }

    fn copy(&mut self, _: &CopySelection, _: &mut Window, cx: &mut Context<Self>) {
        let text = self.selected_text();
        if !text.is_empty() {
            cx.write_to_clipboard(ClipboardItem::new_string(text));
        }
    }

    fn clear_selection(&mut self, _: &ClearSelection, _: &mut Window, cx: &mut Context<Self>) {
        self.selection.clear();
        cx.notify();
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        window.focus(&self.focus, cx);
        if self.on_scrollbar(event.position) {
            self.drag = Drag::Scrollbar;
            self.scroll_to_scrollbar(event.position);
        } else if let Some(at) = self.hits.point_at(event.position) {
            self.selection.start(at);
            self.drag = Drag::Selecting;
        } else {
            self.selection.clear();
        }
        cx.notify();
    }

    fn mouse_dragged(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        match self.drag {
            Drag::None => return,
            Drag::Scrollbar => self.scroll_to_scrollbar(position),
            Drag::Selecting => {
                let viewport = self.list.viewport_bounds();
                if position.y < viewport.top() {
                    self.list.scroll_by(-DRAG_SCROLL_STEP);
                } else if position.y > viewport.bottom() {
                    self.list.scroll_by(DRAG_SCROLL_STEP);
                }
                if let Some(at) = self.hits.point_at(position) {
                    self.selection.extend_to(at);
                }
            }
        }
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        let drag = std::mem::replace(&mut self.drag, Drag::None);
        if drag != Drag::Selecting || !self.selection.is_empty() {
            return;
        }
        let Some(href) = self.link_at(event.position) else { return };
        let Some(base) = self.links.as_ref().map(LinkContext::base) else { return };
        match links::resolve(&href, base) {
            Ok(LinkTarget::Web(url)) => cx.open_url(url.as_str()),
            Ok(LinkTarget::Download { path, name }) => cx.emit(ChatEvent::Download { path: path.into(), name: name.into() }),
            // The link is part of the answer, which stays out of the log.
            Err(refused) => log::info!("not opening a link of the answer: {refused}"),
        }
    }

    /// The link target written in the answer under `position`.
    fn link_at(&self, position: Point<Pixels>) -> Option<SharedString> {
        let TextPoint { row, offset } = self.hits.point_at(position)?;
        self.items.row(row)?.selectable_text()?.link_at(offset).cloned()
    }

    /// Shows where the link under the mouse leads, or that it will not be opened.
    fn mouse_moved(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        if self.drag != Drag::None {
            return;
        }
        let described = self.link_at(event.position).and_then(|href| {
            let base = self.links.as_ref()?.base();
            Some(match links::resolve(&href, base) {
                Ok(target) => SharedString::from(target.describe(base.server)),
                Err(refused) => format!("Not opened — {href}: {refused}").into(),
            })
        });
        if described != self.hovered_link {
            self.hovered_link = described;
            cx.notify();
        }
    }

    /// The field under an answerable question, made when such a question first shows.
    fn ensure_reply(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.answerable.is_none() || self.reply.is_some() {
            return;
        }
        let input = cx.new(|cx| InputState::new(window, cx).placeholder("Type your answer…"));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, window, cx| {
            if let InputEvent::PressEnter { .. } = event {
                let text = input.read(cx).value();
                if !text.trim().is_empty() {
                    input.update(cx, |input, cx| input.set_value("", window, cx));
                    this.emit_event(ChatEvent::Answer { text: text.trim().to_owned().into() }, cx);
                }
            }
        });
        self.reply = Some((input, subscription));
    }

    pub(super) fn emit_event(&mut self, event: ChatEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    fn scrollbar(&self) -> Option<Scrollbar> {
        let viewport = self.list.viewport_bounds();
        let height = viewport.size.height.as_f32();
        let total = self.items.estimated_total();
        if total <= height || self.items.turn_count() == 0 {
            return None;
        }
        let top = self.list.logical_scroll_top();
        let first = self.items.turn_of_item(top.item_ix.min(self.items.len().saturating_sub(1)));
        let turn_items = self.items.items_of(first);
        let within = (top.item_ix.saturating_sub(turn_items.start)) as f32 / turn_items.len().max(1) as f32;
        let position = if self.list.is_following_tail() {
            total - height
        } else {
            self.items.estimated_top(first) + within * self.items.turn(first).map_or(0., |t| t.estimate)
        };
        let thumb = (height * height / total).max(THUMB_MIN);
        let fraction = (position / (total - height)).clamp(0., 1.);
        Some(Scrollbar { track: viewport, thumb_top: viewport.top().as_f32() + fraction * (height - thumb), thumb })
    }

    fn on_scrollbar(&self, position: Point<Pixels>) -> bool {
        let viewport = self.list.viewport_bounds();
        self.scrollbar().is_some() && position.x >= viewport.right() - px(SCROLLBAR_WIDTH + 4.) && viewport.contains(&position)
    }

    /// Scrolls so the thumb's centre follows `position`.
    fn scroll_to_scrollbar(&mut self, position: Point<Pixels>) {
        let Some(bar) = self.scrollbar() else { return };
        let height = bar.track.size.height.as_f32();
        let fraction = ((position.y.as_f32() - bar.track.top().as_f32() - bar.thumb / 2.) / (height - bar.thumb)).clamp(0., 1.);
        if fraction >= 0.999 {
            self.list.set_follow_mode(FollowMode::Tail);
            return;
        }
        self.list.set_follow_mode(FollowMode::Normal);
        let y = fraction * (self.items.estimated_total() - height);
        let turn = self.items.turn_at(y);
        let into = (y - self.items.estimated_top(turn)).max(0.);
        let start = self.items.first_item(turn);
        match self.items.item(start) {
            Some(Item::Placeholder) => self.list.scroll_to(ListOffset { item_ix: start, offset_in_item: px(into) }),
            _ => self.list.scroll_to(ListOffset { item_ix: start, offset_in_item: px(0.) }),
        }
    }

    fn render_item(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let row = match self.items.item(ix) {
            Some(Item::Row(row)) => row.clone(),
            Some(Item::Placeholder) => {
                let estimate = self.items.turn(self.items.turn_of_item(ix)).map_or(0., |t| t.estimate);
                return render::placeholder(estimate, cx);
            }
            None => return div().into_any_element(),
        };
        let continues = self.items.row(ix + 1).is_some_and(|next| render::continues_code(&row, next));
        let selected = row.selectable_text().and_then(|t| self.selection.range_in_row(ix, t.text.len()));
        let whole_selected = self.selection.range_in_row(ix, 1).is_some();
        let answerable = matches!(row.body, RowBody::Question { .. }) && self.answerable.as_ref() == Some(&row.turn_id);
        render::row(
            render::RowContext {
                ix,
                row: &row,
                continues_code: continues,
                selected,
                whole_selected,
                answerable,
                reply: self.reply.as_ref().map(|(input, _)| input),
                links: self.links.as_ref().map(LinkContext::base),
                hits: &self.hits,
                images: &self.images,
            },
            window,
            cx,
        )
    }

    /// Window-wide mouse moves while dragging, so a drag continues outside the conversation.
    fn drag_listener(&self, cx: &mut Context<Self>) -> impl gpui::Element {
        let entity = cx.entity().downgrade();
        let dragging = self.drag != Drag::None;
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                window.on_mouse_event(move |event: &MouseMoveEvent, phase, _, cx| {
                    if phase != gpui::DispatchPhase::Bubble || event.pressed_button != Some(MouseButton::Left) {
                        return;
                    }
                    entity.update(cx, |this, cx| this.mouse_dragged(event.position, cx)).ok();
                });
            },
        )
        .absolute()
        .size_0()
    }
}

struct Scrollbar {
    track: gpui::Bounds<Pixels>,
    thumb_top: f32,
    thumb: f32,
}

fn same(a: &Arc<Row>, b: &Arc<Row>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

/// Narrows a whole-turn splice to the rows that differ: streaming changes only the last rows of a turn.
fn narrow(old: &[Arc<Row>], new: &[Arc<Row>], whole: Splice) -> Option<Splice> {
    let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    if start == old.len() && start == new.len() {
        return None;
    }
    let max_end = old.len().min(new.len()) - start;
    let end = old.iter().rev().zip(new.iter().rev()).take(max_end).take_while(|(a, b)| same(a, b)).count();
    let first = whole.range.start;
    Some(Splice { range: first + start..first + old.len() - end, new_len: new.len() - start - end })
}

impl Render for ChatView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hits.clear();
        if let Some((shaped, took)) = self.probe.take_measurement() {
            self.budget.frame_drawn(shaped, took);
        }
        self.admit_incoming(window);
        self.report_viewport(cx);
        self.ensure_reply(window, cx);
        let theme = crate::theme::theme(cx);
        let (bg, thumb_color, status_bg, status_text) = (theme.bg, theme.border_2, theme.panel_3, theme.text_2);
        let bar = self.scrollbar();
        let probe = self.probe.clone();
        div()
            .id("chat")
            .key_context("Chat")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::clear_selection))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e, _, cx| this.mouse_up(e, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = Drag::None))
            .on_mouse_move(cx.listener(|this, e, _, cx| this.mouse_moved(e, cx)))
            .size_full()
            .relative()
            .bg(bg)
            .child(list(self.list.clone(), cx.processor(Self::render_item)).size_full())
            .when_some(bar, |d, bar| {
                d.child(
                    div()
                        .absolute()
                        .right(px(3.))
                        .top(px(bar.thumb_top - bar.track.top().as_f32()))
                        .w(px(SCROLLBAR_WIDTH - 4.))
                        .h(px(bar.thumb))
                        .rounded_full()
                        .bg(thumb_color),
                )
            })
            .when_some(self.hovered_link.clone(), |d, target| {
                d.child(
                    div()
                        .absolute()
                        .left(px(8.))
                        .bottom(px(6.))
                        .max_w(px(640.))
                        .truncate()
                        .px(px(8.))
                        .py(px(3.))
                        .rounded(px(5.))
                        .bg(status_bg)
                        .text_size(px(11.5))
                        .text_color(status_text)
                        .child(target),
                )
            })
            .child(self.drag_listener(cx))
            .child(canvas(|_, _, _| (), move |_, _, _, _| probe.painted()).absolute().size_0())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::row::{RichText, RowBody, RowKey};

    fn row(key: u64, text: &str) -> Arc<Row> {
        Arc::new(Row {
            key: RowKey(key),
            turn_id: "t".into(),
            body: RowBody::Text {
                text: RichText { text: text.to_owned().into(), runs: Vec::new(), links: Vec::new() },
                kind: crate::chat::row::TextKind::Paragraph,
                nesting: Default::default(),
            },
            gap_after: 0.,
        })
    }

    fn whole(start: usize, old: usize, new: usize) -> Splice {
        Splice { range: start..start + old, new_len: new }
    }

    #[test]
    fn streaming_into_the_last_row_replaces_only_that_row() {
        let old = vec![row(1, "a"), row(2, "b"), row(3, "c")];
        let new = vec![old[0].clone(), old[1].clone(), row(3, "cd")];
        assert_eq!(narrow(&old, &new, whole(10, 3, 3)), Some(Splice { range: 12..13, new_len: 1 }));
    }

    #[test]
    fn a_new_row_in_the_middle_keeps_rows_after_it() {
        let old = vec![row(1, "a"), row(3, "c")];
        let new = vec![old[0].clone(), row(2, "b"), old[1].clone()];
        assert_eq!(narrow(&old, &new, whole(0, 2, 3)), Some(Splice { range: 1..1, new_len: 1 }));
    }

    #[test]
    fn equal_rows_built_again_are_not_a_change() {
        let old = vec![row(1, "a"), row(2, "b")];
        let new = vec![row(1, "a"), row(2, "b")];
        assert_eq!(narrow(&old, &new, whole(0, 2, 2)), None);
    }
}
