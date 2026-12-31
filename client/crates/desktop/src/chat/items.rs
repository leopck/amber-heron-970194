//! The list items of a conversation: the rows of turns that are loaded, one placeholder for each turn that is not.
//!
//! Only turns near the reader are loaded, so memory does not grow with the length of the conversation. Every turn
//! keeps an estimated height for placeholders and the scrollbar. Item positions and estimated offsets are kept in
//! Fenwick trees, so finding a turn by item or by position costs O(log turns) even with 10,000 turns.

use std::{ops::Range, sync::Arc};

use gpui::SharedString;

use super::row::Row;

/// One list item.
#[derive(Clone, Debug)]
pub enum Item {
    Row(Arc<Row>),
    /// A turn that is not loaded, drawn as an empty block of its estimated height.
    Placeholder,
}

#[derive(Clone, Debug)]
pub struct TurnEntry {
    pub id: SharedString,
    pub estimate: f32,
    pub loaded: bool,
}

/// Items `range` were replaced by `new_len` items; the list and the selection apply the same change.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Splice {
    pub range: Range<usize>,
    pub new_len: usize,
}

/// Prefix sums with O(log n) update and search.
#[derive(Clone, Debug, Default)]
struct Fenwick<T> {
    tree: Vec<T>,
}

impl<T: Copy + Default + PartialOrd + std::ops::AddAssign + std::ops::Sub<Output = T>> Fenwick<T> {
    fn from_values(values: impl IntoIterator<Item = T>) -> Self {
        let mut tree: Vec<T> = values.into_iter().collect();
        for i in 0..tree.len() {
            let parent = i | (i + 1);
            if parent < tree.len() {
                let v = tree[i];
                tree[parent] += v;
            }
        }
        Self { tree }
    }

    fn len(&self) -> usize {
        self.tree.len()
    }

    fn push(&mut self, value: T) {
        let i = self.tree.len();
        // Node i holds the sum of values (i & (i + 1))..=i.
        let mut node = self.prefix(i) - self.prefix(i & (i + 1));
        node += value;
        self.tree.push(node);
    }

    fn add(&mut self, mut i: usize, delta: T) {
        while i < self.tree.len() {
            self.tree[i] += delta;
            i |= i + 1;
        }
    }

    /// Sum of the first `count` values.
    fn prefix(&self, count: usize) -> T {
        let mut sum = T::default();
        let mut i = count;
        while i > 0 {
            sum += self.tree[i - 1];
            i &= i - 1;
        }
        sum
    }

    /// The index whose range of the running sum contains `target`: the largest `i` with `prefix(i) <= target`,
    /// clamped to the last index.
    fn find(&self, target: T) -> usize {
        let mut pos = 0;
        let mut remaining = target;
        let mut step = self.tree.len().next_power_of_two();
        while step > 0 {
            let next = pos + step;
            if next <= self.tree.len() && self.tree[next - 1] <= remaining {
                remaining = remaining - self.tree[next - 1];
                pos = next;
            }
            step /= 2;
        }
        pos.min(self.tree.len().saturating_sub(1))
    }
}

#[derive(Default)]
pub struct Items {
    turns: Vec<TurnEntry>,
    items: Vec<Item>,
    /// Number of items of each turn.
    counts: Fenwick<i64>,
    /// Estimated height of each turn, in pixels.
    heights: Fenwick<f64>,
}

impl Items {
    /// Every turn as a placeholder.
    pub fn reset(&mut self, turns: Vec<(SharedString, f32)>) {
        self.items = vec![Item::Placeholder; turns.len()];
        self.counts = Fenwick::from_values(turns.iter().map(|_| 1i64));
        self.heights = Fenwick::from_values(turns.iter().map(|(_, h)| *h as f64));
        self.turns = turns.into_iter().map(|(id, estimate)| TurnEntry { id, estimate, loaded: false }).collect();
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    pub fn turn_count(&self) -> usize {
        self.turns.len()
    }

    pub fn item(&self, ix: usize) -> Option<&Item> {
        self.items.get(ix)
    }

    pub fn row(&self, ix: usize) -> Option<&Arc<Row>> {
        match self.items.get(ix)? {
            Item::Row(row) => Some(row),
            Item::Placeholder => None,
        }
    }

    pub fn turn(&self, turn: usize) -> Option<&TurnEntry> {
        self.turns.get(turn)
    }

    pub fn turn_by_id(&self, id: &str) -> Option<usize> {
        self.turns.iter().rposition(|t| t.id.as_ref() == id)
    }

    /// The first item of `turn`.
    pub fn first_item(&self, turn: usize) -> usize {
        self.counts.prefix(turn) as usize
    }

    pub fn items_of(&self, turn: usize) -> Range<usize> {
        self.first_item(turn)..self.first_item(turn + 1)
    }

    /// The turn that item `ix` belongs to.
    pub fn turn_of_item(&self, ix: usize) -> usize {
        self.counts.find(ix as i64)
    }

    /// Estimated distance from the top of the conversation to the top of `turn`.
    pub fn estimated_top(&self, turn: usize) -> f32 {
        self.heights.prefix(turn) as f32
    }

    pub fn estimated_total(&self) -> f32 {
        self.heights.prefix(self.heights.len()) as f32
    }

    /// The turn at estimated position `y` from the top.
    pub fn turn_at(&self, y: f32) -> usize {
        self.heights.find(y.max(0.) as f64)
    }

    /// Puts `rows` in place of whatever `turn` showed.
    pub fn load(&mut self, turn: usize, rows: Vec<Arc<Row>>) -> Splice {
        let new: Vec<Item> = if rows.is_empty() { vec![Item::Placeholder] } else { rows.into_iter().map(Item::Row).collect() };
        self.turns[turn].loaded = !matches!(new[0], Item::Placeholder);
        self.replace(turn, new)
    }

    /// Drops `turn`'s rows, leaving a placeholder.
    pub fn unload(&mut self, turn: usize) -> Splice {
        self.turns[turn].loaded = false;
        self.replace(turn, vec![Item::Placeholder])
    }

    fn replace(&mut self, turn: usize, new: Vec<Item>) -> Splice {
        let range = self.items_of(turn);
        let new_len = new.len();
        self.counts.add(turn, new_len as i64 - range.len() as i64);
        self.items.splice(range.clone(), new);
        Splice { range, new_len }
    }

    /// Older turns before the first one, as placeholders. Rare (history arriving from the server), so the trees are
    /// rebuilt.
    pub fn prepend(&mut self, turns: Vec<(SharedString, f32)>) -> Splice {
        let added = turns.len();
        let counts: Vec<i64> = std::iter::repeat_n(1, added)
            .chain((0..self.turns.len()).map(|t| self.items_of(t).len() as i64))
            .collect();
        let entries: Vec<TurnEntry> = turns.into_iter().map(|(id, estimate)| TurnEntry { id, estimate, loaded: false }).collect();
        self.turns.splice(0..0, entries);
        self.counts = Fenwick::from_values(counts);
        self.heights = Fenwick::from_values(self.turns.iter().map(|t| t.estimate as f64));
        self.items.splice(0..0, std::iter::repeat_n(Item::Placeholder, added));
        Splice { range: 0..0, new_len: added }
    }

    /// A turn after the last one, as a placeholder until it is loaded.
    pub fn push(&mut self, id: SharedString, estimate: f32) -> (usize, Splice) {
        let turn = self.turns.len();
        let at = self.items.len();
        self.turns.push(TurnEntry { id, estimate, loaded: false });
        self.items.push(Item::Placeholder);
        self.counts.push(1);
        self.heights.push(estimate as f64);
        (turn, Splice { range: at..at, new_len: 1 })
    }

    /// A better estimate of a turn's height, for the scrollbar and its placeholder.
    pub fn set_estimate(&mut self, turn: usize, estimate: f32) {
        let old = self.turns[turn].estimate;
        self.turns[turn].estimate = estimate;
        self.heights.add(turn, estimate as f64 - old as f64);
    }

    /// Loaded turns, in order.
    pub fn loaded_turns(&self) -> impl Iterator<Item = usize> + '_ {
        self.turns.iter().enumerate().filter(|(_, t)| t.loaded).map(|(i, _)| i)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chat::row::{RichText, RowBody, RowKey, TextKind};

    fn rows(n: usize) -> Vec<Arc<Row>> {
        (0..n)
            .map(|i| {
                Arc::new(Row {
                    key: RowKey(i as u64),
                    turn_id: "t".into(),
                    body: RowBody::Text { text: RichText::default(), kind: TextKind::Paragraph, nesting: Default::default() },
                    gap_after: 0.,
                })
            })
            .collect()
    }

    fn items(turns: usize) -> Items {
        let mut items = Items::default();
        items.reset((0..turns).map(|i| (SharedString::from(format!("t{i}")), 100.)).collect());
        items
    }

    #[test]
    fn fenwick_prefix_and_find_match_a_plain_sum() {
        let values = [3i64, 1, 4, 1, 5, 9, 2, 6];
        let mut tree = Fenwick::from_values(values);
        tree.push(5);
        let all: Vec<i64> = values.iter().copied().chain([5]).collect();
        for count in 0..=all.len() {
            assert_eq!(tree.prefix(count), all[..count].iter().sum::<i64>(), "prefix {count}");
        }
        for target in 0..all.iter().sum::<i64>() {
            let expected = (0..all.len()).find(|&i| all[..=i].iter().sum::<i64>() > target).expect("in range");
            assert_eq!(tree.find(target), expected, "find {target}");
        }
    }

    #[test]
    fn loading_a_turn_replaces_its_placeholder_and_shifts_later_turns() {
        let mut items = items(5);
        let splice = items.load(2, rows(4));
        assert_eq!(splice, Splice { range: 2..3, new_len: 4 });
        assert_eq!(items.len(), 8);
        assert_eq!(items.items_of(2), 2..6);
        assert_eq!(items.turn_of_item(5), 2);
        assert_eq!(items.turn_of_item(6), 3);
        assert!(matches!(items.item(6), Some(Item::Placeholder)));
    }

    #[test]
    fn unloading_restores_one_placeholder() {
        let mut items = items(3);
        items.load(1, rows(3));
        let splice = items.unload(1);
        assert_eq!(splice, Splice { range: 1..4, new_len: 1 });
        assert_eq!(items.len(), 3);
        assert_eq!(items.loaded_turns().count(), 0);
    }

    #[test]
    fn positions_map_to_turns_by_estimated_height() {
        let mut items = items(4);
        items.set_estimate(1, 300.);
        assert_eq!(items.estimated_total(), 600.);
        assert_eq!(items.estimated_top(2), 400.);
        assert_eq!(items.turn_at(99.), 0);
        assert_eq!(items.turn_at(399.), 1);
        assert_eq!(items.turn_at(10_000.), 3);
    }

    #[test]
    fn older_turns_go_before_the_first_and_keep_loaded_rows() {
        let mut items = items(2);
        items.load(1, rows(3));
        let splice = items.prepend(vec![("old".into(), 40.)]);
        assert_eq!(splice, Splice { range: 0..0, new_len: 1 });
        assert_eq!(items.turn_by_id("old"), Some(0));
        assert_eq!(items.items_of(2), 2..5);
        assert_eq!(items.estimated_top(1), 40.);
    }

    #[test]
    fn new_turns_go_after_the_last() {
        let mut items = items(2);
        let (turn, splice) = items.push("new".into(), 50.);
        assert_eq!(turn, 2);
        assert_eq!(splice, Splice { range: 2..2, new_len: 1 });
        assert_eq!(items.turn_by_id("new"), Some(2));
        assert_eq!(items.estimated_total(), 250.);
    }
}
