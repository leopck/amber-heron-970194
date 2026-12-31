//! The scrolling conversation: a virtual list of rows with selection across rows, follow-the-end while streaming, and
//! a stable position when older turns are put in front.

use std::{ops::Range, sync::Arc};

use gpui::{
    App, ClipboardItem, Context, Entity, EventEmitter, FocusHandle, Focusable, FollowMode, InteractiveElement,
    IntoElement, KeyBinding, ListAlignment, ListState, MouseButton, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, Render, SharedString, Styled, Window, actions, canvas, div, list, px,
};

use super::{
    render,
    row::Row,
    selection::{HitMap, SelectableRows, Selection, TextPoint},
};
use crate::images::ImageStore;

actions!(chat, [CopySelection, ClearSelection]);

/// Rows drawn beyond the visible area, so a slow scroll never shows rows appearing.
const OVERDRAW: Pixels = px(150.);
/// Ask for older turns when fewer rows than this are above the visible ones.
const EARLIER_THRESHOLD_ROWS: usize = 40;
/// How far one autoscroll step moves while a selection is dragged past the edge.
const DRAG_SCROLL_STEP: Pixels = px(24.);

const COPY_KEY: &str = if cfg!(target_os = "macos") { "cmd-c" } else { "ctrl-c" };

pub fn bind_keys(cx: &mut App) {
    cx.bind_keys([
        KeyBinding::new(COPY_KEY, CopySelection, Some("Chat")),
        KeyBinding::new("escape", ClearSelection, Some("Chat")),
    ]);
}

/// What the reader asked for in the conversation; the owner of the turns acts on it.
#[derive(Clone, Debug)]
pub enum ChatEvent {
    ToggleFold { turn: SharedString, group: SharedString },
    Answer { turn: SharedString, response: SharedString, text: SharedString },
    NeedEarlier,
    OpenLink(SharedString),
}

struct TurnSpan {
    id: SharedString,
    len: usize,
}

pub struct ChatView {
    rows: Vec<Arc<Row>>,
    turns: Vec<TurnSpan>,
    list: ListState,
    selection: Selection,
    dragging: bool,
    hits: HitMap,
    images: Entity<ImageStore>,
    focus: FocusHandle,
    has_earlier: bool,
    earlier_requested: bool,
}

impl EventEmitter<ChatEvent> for ChatView {}

impl Focusable for ChatView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

struct Rows<'a>(&'a [Arc<Row>]);

impl SelectableRows for Rows<'_> {
    fn row_text(&self, row: usize) -> Option<&str> {
        self.0.get(row)?.copy_text()
    }
    fn joiner_before(&self, row: usize) -> &'static str {
        self.0.get(row).map_or("\n\n", |r| r.joiner_before())
    }
}

impl ChatView {
    pub fn new(images: Entity<ImageStore>, cx: &mut Context<Self>) -> Self {
        let list = ListState::new(0, ListAlignment::Top, OVERDRAW);
        list.set_follow_mode(FollowMode::Tail);
        let this = cx.entity().downgrade();
        list.set_scroll_handler(move |event, _, cx| {
            if event.visible_range.start < EARLIER_THRESHOLD_ROWS {
                this.update(cx, |this, cx| this.ask_for_earlier(cx)).ok();
            }
        });
        cx.observe(&images, |_, _, cx| cx.notify()).detach();
        Self {
            rows: Vec::new(),
            turns: Vec::new(),
            list,
            selection: Selection::default(),
            dragging: false,
            hits: HitMap::default(),
            images,
            focus: cx.focus_handle(),
            has_earlier: false,
            earlier_requested: false,
        }
    }

    pub fn row_count(&self) -> usize {
        self.rows.len()
    }

    pub fn list_state(&self) -> &ListState {
        &self.list
    }

    pub fn images(&self) -> &Entity<ImageStore> {
        &self.images
    }

    /// Shows a different conversation, scrolled to its end.
    pub fn replace(&mut self, turns: Vec<(SharedString, Vec<Arc<Row>>)>, has_earlier: bool, cx: &mut Context<Self>) {
        self.rows.clear();
        self.turns.clear();
        for (id, rows) in turns {
            self.turns.push(TurnSpan { id, len: rows.len() });
            self.rows.extend(rows);
        }
        self.list.reset(self.rows.len());
        self.list.set_follow_mode(FollowMode::Tail);
        self.selection.clear();
        self.has_earlier = has_earlier;
        self.earlier_requested = false;
        cx.notify();
    }

    /// Puts older turns in front without moving what the reader sees.
    pub fn prepend(&mut self, turns: Vec<(SharedString, Vec<Arc<Row>>)>, has_earlier: bool, cx: &mut Context<Self>) {
        let mut rows = Vec::new();
        let mut spans = Vec::with_capacity(turns.len());
        for (id, turn_rows) in turns {
            spans.push(TurnSpan { id, len: turn_rows.len() });
            rows.extend(turn_rows);
        }
        let count = rows.len();
        self.rows.splice(0..0, rows);
        self.turns.splice(0..0, spans);
        self.list.splice(0..0, count);
        self.selection.rows_inserted(0, count);
        self.has_earlier = has_earlier;
        self.earlier_requested = false;
        cx.notify();
    }

    /// Replaces a turn's rows, or adds the turn at the end. Only rows that differ are measured again.
    pub fn set_turn(&mut self, id: SharedString, rows: Vec<Arc<Row>>, cx: &mut Context<Self>) {
        let Some((index, start)) = self.turn_start(&id) else {
            let start = self.rows.len();
            self.turns.push(TurnSpan { id, len: rows.len() });
            self.list.splice(start..start, rows.len());
            self.rows.extend(rows);
            cx.notify();
            return;
        };
        let old = &self.rows[start..start + self.turns[index].len];
        let Some(changed) = changed_span(old, &rows) else { return };
        let old_range = start + changed.start..start + old.len() - changed.end_unchanged;
        let new_rows = rows[changed.start..rows.len() - changed.end_unchanged].to_vec();
        let new_len = new_rows.len();
        self.list.splice(old_range.clone(), new_len);
        self.rows.splice(old_range.clone(), new_rows);
        self.turns[index].len = rows.len();
        if new_len != old_range.len() {
            self.selection.clear();
        }
        cx.notify();
    }

    /// The turn's index and its first row. Searched from the end, where streaming turns are.
    fn turn_start(&self, id: &str) -> Option<(usize, usize)> {
        let index = self.turns.iter().rposition(|t| t.id.as_ref() == id)?;
        Some((index, self.turns[..index].iter().map(|t| t.len).sum()))
    }

    fn ask_for_earlier(&mut self, cx: &mut Context<Self>) {
        if self.has_earlier && !self.earlier_requested {
            self.earlier_requested = true;
            cx.emit(ChatEvent::NeedEarlier);
        }
    }

    pub fn selected_text(&self) -> String {
        self.selection.text(&Rows(&self.rows))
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
        match self.hits.point_at(event.position) {
            Some(at) => {
                self.selection.start(at);
                self.dragging = true;
            }
            None => self.selection.clear(),
        }
        cx.notify();
    }

    fn mouse_dragged(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let viewport = self.list.viewport_bounds();
        if position.y < viewport.top() {
            self.list.scroll_by(-DRAG_SCROLL_STEP);
        } else if position.y > viewport.bottom() {
            self.list.scroll_by(DRAG_SCROLL_STEP);
        }
        if let Some(at) = self.hits.point_at(position) {
            self.selection.extend_to(at);
        }
        cx.notify();
    }

    fn mouse_up(&mut self, event: &MouseUpEvent, cx: &mut Context<Self>) {
        self.dragging = false;
        if !self.selection.is_empty() {
            return;
        }
        let Some(TextPoint { row, offset }) = self.hits.point_at(event.position) else { return };
        let link = self.rows.get(row).and_then(|r| r.selectable_text()).and_then(|t| t.link_at(offset)).cloned();
        if let Some(url) = link {
            cx.emit(ChatEvent::OpenLink(url));
        }
    }

    pub(super) fn emit_event(&mut self, event: ChatEvent, cx: &mut Context<Self>) {
        cx.emit(event);
    }

    fn render_row(&mut self, ix: usize, window: &mut Window, cx: &mut Context<Self>) -> gpui::AnyElement {
        let Some(row) = self.rows.get(ix).cloned() else { return div().into_any_element() };
        let continues = self.rows.get(ix + 1).is_some_and(|next| render::continues_code(&row, next));
        let selected = row.selectable_text().and_then(|t| self.selection.range_in_row(ix, t.text.len()));
        let whole_selected = self.selection.range_in_row(ix, 1).is_some();
        render::row(
            render::RowContext { ix, row: &row, continues_code: continues, selected, whole_selected, hits: &self.hits, images: &self.images },
            window,
            cx,
        )
    }

    fn drag_listener(&self, cx: &mut Context<Self>) -> impl gpui::Element {
        let entity = cx.entity().downgrade();
        let dragging = self.dragging;
        canvas(
            |_, _, _| (),
            move |_, _, window, _| {
                if !dragging {
                    return;
                }
                let entity = entity.clone();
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

/// Rows that differ between `old` and `new`: how many match at the start, and how many at the end after those.
struct Changed {
    start: usize,
    end_unchanged: usize,
}

fn same(a: &Arc<Row>, b: &Arc<Row>) -> bool {
    Arc::ptr_eq(a, b) || **a == **b
}

fn changed_span(old: &[Arc<Row>], new: &[Arc<Row>]) -> Option<Changed> {
    let start = old.iter().zip(new).take_while(|(a, b)| same(a, b)).count();
    if start == old.len() && start == new.len() {
        return None;
    }
    let max_end = old.len().min(new.len()) - start;
    let end_unchanged = old.iter().rev().zip(new.iter().rev()).take(max_end).take_while(|(a, b)| same(a, b)).count();
    Some(Changed { start, end_unchanged })
}

impl Render for ChatView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        self.hits.clear();
        let theme = crate::theme::theme(cx);
        div()
            .id("chat")
            .key_context("Chat")
            .track_focus(&self.focus)
            .on_action(cx.listener(Self::copy))
            .on_action(cx.listener(Self::clear_selection))
            .on_mouse_down(MouseButton::Left, cx.listener(Self::mouse_down))
            .on_mouse_up(MouseButton::Left, cx.listener(|this, e, _, cx| this.mouse_up(e, cx)))
            .on_mouse_up_out(MouseButton::Left, cx.listener(|this, _, _, _| this.dragging = false))
            .size_full()
            .relative()
            .bg(theme.bg)
            .child(list(self.list.clone(), cx.processor(Self::render_row)).size_full())
            .child(self.drag_listener(cx))
    }
}

impl ChatView {
    /// Range of rows of turn `id`, for tests and the benchmark.
    pub fn turn_rows(&self, id: &str) -> Option<Range<usize>> {
        let (index, start) = self.turn_start(id)?;
        Some(start..start + self.turns[index].len)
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

    #[test]
    fn streaming_into_the_last_row_changes_only_that_row() {
        let old = vec![row(1, "a"), row(2, "b"), row(3, "c")];
        let new = vec![old[0].clone(), old[1].clone(), row(3, "cd")];
        let c = changed_span(&old, &new).expect("changed");
        assert_eq!((c.start, c.end_unchanged), (2, 0));
    }

    #[test]
    fn a_new_row_in_the_middle_keeps_rows_after_it() {
        let old = vec![row(1, "a"), row(3, "c")];
        let new = vec![old[0].clone(), row(2, "b"), old[1].clone()];
        let c = changed_span(&old, &new).expect("changed");
        assert_eq!((c.start, c.end_unchanged), (1, 1));
    }

    #[test]
    fn equal_rows_built_again_are_not_a_change() {
        let old = vec![row(1, "a"), row(2, "b")];
        let new = vec![row(1, "a"), row(2, "b")];
        assert!(changed_span(&old, &new).is_none());
    }
}
