//! The scrolling conversation: a virtual list of the rows of loaded turns and placeholders for the others, with
//! selection across rows, follow-the-end while streaming, and a scrollbar over the whole conversation.
//!
//! Positions are anchored to list items, so loading or dropping turns away from the visible ones never moves what
//! the reader sees.

use std::sync::Arc;

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FollowMode, InteractiveElement,
    IntoElement, KeyBinding, ListAlignment, ListOffset, ListState, MouseButton, MouseDownEvent, MouseMoveEvent,
    MouseUpEvent, ParentElement, Pixels, Point, Render, SharedString, Styled, Window, actions, canvas, div, list, px,
};

use super::{
    items::{Item, Items, Splice},
    prepare::estimate_row,
    render,
    row::Row,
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
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the conversation page, which is being written"))]
    Answer { text: SharedString },
    /// Stop a running turn or remove a queued one.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the conversation page, which is being written"))]
    Cancel { turn: SharedString },
    /// Fetch a file from the server with the login: `path` on the server, saved as `name`.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the conversation page, which is being written"))]
    Download { path: SharedString, name: SharedString },
    /// Fetch a file of the conversation's project by its workspace path.
    #[cfg_attr(not(test), expect(dead_code, reason = "read by the conversation page, which is being written"))]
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

pub struct ChatView {
    items: Items,
    list: ListState,
    selection: Selection,
    drag: Drag,
    hits: HitMap,
    images: Entity<ImageStore>,
    focus: FocusHandle,
    reported: Option<(usize, usize)>,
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
        }
    }

    pub fn item_count(&self) -> usize {
        self.items.len()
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
        self.list.reset(self.items.len());
        self.list.set_follow_mode(FollowMode::Tail);
        self.selection.clear();
        self.reported = None;
        cx.notify();
    }

    /// A new turn at the end, not loaded yet.
    pub fn push_turn(&mut self, id: SharedString, estimate: f32, cx: &mut Context<Self>) -> usize {
        let (turn, splice) = self.items.push(id, estimate);
        self.apply(splice);
        cx.notify();
        turn
    }

    /// Shows `rows` for `turn`. A turn already shown has only its changed rows replaced.
    pub fn load_turn(&mut self, turn: usize, rows: Vec<Arc<Row>>, cx: &mut Context<Self>) {
        if turn >= self.items.turn_count() {
            return;
        }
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
        cx.notify();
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
        let Some(TextPoint { row, offset }) = self.hits.point_at(event.position) else { return };
        let link = self.items.row(row).and_then(|r| r.selectable_text()).and_then(|t| t.link_at(offset)).cloned();
        if let Some(url) = link {
            cx.open_url(&url);
        }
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
        render::row(
            render::RowContext {
                ix,
                row: &row,
                continues_code: continues,
                selected,
                whole_selected,
                answerable: false,
                reply: None,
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
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hits.clear();
        self.report_viewport(cx);
        let theme = crate::theme::theme(cx);
        let (bg, thumb_color) = (theme.bg, theme.border_2);
        let bar = self.scrollbar();
        div()
            .id("chat")
            .key_context("Chat")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::clear_selection))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e, _, cx| this.mouse_up(e, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.drag = Drag::None))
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
            .child(self.drag_listener(cx))
    }
}

use gpui::prelude::FluentBuilder;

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
