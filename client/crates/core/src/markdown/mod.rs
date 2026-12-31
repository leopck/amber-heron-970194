//! Markdown answers as blocks ready to shape and draw. A streamed answer grows with [`Document::push`], which
//! re-parses only from the last unfinished top-level block; a finished block keeps the same `Arc`.
mod highlight;
mod parse;

use std::sync::Arc;

pub use highlight::TokenKind;

/// One row of a rendered answer. Long blocks are split so that none has more than about [`MAX_BLOCK_LINES`] lines.
#[derive(Clone, Debug, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading {
        level: u8,
        text: Inline,
    },
    Code(CodeBlock),
    List(List),
    Quote(Vec<Block>),
    Table(Table),
    Image(ImageRef),
    Rule,
    /// A fenced `agenthub-question` block: the agent asks the person to choose.
    Question(Question),
}

pub const MAX_BLOCK_LINES: usize = 200;

/// Text with styles: one string, plus byte ranges into it.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Inline {
    /// Shared, so a UI can keep it without a copy.
    pub text: Arc<str>,
    /// Sorted by `start`, never overlapping; text outside every span is plain.
    pub spans: Vec<Span>,
    /// Link targets, indexed by [`Span::link`].
    pub links: Vec<String>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Span {
    pub start: u32,
    pub end: u32,
    pub style: Style,
    pub link: Option<u32>,
}

/// A set of text styles.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct Style(u8);

impl Style {
    pub const PLAIN: Style = Style(0);
    pub const BOLD: Style = Style(1);
    pub const ITALIC: Style = Style(2);
    pub const STRIKE: Style = Style(4);
    pub const CODE: Style = Style(8);
    pub const LINK: Style = Style(16);

    pub fn contains(self, other: Style) -> bool {
        self.0 & other.0 == other.0
    }

    pub fn with(self, other: Style) -> Style {
        Style(self.0 | other.0)
    }

    pub fn bits(self) -> u8 {
        self.0
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct CodeBlock {
    pub lang: Option<String>,
    /// The lines of this piece, each ending in `\n` except possibly the last.
    pub text: Arc<str>,
    /// Highlighted ranges (byte offsets into `text`), sorted, never overlapping.
    pub spans: Vec<Token>,
    /// Line number of the first line within the whole code block (0 for the first piece).
    pub first_line: u32,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Token {
    pub start: u32,
    pub end: u32,
    pub kind: TokenKind,
}

#[derive(Clone, Debug, PartialEq)]
pub struct List {
    /// The number of the first item of an ordered list; `None` for bullets.
    pub start: Option<u64>,
    pub items: Vec<ListItem>,
}

#[derive(Clone, Debug, PartialEq)]
pub struct ListItem {
    /// `Some(done)` for a task list item.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Align {
    None,
    Left,
    Center,
    Right,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Table {
    pub align: Vec<Align>,
    /// Only the first piece of a split table has the header.
    pub header: Option<Vec<Inline>>,
    pub rows: Vec<Vec<Inline>>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ImageRef {
    pub url: String,
    pub alt: String,
    pub title: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Question {
    pub question: String,
    pub options: Vec<String>,
}

/// A Markdown text and its blocks.
#[derive(Clone, Debug, Default)]
pub struct Document {
    state: parse::State,
}

impl Document {
    pub fn new() -> Self {
        Self::default()
    }

    pub fn parse(text: &str) -> Self {
        let mut doc = Self::new();
        doc.push(text);
        doc
    }

    /// Appends streamed text. Blocks before the last unfinished one are not touched.
    pub fn push(&mut self, delta: &str) {
        self.state.push(delta);
    }

    pub fn blocks(&self) -> &[Arc<Block>] {
        self.state.blocks()
    }

    pub fn text(&self) -> &str {
        self.state.text()
    }
}
