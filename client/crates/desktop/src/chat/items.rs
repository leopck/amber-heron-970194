//! The list items of a conversation: the rows of turns that are loaded, one placeholder for each turn that is not.
//!
//! Only turns near the reader are loaded, so memory does not grow with the length of the conversation. Every turn
//! keeps an estimated height for placeholders and the scrollbar. Item positions and estimated offsets are kept in
//! Fenwick trees, so finding a turn by item or by position costs O(log turns) even with 10,000 turns.

use std::{
    collections::{BTreeSet, HashMap},
    ops::Range,
    sync::Arc,
};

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
    by_id: HashMap<SharedString, usize>,
    loaded: BTreeSet<usize>,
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
        self.by_id = turns.iter().enumerate().map(|(i, (id, _))| (id.clone(), i)).collect();
        self.loaded.clear();
        self.turns = turns.into_iter().map(|(id, estimate)| TurnEntry { id, estimate }).collect();
    }

    /// The conversation as `turns` (a newer index of it): turns that stay keep their rows and their measured
    /// estimate, new ones are placeholders. Item positions change, so the list must be reset after.
    pub fn rebuild(&mut self, turns: Vec<(SharedString, f32)>) {
        let mut old = std::mem::take(self);
        let mut items = Vec::with_capacity(turns.len());
        let mut counts = Vec::with_capacity(turns.len());
        let mut entries = Vec::with_capacity(turns.len());
        for (i, (id, estimate)) in turns.into_iter().enumerate() {
            let previous = old.by_id.get(&id).copied();
            let rows: Vec<Item> = match previous {
                Some(turn) if old.loaded.contains(&turn) => {
                    self.loaded.insert(i);
                    let range = old.items_of(turn);
                    old.items[range].iter_mut().map(|item| std::mem::replace(item, Item::Placeholder)).collect()
                }
                _ => vec![Item::Placeholder],
            };
            counts.push(rows.len() as i64);
            items.extend(rows);
            let estimate = previous.map_or(estimate, |turn| old.turns[turn].estimate);
            self.by_id.insert(id.clone(), i);
            entries.push(TurnEntry { id, estimate });
        }
        self.counts = Fenwick::from_values(counts);
        self.heights = Fenwick::from_values(entries.iter().map(|t| t.estimate as f64));
        self.items = items;
        self.turns = entries;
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
        self.by_id.get(id).copied()
    }

    pub fn is_loaded(&self, turn: usize) -> bool {
        self.loaded.contains(&turn)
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
        if matches!(new[0], Item::Placeholder) {
            self.loaded.remove(&turn);
        } else {
            self.loaded.insert(turn);
        }
        self.replace(turn, new)
    }

    /// Drops the rows of `turns` (loaded turns, ascending), leaving a placeholder for each, in one pass over the
    /// items. The splices come last first, so applying them in order keeps earlier positions valid.
    pub fn unload_many(&mut self, turns: &[usize]) -> Vec<Splice> {
        let mut splices: Vec<Splice> = turns.iter().map(|&t| Splice { range: self.items_of(t), new_len: 1 }).collect();
        let mut kept = Vec::with_capacity(self.items.len());
        let mut next = splices.iter().peekable();
        for (ix, item) in std::mem::take(&mut self.items).into_iter().enumerate() {
            match next.peek() {
                Some(s) if s.range.start == ix => kept.push(Item::Placeholder),
                Some(s) if s.range.contains(&ix) => {}
                _ => kept.push(item),
            }
            if next.peek().is_some_and(|s| ix + 1 >= s.range.end) {
                next.next();
            }
        }
        self.items = kept;
        for (&turn, splice) in turns.iter().zip(&splices) {
            self.loaded.remove(&turn);
            self.counts.add(turn, 1 - splice.range.len() as i64);
        }
        splices.reverse();
        splices
    }

    fn replace(&mut self, turn: usize, new: Vec<Item>) -> Splice {
        let range = self.items_of(turn);
        let new_len = new.len();
        self.counts.add(turn, new_len as i64 - range.len() as i64);
        self.items.splice(range.clone(), new);
        Splice { range, new_len }
    }

    /// A turn after the last one, as a placeholder until it is loaded.
    pub fn push(&mut self, id: SharedString, estimate: f32) -> (usize, Splice) {
        let turn = self.turns.len();
        let at = self.items.len();
        self.by_id.insert(id.clone(), turn);
        self.turns.push(TurnEntry { id, estimate });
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
        self.loaded.iter().copied()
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
    fn unloading_several_turns_restores_one_placeholder_each() {
        let mut items = items(5);
        items.load(1, rows(3));
        items.load(3, rows(2));
        let splices = items.unload_many(&[1, 3]);
        assert_eq!(splices, [Splice { range: 5..7, new_len: 1 }, Splice { range: 1..4, new_len: 1 }]);
        assert_eq!(items.len(), 5);
        assert_eq!(items.loaded_turns().count(), 0);
        assert!((0..5).all(|ix| matches!(items.item(ix), Some(Item::Placeholder))));
        assert_eq!(items.items_of(4), 4..5);
    }

    #[test]
    fn a_newer_index_keeps_loaded_rows_and_adds_placeholders() {
        let mut items = items(3);
        items.load(2, rows(4));
        items.set_estimate(2, 333.);
        let mut turns: Vec<(SharedString, f32)> = vec![("older".into(), 10.)];
        turns.extend((0..3).map(|i| (SharedString::from(format!("t{i}")), 100.)));
        items.rebuild(turns);
        assert_eq!(items.turn_count(), 4);
        assert_eq!(items.turn_by_id("t2"), Some(3));
        assert!(items.is_loaded(3));
        assert_eq!(items.items_of(3), 3..7);
        assert!(matches!(items.item(3), Some(Item::Row(_))));
        assert_eq!(items.turn(3).map(|t| t.estimate), Some(333.));
        assert_eq!(items.estimated_total(), 10. + 200. + 333.);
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
    fn new_turns_go_after_the_last() {
        let mut items = items(2);
        let (turn, splice) = items.push("new".into(), 50.);
        assert_eq!(turn, 2);
        assert_eq!(splice, Splice { range: 2..2, new_len: 1 });
        assert_eq!(items.turn_by_id("new"), Some(2));
        assert_eq!(items.estimated_total(), 250.);
    }
}
