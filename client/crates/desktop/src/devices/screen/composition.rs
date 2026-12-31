//! Text typed on the device through the remote window's input handler: what an input method is composing (shown only
//! on this side until it is committed) and the characters sent last, which the system's accent menu may replace.
//! Ranges are in UTF-16 code units, as the input handler counts, over the recent characters followed by the
//! composed ones.
use std::ops::Range;

use agenthub_core::InputEvent;

/// Committed characters kept for the accent menu to replace; it replaces only the last one.
const RECENT_CHARS: usize = 16;
const BACKSPACE: &str = "Backspace";

#[derive(Debug, Default)]
pub struct Composition {
    /// Characters committed since the device's caret last moved by a key or a click.
    recent: String,
    /// What the input method is composing, not sent yet.
    marked: String,
}

impl Composition {
    /// The text being composed, if any.
    pub fn marked(&self) -> Option<&str> {
        (!self.marked.is_empty()).then_some(self.marked.as_str())
    }

    pub fn marked_range(&self) -> Option<Range<usize>> {
        let start = utf16_len(&self.recent);
        self.marked().map(|marked| start..start + utf16_len(marked))
    }

    /// Where the caret is: after everything.
    pub fn caret(&self) -> usize {
        utf16_len(&self.recent) + utf16_len(&self.marked)
    }

    /// The text in `range`, cut to what exists; `adjusted` says what was returned.
    pub fn text_for_range(&self, range: Range<usize>, adjusted: &mut Option<Range<usize>>) -> Option<String> {
        let whole = format!("{}{}", self.recent, self.marked);
        let end = range.end.min(utf16_len(&whole));
        let start = range.start.min(end);
        *adjusted = Some(start..end);
        Some(whole.get(byte_index(&whole, start)..byte_index(&whole, end))?.to_owned())
    }

    /// The input method shows `text` as being composed, in place of what it composed before.
    pub fn mark(&mut self, text: &str) {
        self.marked = text.to_owned();
    }

    /// The input method or the keyboard committed `text`, in place of `range` (none: the composed text). Returns
    /// what the device must receive: a Backspace for each sent character it replaces, then the text.
    pub fn commit(&mut self, range: Option<Range<usize>>, text: &str) -> Vec<InputEvent> {
        let recent_len = utf16_len(&self.recent);
        // Only a range reaching the end can be replaced with Backspace; anything else is typed at the caret.
        let replaced_from = range.filter(|r| r.end >= recent_len && r.start < recent_len).map_or(recent_len, |r| r.start);
        let cut = byte_index(&self.recent, replaced_from);
        let erased = self.recent[cut..].chars().count();
        self.recent.truncate(cut);
        self.marked.clear();
        let mut events: Vec<InputEvent> = (0..erased).flat_map(|_| press(BACKSPACE)).collect();
        let text: String = text.chars().filter(|c| !c.is_control()).collect();
        if !text.is_empty() {
            self.remember(&text);
            events.push(InputEvent::Text { text });
        }
        events
    }

    /// Commits the composed text as it is.
    pub fn unmark(&mut self) -> Vec<InputEvent> {
        let marked = std::mem::take(&mut self.marked);
        self.commit(None, &marked)
    }

    /// A key or a click moved the device's caret: nothing sent before can be replaced, and composing ends.
    pub fn caret_moved(&mut self) {
        self.recent.clear();
        self.marked.clear();
    }

    fn remember(&mut self, text: &str) {
        self.recent.push_str(text);
        let excess = self.recent.chars().count().saturating_sub(RECENT_CHARS);
        if let Some((cut, _)) = self.recent.char_indices().nth(excess) {
            self.recent.drain(..cut);
        }
    }
}

fn press(code: &str) -> [InputEvent; 2] {
    [InputEvent::Key { code: code.into(), down: true }, InputEvent::Key { code: code.into(), down: false }]
}

fn utf16_len(text: &str) -> usize {
    text.chars().map(char::len_utf16).sum()
}

/// The byte index of UTF-16 offset `offset` in `text`, rounded down to a character boundary.
fn byte_index(text: &str, offset: usize) -> usize {
    let mut units = 0;
    for (index, c) in text.char_indices() {
        if units + c.len_utf16() > offset {
            return index;
        }
        units += c.len_utf16();
    }
    text.len()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn text(text: &str) -> InputEvent {
        InputEvent::Text { text: text.into() }
    }

    fn backspace() -> Vec<InputEvent> {
        press(BACKSPACE).to_vec()
    }

    #[test]
    fn pinyin_is_sent_once_when_committed_and_not_while_composed() {
        let mut composition = Composition::default();
        composition.mark("n");
        composition.mark("ni");
        assert_eq!(composition.marked(), Some("ni"));
        assert_eq!(composition.marked_range(), Some(0..2));
        assert_eq!(composition.commit(None, "你"), vec![text("你")]);
        assert_eq!(composition.marked(), None);
        composition.mark("hao");
        assert_eq!(composition.marked_range(), Some(1..4), "after the committed character");
        assert_eq!(composition.commit(Some(1..4), "好"), vec![text("好")], "the composed range was never sent");
    }

    #[test]
    fn a_composition_cancelled_with_nothing_committed_sends_nothing() {
        let mut composition = Composition::default();
        composition.mark("´");
        assert_eq!(composition.commit(None, ""), Vec::new());
        assert_eq!(composition.marked(), None);
    }

    #[test]
    fn a_dead_key_and_a_letter_send_the_accented_letter_only() {
        let mut composition = Composition::default();
        composition.mark("´");
        assert_eq!(composition.commit(None, "é"), vec![text("é")]);
    }

    #[test]
    fn the_accent_menu_replaces_the_letter_already_sent() {
        let mut composition = Composition::default();
        assert_eq!(composition.commit(None, "ca"), vec![text("ca")]);
        let mut events = backspace();
        events.push(text("à"));
        assert_eq!(composition.commit(Some(1..2), "à"), events);
        let mut adjusted = None;
        assert_eq!(composition.text_for_range(0..9, &mut adjusted).as_deref(), Some("cà"));
        assert_eq!(adjusted, Some(0..2));
    }

    #[test]
    fn after_the_caret_moved_nothing_sent_before_is_replaced() {
        let mut composition = Composition::default();
        composition.commit(None, "a");
        composition.caret_moved();
        assert_eq!(composition.commit(Some(0..1), "à"), vec![text("à")]);
    }

    #[test]
    fn emoji_count_two_utf16_units_and_are_erased_with_one_backspace() {
        let mut composition = Composition::default();
        composition.commit(None, "x👋");
        assert_eq!(composition.caret(), 3);
        let mut events = backspace();
        events.push(text("🙂"));
        assert_eq!(composition.commit(Some(1..3), "🙂"), events);
    }

    #[test]
    fn unmarking_commits_what_was_composed() {
        let mut composition = Composition::default();
        composition.mark("にほん");
        assert_eq!(composition.unmark(), vec![text("にほん")]);
        assert_eq!(composition.unmark(), Vec::new());
    }

    #[test]
    fn control_characters_never_go_as_text() {
        let mut composition = Composition::default();
        assert_eq!(composition.commit(None, "\n"), Vec::new());
        assert_eq!(composition.commit(None, "a\tb"), vec![text("ab")]);
    }

    #[test]
    fn only_the_last_characters_are_kept_for_replacing() {
        let mut composition = Composition::default();
        composition.commit(None, &"x".repeat(40));
        assert_eq!(composition.caret(), RECENT_CHARS);
    }
}
