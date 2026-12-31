//! Text selection across the rows of a conversation.
//!
//! The selection lives in row coordinates (row index, byte offset), not in pixels, so it survives rows scrolling out
//! of view and copying works for rows that are no longer drawn. Each drawn text row registers where its text was laid
//! out in a [`HitMap`] for the current frame; mouse positions are turned into row coordinates through it.

use std::{cell::RefCell, ops::Range, rc::Rc};

use gpui::{
    App, Bounds, Element, ElementId, GlobalElementId, Hsla, InspectorElementId, LayoutId, Pixels, Point,
    StyledText, TextLayout, TextRun, Window, fill, point,
};

/// A place in the conversation's text: a row and a byte offset into that row's text.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct TextPoint {
    pub row: usize,
    pub offset: usize,
}

/// Where a mouse drag started and where it is now. Either may be before the other.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Selection {
    anchor: Option<TextPoint>,
    head: Option<TextPoint>,
}

/// What a row contributes to copied text.
pub trait SelectableRows {
    /// The row's text, or `None` for rows without text (spacers, controls).
    fn row_text(&self, row: usize) -> Option<&str>;
    /// What goes between this row's text and the previous row's in copied text.
    fn joiner_before(&self, row: usize) -> &'static str;
}

impl Selection {
    pub fn start(&mut self, at: TextPoint) {
        self.anchor = Some(at);
        self.head = Some(at);
    }

    pub fn extend_to(&mut self, at: TextPoint) {
        if self.anchor.is_some() {
            self.head = Some(at);
        }
    }

    pub fn clear(&mut self) {
        *self = Self::default();
    }

    /// The selected span in document order, or `None` when nothing is selected.
    pub fn ordered(&self) -> Option<(TextPoint, TextPoint)> {
        let (a, h) = (self.anchor?, self.head?);
        match a.cmp(&h) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Less => Some((a, h)),
            std::cmp::Ordering::Greater => Some((h, a)),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.ordered().is_none()
    }

    /// The selected bytes of one row whose text is `row_len` bytes long.
    pub fn range_in_row(&self, row: usize, row_len: usize) -> Option<Range<usize>> {
        let (start, end) = self.ordered()?;
        if row < start.row || row > end.row {
            return None;
        }
        let from = if row == start.row { start.offset.min(row_len) } else { 0 };
        let to = if row == end.row { end.offset.min(row_len) } else { row_len };
        (from < to).then_some(from..to)
    }

    /// Keeps the selection on the same text after rows `range` were replaced by `new_len` rows. A selection that
    /// starts or ends in the replaced rows is dropped, since that text is gone.
    pub fn rows_spliced(&mut self, range: Range<usize>, new_len: usize) {
        let hits = |p: &Option<TextPoint>| p.is_some_and(|p| range.contains(&p.row));
        if hits(&self.anchor) || hits(&self.head) {
            self.clear();
            return;
        }
        for point in [&mut self.anchor, &mut self.head].into_iter().flatten() {
            if point.row >= range.end {
                point.row = point.row + new_len - range.len();
            }
        }
    }

    /// The selected text, rows joined as each row asks.
    pub fn text(&self, rows: &impl SelectableRows) -> String {
        let Some((start, end)) = self.ordered() else {
            return String::new();
        };
        let mut out = String::new();
        for row in start.row..=end.row {
            let Some(text) = rows.row_text(row) else { continue };
            let Some(range) = self.range_in_row(row, text.len()) else { continue };
            if !out.is_empty() {
                out.push_str(rows.joiner_before(row));
            }
            out.push_str(&text[floor_char_boundary(text, range.start)..floor_char_boundary(text, range.end)]);
        }
        out
    }
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

struct HitRow {
    row: usize,
    bounds: Bounds<Pixels>,
    layout: TextLayout,
}

/// Where each text row was laid out in the frame being drawn. Cleared before every frame.
#[derive(Clone, Default)]
pub struct HitMap(Rc<RefCell<Vec<HitRow>>>);

impl HitMap {
    pub fn clear(&self) {
        self.0.borrow_mut().clear();
    }

    fn register(&self, row: usize, bounds: Bounds<Pixels>, layout: TextLayout) {
        self.0.borrow_mut().push(HitRow { row, bounds, layout });
    }

    /// The text position under `position`. Between rows it snaps to the nearest row; above or below every drawn row
    /// it snaps to the first or last drawn row. `None` when no text row is drawn at all.
    pub fn point_at(&self, position: Point<Pixels>) -> Option<TextPoint> {
        let rows = self.0.borrow();
        let hit = rows
            .iter()
            .find(|r| position.y >= r.bounds.top() && position.y < r.bounds.bottom())
            .or_else(|| rows.iter().filter(|r| r.bounds.top() > position.y).min_by_key(|r| r.bounds.top()))
            .or_else(|| rows.iter().max_by_key(|r| r.bounds.bottom()))?;
        if position.y < hit.bounds.top() {
            return Some(TextPoint { row: hit.row, offset: 0 });
        }
        if position.y >= hit.bounds.bottom() {
            return Some(TextPoint { row: hit.row, offset: hit.layout.len() });
        }
        let offset = match hit.layout.index_for_position(position) {
            Ok(i) | Err(i) => i,
        };
        Some(TextPoint { row: hit.row, offset })
    }
}

/// A row's text that paints its part of the selection and reports its layout to the [`HitMap`].
pub struct SelectableText {
    row: usize,
    text: StyledText,
    hits: HitMap,
    selected: Option<Range<usize>>,
    highlight: Hsla,
}

impl SelectableText {
    pub fn new(
        row: usize,
        text: gpui::SharedString,
        runs: Vec<TextRun>,
        hits: &HitMap,
        selected: Option<Range<usize>>,
        highlight: Hsla,
    ) -> Self {
        Self { row, text: StyledText::new(text).with_runs(runs), hits: hits.clone(), selected, highlight }
    }
}

impl Element for SelectableText {
    type RequestLayoutState = ();
    type PrepaintState = ();

    fn id(&self) -> Option<ElementId> {
        None
    }

    fn source_location(&self) -> Option<&'static std::panic::Location<'static>> {
        None
    }

    fn request_layout(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        window: &mut Window,
        cx: &mut App,
    ) -> (LayoutId, ()) {
        self.text.request_layout(id, inspector_id, window, cx)
    }

    fn prepaint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        self.text.prepaint(id, inspector_id, bounds, state, window, cx);
        self.hits.register(self.row, bounds, self.text.layout().clone());
    }

    fn paint(
        &mut self,
        id: Option<&GlobalElementId>,
        inspector_id: Option<&InspectorElementId>,
        bounds: Bounds<Pixels>,
        state: &mut (),
        prepaint: &mut (),
        window: &mut Window,
        cx: &mut App,
    ) {
        if let Some(range) = self.selected.clone() {
            for rect in selection_rects(self.text.layout(), bounds, range) {
                window.paint_quad(fill(rect, self.highlight));
            }
        }
        self.text.paint(id, inspector_id, bounds, state, prepaint, window, cx);
    }
}

/// Rectangles covering `range` of a laid-out text: the rest of the first line, whole lines between, the start of the
/// last line.
fn selection_rects(layout: &TextLayout, bounds: Bounds<Pixels>, range: Range<usize>) -> Vec<Bounds<Pixels>> {
    let len = layout.len();
    let (Some(start), Some(end)) =
        (layout.position_for_index(range.start.min(len)), layout.position_for_index(range.end.min(len)))
    else {
        return Vec::new();
    };
    let line = layout.line_height();
    let span = |from: Point<Pixels>, to_x: Pixels, height: Pixels| {
        Bounds::from_corners(from, point(to_x.max(from.x + gpui::px(4.)), from.y + height))
    };
    if start.y == end.y {
        return vec![span(start, end.x, line)];
    }
    let mut rects = vec![span(start, bounds.right(), line)];
    if end.y > start.y + line {
        rects.push(span(point(bounds.left(), start.y + line), bounds.right(), end.y - start.y - line));
    }
    rects.push(span(point(bounds.left(), end.y), end.x, line));
    rects
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Rows(Vec<Option<&'static str>>);

    impl SelectableRows for Rows {
        fn row_text(&self, row: usize) -> Option<&str> {
            self.0.get(row).copied().flatten()
        }
        fn joiner_before(&self, _row: usize) -> &'static str {
            "\n\n"
        }
    }

    fn at(row: usize, offset: usize) -> TextPoint {
        TextPoint { row, offset }
    }

    #[test]
    fn dragging_backwards_selects_the_same_text_as_forwards() {
        let rows = Rows(vec![Some("first paragraph"), Some("second one"), Some("third")]);
        let mut forwards = Selection::default();
        forwards.start(at(0, 6));
        forwards.extend_to(at(2, 3));
        let mut backwards = Selection::default();
        backwards.start(at(2, 3));
        backwards.extend_to(at(0, 6));
        assert_eq!(forwards.text(&rows), "paragraph\n\nsecond one\n\nthi");
        assert_eq!(backwards.text(&rows), forwards.text(&rows));
    }

    #[test]
    fn rows_without_text_are_skipped_when_copying() {
        let rows = Rows(vec![Some("alpha"), None, Some("beta")]);
        let mut s = Selection::default();
        s.start(at(0, 0));
        s.extend_to(at(2, 4));
        assert_eq!(s.text(&rows), "alpha\n\nbeta");
    }

    #[test]
    fn a_click_without_drag_selects_nothing() {
        let mut s = Selection::default();
        s.start(at(3, 2));
        assert!(s.is_empty());
        assert_eq!(s.range_in_row(3, 10), None);
    }

    #[test]
    fn middle_rows_are_selected_whole_and_end_rows_partly() {
        let mut s = Selection::default();
        s.start(at(1, 4));
        s.extend_to(at(3, 2));
        assert_eq!(s.range_in_row(0, 10), None);
        assert_eq!(s.range_in_row(1, 10), Some(4..10));
        assert_eq!(s.range_in_row(2, 7), Some(0..7));
        assert_eq!(s.range_in_row(3, 10), Some(0..2));
        assert_eq!(s.range_in_row(4, 10), None);
    }

    #[test]
    fn loading_rows_above_keeps_the_selection_on_the_same_text() {
        let mut s = Selection::default();
        s.start(at(3, 1));
        s.extend_to(at(4, 2));
        s.rows_spliced(1..2, 5);
        assert_eq!(s.ordered(), Some((at(7, 1), at(8, 2))));
    }

    #[test]
    fn replacing_selected_rows_drops_the_selection() {
        let mut s = Selection::default();
        s.start(at(3, 1));
        s.extend_to(at(6, 2));
        s.rows_spliced(6..7, 1);
        assert!(s.is_empty());
    }

    #[test]
    fn offsets_inside_a_character_copy_whole_characters() {
        let rows = Rows(vec![Some("héllo")]);
        let mut s = Selection::default();
        s.start(at(0, 0));
        s.extend_to(at(0, 2));
        assert_eq!(s.text(&rows), "h");
    }
}
