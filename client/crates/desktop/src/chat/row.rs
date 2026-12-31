//! A conversation as list rows: one row per Markdown block, list item, code piece, tool step or header. Rows are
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

impl TurnState {
    pub fn is_finished(self) -> bool {
        !matches!(self, TurnState::Queued | TurnState::Running)
    }
}

/// One tool call's head line: what was called, with what, and how it went.
#[derive(Clone, Debug, PartialEq)]
pub struct ToolStep {
    pub part_id: SharedString,
    pub name: SharedString,
    pub input: SharedString,
    pub state: TurnState,
}

/// A file the person attached to their message.
#[derive(Clone, Debug, PartialEq)]
pub struct AttachedFile {
    pub name: SharedString,
    /// Server path of the file.
    pub url: SharedString,
}

/// A file the turn created or changed in the project.
#[derive(Clone, Debug, PartialEq)]
pub struct GeneratedFile {
    pub path: SharedString,
    pub size: Option<u64>,
}

/// What a "Show all" row offers for a long tool output.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OutputLength {
    /// Only the first part is shown; `total` characters exist.
    Shortened { total: u64 },
    /// The whole output is being fetched.
    Fetching,
    /// Everything is shown; the row offers to shorten it again.
    Whole,
}

#[derive(Clone, Debug, PartialEq)]
pub enum RowBody {
    /// The person's message, on the right.
    Prompt { text: RichText, attachments: Vec<AttachedFile>, state: TurnState },
    /// Who answers: account label, model, state.
    ResponseHead { label: SharedString, model: SharedString, provider: SharedString, state: TurnState },
    Text { text: RichText, kind: TextKind, nesting: Nesting },
    /// A piece of a code block; long blocks come in several pieces so each row stays small.
    Code { lang: SharedString, text: RichText, first: bool, nesting: Nesting },
    Table { align: Vec<Align>, header: Option<Vec<RichText>>, rows: Vec<Vec<RichText>>, copy: SharedString },
    Image { url: SharedString, alt: SharedString },
    Rule,
    /// Several tool calls folded into one line until opened.
    ToolGroup { group: SharedString, count: usize, failed: usize, open: bool },
    ToolStep { step: ToolStep, open: bool },
    /// A piece of an opened tool call's input or output; long outputs come in several pieces.
    ToolOutput { label: Option<SharedString>, text: RichText, last: bool },
    ShowAll { part_id: SharedString, length: OutputLength },
    Thinking { part_id: SharedString, text: RichText, open: bool },
    Question { question: SharedString, options: Vec<SharedString> },
    /// "Files created or updated": a few as chips, many folded into a summary until opened.
    Files { group: SharedString, files: Arc<[GeneratedFile]>, open: bool },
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
            | RowBody::ToolOutput { text, .. }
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
            RowBody::Code { first: false, .. } | RowBody::ToolOutput { label: None, .. } => "",
            RowBody::Text { nesting, .. } if nesting.marker.is_some() => "\n",
            _ => "\n\n",
        }
    }

    /// Bytes of text this row shapes when it is first drawn: the measure for spreading new rows over frames.
    pub fn shaping_bytes(&self) -> usize {
        match &self.body {
            RowBody::Table { copy, .. } => copy.len(),
            RowBody::Question { question, options } => question.len() + options.iter().map(|o| o.len()).sum::<usize>(),
            RowBody::Thinking { open: false, .. } => 0,
            _ => self.selectable_text().map_or(0, |t| t.text.len()),
        }
    }
}
