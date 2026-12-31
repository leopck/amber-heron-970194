//! A conversation as list rows: one row per Markdown block, list item, code piece, tool group or header. Rows are
//! built off the drawing thread ([`super::prepare`]) and only read while drawing.

use std::{ops::Range, sync::Arc};

use agenthub_core::markdown::Align;
use gpui::SharedString;

use super::style::Run;

/// Text ready to shape: the string, its style runs (covering it exactly) and where its links are.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct RichText {
    pub text: SharedString,
    pub runs: Vec<Run>,
    pub links: Vec<(Range<usize>, SharedString)>,
}

impl RichText {
    pub fn link_at(&self, offset: usize) -> Option<&SharedString> {
        self.links.iter().find(|(range, _)| range.contains(&offset)).map(|(_, url)| url)
    }
}

/// How a block of text is set.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextKind {
    Paragraph,
    Heading(u8),
}

/// Where a text row sits: nesting in lists and quotes, and the list marker it carries.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Nesting {
    pub list_depth: u8,
    pub quote_depth: u8,
    pub marker: Option<SharedString>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TurnState {
    Queued,
    Running,
    Done,
    Failed,
    Cancelled,
    Interrupted,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ToolStep {
    pub part_id: SharedString,
    pub name: SharedString,
    pub input: SharedString,
    pub output: SharedString,
    pub state: TurnState,
    pub truncated: bool,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowBody {
    /// The person's message, on the right.
    Prompt { text: RichText, attachments: Vec<SharedString>, state: TurnState },
    /// Who answers: account label, model, state.
    ResponseHead { label: SharedString, model: SharedString, provider: SharedString, state: TurnState },
    Text { text: RichText, kind: TextKind, nesting: Nesting },
    /// A piece of a code block; long blocks come in several pieces so each row stays small.
    Code { lang: SharedString, text: RichText, first: bool, nesting: Nesting },
    Table { align: Vec<Align>, header: Option<Vec<RichText>>, rows: Vec<Vec<RichText>>, copy: SharedString },
    Image { url: SharedString, alt: SharedString },
    Rule,
    /// Several tool steps, folded into one line until opened.
    Tools { group: SharedString, steps: Arc<[ToolStep]>, open: bool },
    Thinking { part_id: SharedString, text: RichText, open: bool },
    Question { response_id: SharedString, question: SharedString, options: Vec<SharedString>, live: bool },
    Error(RichText),
    Note(SharedString),
    /// The answer is still being written.
    Working,
}

/// Identity of a row across rebuilds of its turn: same key and same content means the row need not be measured again.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct RowKey(pub u64);

#[derive(Clone, Debug, PartialEq)]
pub struct Row {
    pub key: RowKey,
    pub turn_id: SharedString,
    pub body: RowBody,
    /// Space below this row, in pixels, so blocks keep the website's rhythm.
    pub gap_after: f32,
}

impl Row {
    /// Text that selection and copying work on. Rows without it are skipped when copying.
    pub fn selectable_text(&self) -> Option<&RichText> {
        match &self.body {
            RowBody::Prompt { text, .. }
            | RowBody::Text { text, .. }
            | RowBody::Code { text, .. }
            | RowBody::Error(text) => Some(text),
            RowBody::Thinking { text, open: true, .. } => Some(text),
            _ => None,
        }
    }

    /// Text copied for this row when a selection runs through it.
    pub fn copy_text(&self) -> Option<&str> {
        match &self.body {
            RowBody::Table { copy, .. } => Some(copy),
            RowBody::Image { alt, .. } => Some(alt),
            _ => self.selectable_text().map(|t| t.text.as_ref()),
        }
    }

    /// What separates this row from the previous one in copied text.
    pub fn joiner_before(&self) -> &'static str {
        match &self.body {
            RowBody::Code { first: false, .. } => "\n",
            RowBody::Text { nesting, .. } if nesting.marker.is_some() => "\n",
            _ => "\n\n",
        }
    }
}
