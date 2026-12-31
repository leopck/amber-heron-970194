//! Incremental parsing. Every top-level block but the last is finished and never parsed again; the last one is
//! parsed again on every push. An open fenced code block at the end is extended line by line instead, so a long
//! streamed code block costs only its newest lines.
use std::collections::HashMap;
use std::sync::Arc;

use pulldown_cmark::{BrokenLink, CodeBlockKind, CowStr, Event, Options, Parser, Tag, TagEnd};

use super::highlight::{self, Carry, Language};
use super::{
    Align, Block, CodeBlock, ImageRef, Inline, List, ListItem, MAX_BLOCK_LINES, Question, Span,
    Style, Table, Token,
};

const QUESTION_LANG: &str = "agenthub-question";

#[derive(Clone, Debug, Default)]
pub(super) struct State {
    text: String,
    blocks: Vec<Arc<Block>>,
    /// `blocks[..frozen]` are finished.
    frozen: usize,
    /// Byte offset of the unfinished part of `text`.
    tail_start: usize,
    /// The unfinished part is an open fenced code block.
    fence: Option<OpenFence>,
    /// Link reference definitions seen so far: normalised label → (url, title).
    refs: HashMap<String, (String, String)>,
}

impl State {
    pub(super) fn text(&self) -> &str {
        &self.text
    }

    pub(super) fn blocks(&self) -> &[Arc<Block>] {
        &self.blocks
    }

    pub(super) fn push(&mut self, delta: &str) {
        if delta.is_empty() {
            return;
        }
        self.text.push_str(delta);
        if self.fence.is_some() && self.extend_fence() {
            return;
        }
        self.reparse_tail();
    }

    /// A block is finished once the next one starts on a complete line: a half-written last line may still join the
    /// block before it (a table row, a setext underline).
    fn reparse_tail(&mut self) {
        let start = self.tail_start;
        let (tops, refs) = parse_top_level(&self.text[start..], &self.refs);
        self.refs.extend(refs);
        let last_line_start = self.text.rfind('\n').map_or(0, |n| n + 1);
        let starts: Vec<usize> = tops.iter().map(|top| start + top.start).collect();
        let mut old = self.blocks.split_off(self.frozen).into_iter();
        let mut first_unfinished = true;
        for (index, top) in tops.into_iter().enumerate() {
            let finished = starts
                .get(index + 1)
                .is_some_and(|&next| next < last_line_start);
            if !finished && first_unfinished {
                first_unfinished = false;
                self.tail_start = starts[index];
                if index + 1 == starts.len()
                    && let Some(fence) = OpenFence::at(&self.text, self.tail_start)
                {
                    self.fence = Some(fence);
                    let open = self.extend_fence();
                    debug_assert!(open, "a fence found open cannot be closed without new text");
                    return;
                }
            }
            for block in top.blocks {
                let reused = old.next().filter(|previous| **previous == block);
                self.blocks.push(reused.unwrap_or_else(|| Arc::new(block)));
            }
            if finished {
                self.frozen = self.blocks.len();
            }
        }
    }

    /// Adds the complete lines that arrived to the open code block. Returns false when its closing fence came:
    /// the code block is then finished and the text after it still has to be parsed.
    fn extend_fence(&mut self) -> bool {
        let Some(mut fence) = self.fence.take() else {
            return false;
        };
        while let Some(newline) = self.text[fence.scanned..].find('\n') {
            let line_end = fence.scanned + newline + 1;
            if fence.is_closing(&self.text[fence.scanned..line_end]) {
                let piece = fence.piece(&self.text, fence.scanned);
                self.blocks.truncate(self.frozen);
                if let Some((block, _)) = piece {
                    self.blocks.push(Arc::new(block));
                }
                self.frozen = self.blocks.len();
                self.tail_start = line_end;
                return false;
            }
            fence.scanned = line_end;
            fence.piece_lines += 1;
            if fence.piece_lines == MAX_BLOCK_LINES {
                self.freeze_piece(&mut fence);
            }
        }
        let partial = &self.text[fence.scanned..];
        let visible_end = if fence.may_become_closing(partial) {
            fence.scanned
        } else {
            self.text.len()
        };
        self.blocks.truncate(self.frozen);
        if let Some((block, _)) = fence.piece(&self.text, visible_end) {
            self.blocks.push(Arc::new(block));
        }
        self.fence = Some(fence);
        true
    }

    fn freeze_piece(&mut self, fence: &mut OpenFence) {
        let (block, carry) = fence
            .piece(&self.text, fence.scanned)
            .expect("a full piece has lines");
        self.blocks.truncate(self.frozen);
        self.blocks.push(Arc::new(block));
        self.frozen = self.blocks.len();
        fence.piece_start = fence.scanned;
        fence.piece_first_line += MAX_BLOCK_LINES as u32;
        fence.piece_lines = 0;
        fence.piece_carry = carry;
    }
}

/// An unclosed top-level fenced code block at the end of the text.
#[derive(Clone, Debug)]
struct OpenFence {
    marker: u8,
    fence_len: usize,
    indent: usize,
    lang: Option<String>,
    language: Option<&'static Language>,
    /// Complete lines before this offset belong to the code.
    scanned: usize,
    /// Start of the piece (at most MAX_BLOCK_LINES lines) still being written.
    piece_start: usize,
    piece_lines: usize,
    piece_first_line: u32,
    piece_carry: Carry,
}

impl OpenFence {
    /// The fence opened by the line at `start`, if that line is complete and no closing fence follows.
    fn at(text: &str, start: usize) -> Option<OpenFence> {
        let newline = text[start..].find('\n')?;
        let opening = &text[start..start + newline];
        let indent = opening.len() - opening.trim_start_matches(' ').len();
        let rest = &opening[indent..];
        let marker = *rest
            .as_bytes()
            .first()
            .filter(|&&b| b == b'`' || b == b'~')?;
        let fence_len = rest.bytes().take_while(|&b| b == marker).count();
        let info = rest[fence_len..].trim();
        if indent > 3 || fence_len < 3 || (marker == b'`' && info.contains('`')) {
            return None;
        }
        let lang = info.split_whitespace().next().map(str::to_string);
        if lang.as_deref() == Some(QUESTION_LANG) {
            return None;
        }
        let content_start = start + newline + 1;
        let mut fence = OpenFence {
            marker,
            fence_len,
            indent,
            language: lang.as_deref().and_then(highlight::language),
            lang,
            scanned: content_start,
            piece_start: content_start,
            piece_lines: 0,
            piece_first_line: 0,
            piece_carry: Carry::Nothing,
        };
        let closed = text[content_start..]
            .split_inclusive('\n')
            .any(|line| line.ends_with('\n') && fence.is_closing(line));
        fence.scanned = content_start;
        (!closed).then_some(fence)
    }

    fn is_closing(&self, line: &str) -> bool {
        let line = line.trim_end_matches(['\n', '\r']);
        let indent = line.len() - line.trim_start_matches(' ').len();
        let rest = &line[indent..];
        let run = rest.bytes().take_while(|&b| b == self.marker).count();
        indent <= 3 && run >= self.fence_len && rest[run..].trim().is_empty()
    }

    /// A partial last line that could still turn into the closing fence is not shown yet.
    fn may_become_closing(&self, partial: &str) -> bool {
        let trimmed = partial.trim_start_matches(' ');
        !trimmed.is_empty() && trimmed.trim_end().bytes().all(|b| b == self.marker)
    }

    /// The piece being written, up to `end`, and the highlighter state after it. `None` when it is empty and not
    /// the first piece.
    fn piece(&self, text: &str, end: usize) -> Option<(Block, Carry)> {
        let source = &text[self.piece_start..end];
        if source.is_empty() && self.piece_first_line > 0 {
            return None;
        }
        let code = strip_indent(source, self.indent);
        let (spans, carry) = match self.language {
            Some(language) => highlight::highlight(language, &code, self.piece_carry),
            None => (Vec::new(), Carry::Nothing),
        };
        let block = CodeBlock {
            lang: self.lang.clone(),
            text: Arc::from(code),
            spans,
            first_line: self.piece_first_line,
        };
        Some((Block::Code(block), carry))
    }
}

fn strip_indent(source: &str, indent: usize) -> String {
    if indent == 0 {
        return source.to_string();
    }
    source
        .split_inclusive('\n')
        .map(|line| {
            let spaces = line.bytes().take(indent).take_while(|&b| b == b' ').count();
            &line[spaces..]
        })
        .collect()
}

struct TopBlock {
    start: usize,
    blocks: Vec<Block>,
}

fn options() -> Options {
    Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS
}

fn normalise_label(label: &str) -> String {
    label
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
        .to_lowercase()
}

type RefMap = HashMap<String, (String, String)>;

/// The top-level blocks of `text` (offsets relative to it) and the link definitions it contains.
fn parse_top_level(text: &str, known_refs: &RefMap) -> (Vec<TopBlock>, RefMap) {
    let mut resolve = |link: BrokenLink<'_>| {
        known_refs
            .get(&normalise_label(&link.reference))
            .map(|(url, title)| (CowStr::from(url.clone()), CowStr::from(title.clone())))
    };
    let mut iter = Parser::new_with_broken_link_callback(text, options(), Some(&mut resolve))
        .into_offset_iter();
    let mut tops = Vec::new();
    let mut events = Vec::new();
    let mut depth = 0usize;
    let mut start = 0;
    for (event, range) in iter.by_ref() {
        match &event {
            Event::Start(_) => {
                if depth == 0 {
                    start = range.start;
                }
                depth += 1;
            }
            Event::End(_) => depth -= 1,
            _ if depth == 0 => start = range.start,
            _ => {}
        }
        events.push(event);
        if depth == 0 {
            let blocks = Converter {
                events: &events,
                at: 0,
            }
            .blocks()
            .into_iter()
            .flat_map(split_long)
            .collect();
            tops.push(TopBlock { start, blocks });
            events.clear();
        }
    }
    let refs = iter
        .reference_definitions()
        .iter()
        .map(|(label, def)| {
            (
                normalise_label(label),
                (
                    def.dest.to_string(),
                    def.title.as_deref().unwrap_or("").to_string(),
                ),
            )
        })
        .collect();
    (tops, refs)
}

// ------------------------------------------------------------------------------------------------ events → blocks

struct Converter<'e, 'a> {
    events: &'e [Event<'a>],
    at: usize,
}

fn is_inline_start(tag: &Tag<'_>) -> bool {
    matches!(
        tag,
        Tag::Emphasis
            | Tag::Strong
            | Tag::Strikethrough
            | Tag::Link { .. }
            | Tag::Image { .. }
            | Tag::Superscript
            | Tag::Subscript
    )
}

fn is_inline_event(event: &Event<'_>) -> bool {
    match event {
        Event::Start(tag) => is_inline_start(tag),
        Event::End(_) | Event::Rule | Event::TaskListMarker(_) => false,
        _ => true,
    }
}

impl Converter<'_, '_> {
    fn next(&mut self) -> Option<&Event<'_>> {
        let event = self.events.get(self.at);
        self.at += 1;
        event
    }

    /// Blocks up to (not including) the `End` that closes the enclosing container.
    fn blocks(&mut self) -> Vec<Block> {
        let mut out = Vec::new();
        while let Some(event) = self.events.get(self.at) {
            match event {
                Event::End(_) => break,
                Event::Rule => {
                    self.at += 1;
                    out.push(Block::Rule);
                }
                Event::TaskListMarker(_) => self.at += 1,
                Event::Start(tag) if !is_inline_start(tag) => {
                    let tag = tag.clone();
                    self.at += 1;
                    out.extend(self.container(tag));
                    self.at += 1; // its End
                }
                _ => out.extend(paragraph_blocks(self.inline())),
            }
        }
        out
    }

    fn container(&mut self, tag: Tag<'_>) -> Vec<Block> {
        match tag {
            Tag::Paragraph => paragraph_blocks(self.inline()),
            Tag::Heading { level, .. } => vec![Block::Heading {
                level: level as u8,
                text: self.inline().into_inline(),
            }],
            Tag::CodeBlock(kind) => {
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => {
                        info.split_whitespace().next().map(str::to_string)
                    }
                    CodeBlockKind::Indented => None,
                };
                vec![code_block(lang, self.plain_text())]
            }
            Tag::List(start) => vec![Block::List(List {
                start,
                items: self.list_items(),
            })],
            Tag::BlockQuote(_) => vec![Block::Quote(self.blocks())],
            Tag::Table(align) => vec![Block::Table(self.table(&align))],
            Tag::HtmlBlock => {
                let text = self.plain_text();
                vec![Block::Paragraph(Inline {
                    text: Arc::from(text.trim_end()),
                    ..Inline::default()
                })]
            }
            _ => {
                self.skip_to_end();
                Vec::new()
            }
        }
    }

    fn skip_to_end(&mut self) {
        let mut depth = 0usize;
        while let Some(event) = self.events.get(self.at) {
            match event {
                Event::Start(_) => depth += 1,
                Event::End(_) if depth == 0 => return,
                Event::End(_) => depth -= 1,
                _ => {}
            }
            self.at += 1;
        }
    }

    /// Text of a code or HTML block, up to its End.
    fn plain_text(&mut self) -> String {
        let mut text = String::new();
        while let Some(Event::Text(piece) | Event::Html(piece)) = self.events.get(self.at) {
            text.push_str(piece);
            self.at += 1;
        }
        text
    }

    fn list_items(&mut self) -> Vec<ListItem> {
        let mut items = Vec::new();
        while let Some(Event::Start(Tag::Item)) = self.events.get(self.at) {
            self.at += 1;
            let task = match self.events.get(self.at) {
                Some(Event::TaskListMarker(done)) => {
                    let done = *done;
                    self.at += 1;
                    Some(done)
                }
                _ => None,
            };
            items.push(ListItem {
                task,
                blocks: self.blocks(),
            });
            self.at += 1; // End(Item)
        }
        items
    }

    fn table(&mut self, align: &[pulldown_cmark::Alignment]) -> Table {
        let align = align.iter().map(|a| match a {
            pulldown_cmark::Alignment::None => Align::None,
            pulldown_cmark::Alignment::Left => Align::Left,
            pulldown_cmark::Alignment::Center => Align::Center,
            pulldown_cmark::Alignment::Right => Align::Right,
        });
        let mut table = Table {
            align: align.collect(),
            header: None,
            rows: Vec::new(),
        };
        while let Some(Event::Start(tag @ (Tag::TableHead | Tag::TableRow))) =
            self.events.get(self.at)
        {
            let is_head = matches!(tag, Tag::TableHead);
            self.at += 1;
            let cells = self.table_cells();
            self.at += 1; // End(TableHead | TableRow)
            if is_head {
                table.header = Some(cells);
            } else {
                table.rows.push(cells);
            }
        }
        table
    }

    fn table_cells(&mut self) -> Vec<Inline> {
        let mut cells = Vec::new();
        while let Some(Event::Start(Tag::TableCell)) = self.events.get(self.at) {
            self.at += 1;
            cells.push(self.inline().into_inline());
            self.at += 1; // End(TableCell)
        }
        cells
    }

    /// Inline content up to the end of the enclosing block.
    fn inline(&mut self) -> InlineBuilder {
        let mut builder = InlineBuilder::default();
        while let Some(event) = self.events.get(self.at) {
            if !is_inline_event(event) && !matches!(event, Event::End(end) if builder.closes(end)) {
                break;
            }
            let event = self.next().expect("checked above").clone();
            builder.add(event);
        }
        builder
    }
}

/// A paragraph that is only pictures becomes picture blocks.
fn paragraph_blocks(builder: InlineBuilder) -> Vec<Block> {
    if !builder.images.is_empty() && !builder.has_other_content {
        return builder.images.into_iter().map(Block::Image).collect();
    }
    let inline = builder.into_inline();
    if inline.text.is_empty() {
        return Vec::new();
    }
    vec![Block::Paragraph(inline)]
}

fn code_block(lang: Option<String>, text: String) -> Block {
    if lang.as_deref() == Some(QUESTION_LANG) {
        return Block::Question(question(&text));
    }
    let spans = match lang.as_deref().and_then(highlight::language) {
        Some(language) => highlight::highlight(language, &text, Carry::Nothing).0,
        None => Vec::new(),
    };
    Block::Code(CodeBlock {
        lang,
        text: Arc::from(text),
        spans,
        first_line: 0,
    })
}

fn question(text: &str) -> Question {
    let mut lines = text.lines().map(str::trim).filter(|line| !line.is_empty());
    let question = lines.next().unwrap_or_default().to_string();
    let options = lines
        .filter_map(|line| line.strip_prefix("- ").or_else(|| line.strip_prefix("* ")))
        .map(|option| option.trim().to_string())
        .collect();
    Question { question, options }
}

#[derive(Default)]
struct InlineBuilder {
    text: String,
    spans: Vec<Span>,
    /// Link targets of the finished inline.
    targets: Vec<String>,
    styles: Vec<Style>,
    links: Vec<Option<u32>>,
    /// Open inline tags, so an `End` can be told apart from the block's own.
    open: usize,
    /// Inside an image: its alt text collects here.
    image: Option<ImageRef>,
    images: Vec<ImageRef>,
    has_other_content: bool,
}

impl InlineBuilder {
    fn closes(&self, _end: &TagEnd) -> bool {
        self.open > 0
    }

    fn style(&self) -> Style {
        self.styles.last().copied().unwrap_or_default()
    }

    fn link(&self) -> Option<u32> {
        self.links.last().copied().flatten()
    }

    fn add(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(TagEnd::Image) => {
                self.open -= 1;
                if let Some(image) = self.image.take() {
                    let link = self.add_link(image.url.clone());
                    self.links.push(Some(link));
                    self.styles.push(self.style().with(Style::LINK));
                    let had_other_content = self.has_other_content;
                    self.text(&image.alt.clone(), Style::PLAIN);
                    self.has_other_content = had_other_content;
                    self.styles.pop();
                    self.links.pop();
                    self.images.push(image);
                }
            }
            Event::End(_) => {
                self.open -= 1;
                self.styles.pop();
                self.links.pop();
            }
            Event::Text(text) => self.text(&text, Style::PLAIN),
            Event::Code(text) => self.text(&text, Style::CODE),
            Event::InlineMath(text) | Event::DisplayMath(text) => self.text(&text, Style::CODE),
            Event::Html(text) | Event::InlineHtml(text) => self.text(&text, Style::PLAIN),
            Event::FootnoteReference(label) => self.text(&format!("[{label}]"), Style::PLAIN),
            Event::SoftBreak => self.text(" ", Style::PLAIN),
            Event::HardBreak => self.text("\n", Style::PLAIN),
            Event::Rule | Event::TaskListMarker(_) => {}
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        self.open += 1;
        let style = self.style();
        let link = self.link();
        let (style, link) = match tag {
            Tag::Emphasis => (style.with(Style::ITALIC), link),
            Tag::Strong => (style.with(Style::BOLD), link),
            Tag::Strikethrough => (style.with(Style::STRIKE), link),
            Tag::Link { dest_url, .. } => (
                style.with(Style::LINK),
                Some(self.add_link(dest_url.to_string())),
            ),
            Tag::Image {
                dest_url, title, ..
            } => {
                self.image = Some(ImageRef {
                    url: dest_url.to_string(),
                    alt: String::new(),
                    title: title.to_string(),
                });
                (style, link)
            }
            _ => (style, link),
        };
        self.styles.push(style);
        self.links.push(link);
    }

    fn add_link(&mut self, url: String) -> u32 {
        self.targets.push(url);
        self.targets.len() as u32 - 1
    }

    fn text(&mut self, text: &str, extra: Style) {
        if let Some(image) = &mut self.image {
            image.alt.push_str(text);
            return;
        }
        if !text.trim().is_empty() {
            self.has_other_content = true;
        }
        let style = self.style().with(extra);
        let link = self.link();
        let start = self.text.len() as u32;
        self.text.push_str(text);
        let end = self.text.len() as u32;
        if style == Style::PLAIN && link.is_none() {
            return;
        }
        match self.spans.last_mut() {
            Some(last) if last.end == start && last.style == style && last.link == link => {
                last.end = end
            }
            _ => self.spans.push(Span {
                start,
                end,
                style,
                link,
            }),
        }
    }

    fn into_inline(self) -> Inline {
        Inline {
            text: Arc::from(self.text),
            spans: self.spans,
            links: self.targets,
        }
    }
}

// ------------------------------------------------------------------------------------------------ long blocks

fn line_count(block: &Block) -> usize {
    match block {
        Block::Paragraph(inline) | Block::Heading { text: inline, .. } => {
            inline.text.matches('\n').count() + 1
        }
        Block::Code(code) => code.text.lines().count().max(1),
        Block::List(list) => list.items.iter().map(item_lines).sum(),
        Block::Quote(blocks) => blocks.iter().map(line_count).sum(),
        Block::Table(table) => table.rows.len() + 1,
        Block::Question(question) => question.options.len() + 1,
        Block::Image(_) | Block::Rule => 1,
    }
}

fn item_lines(item: &ListItem) -> usize {
    item.blocks.iter().map(line_count).sum::<usize>().max(1)
}

/// Splits a top-level block into pieces of at most about MAX_BLOCK_LINES lines.
fn split_long(block: Block) -> Vec<Block> {
    if line_count(&block) <= MAX_BLOCK_LINES {
        return vec![block];
    }
    match block {
        Block::Code(code) => split_code(code),
        Block::Paragraph(inline) => split_lines(&inline)
            .into_iter()
            .map(Block::Paragraph)
            .collect(),
        Block::List(list) => split_list(list),
        Block::Table(table) => split_table(table),
        Block::Quote(blocks) => group_by_lines(blocks, line_count)
            .into_iter()
            .map(Block::Quote)
            .collect(),
        other => vec![other],
    }
}

/// Byte ranges of groups of at most MAX_BLOCK_LINES lines.
fn line_groups(text: &str) -> Vec<(usize, usize)> {
    let mut groups = Vec::new();
    let (mut start, mut lines) = (0, 0);
    for (index, _) in text.match_indices('\n') {
        lines += 1;
        if lines == MAX_BLOCK_LINES {
            groups.push((start, index + 1));
            start = index + 1;
            lines = 0;
        }
    }
    if start < text.len() {
        groups.push((start, text.len()));
    }
    groups
}

fn split_code(code: CodeBlock) -> Vec<Block> {
    line_groups(&code.text)
        .into_iter()
        .enumerate()
        .map(|(index, (start, end))| {
            let spans = clip(&code.spans, start, end, |t, s, e| Token {
                start: s,
                end: e,
                ..*t
            });
            Block::Code(CodeBlock {
                lang: code.lang.clone(),
                text: Arc::from(&code.text[start..end]),
                spans,
                first_line: code.first_line + (index * MAX_BLOCK_LINES) as u32,
            })
        })
        .collect()
}

fn split_lines(inline: &Inline) -> Vec<Inline> {
    line_groups(&inline.text)
        .into_iter()
        .map(|(start, end)| Inline {
            text: Arc::from(&inline.text[start..end]),
            spans: clip(&inline.spans, start, end, |s, a, b| Span {
                start: a,
                end: b,
                ..*s
            }),
            links: inline.links.clone(),
        })
        .collect()
}

trait Ranged {
    fn range(&self) -> (u32, u32);
}

impl Ranged for Token {
    fn range(&self) -> (u32, u32) {
        (self.start, self.end)
    }
}

impl Ranged for Span {
    fn range(&self) -> (u32, u32) {
        (self.start, self.end)
    }
}

/// The ranges that overlap `start..end`, cut to it and made relative to `start`.
fn clip<T: Ranged>(
    items: &[T],
    start: usize,
    end: usize,
    rebuild: impl Fn(&T, u32, u32) -> T,
) -> Vec<T> {
    let (start, end) = (start as u32, end as u32);
    items
        .iter()
        .filter(|item| item.range().0 < end && item.range().1 > start)
        .map(|item| {
            let (a, b) = item.range();
            rebuild(item, a.max(start) - start, b.min(end) - start)
        })
        .collect()
}

fn group_by_lines<T>(items: Vec<T>, lines: impl Fn(&T) -> usize) -> Vec<Vec<T>> {
    let mut groups = Vec::new();
    let mut group = Vec::new();
    let mut count = 0;
    for item in items {
        let n = lines(&item);
        if !group.is_empty() && count + n > MAX_BLOCK_LINES {
            groups.push(std::mem::take(&mut group));
            count = 0;
        }
        count += n;
        group.push(item);
    }
    if !group.is_empty() {
        groups.push(group);
    }
    groups
}

fn split_list(list: List) -> Vec<Block> {
    let mut number = list.start;
    group_by_lines(list.items, item_lines)
        .into_iter()
        .map(|items| {
            let start = number;
            number = number.map(|n| n + items.len() as u64);
            Block::List(List { start, items })
        })
        .collect()
}

fn split_table(table: Table) -> Vec<Block> {
    let mut header = table.header;
    let mut rows = table.rows.into_iter().peekable();
    let mut pieces = Vec::new();
    while rows.peek().is_some() {
        let piece: Vec<_> = rows.by_ref().take(MAX_BLOCK_LINES).collect();
        pieces.push(Block::Table(Table {
            align: table.align.clone(),
            header: header.take(),
            rows: piece,
        }));
    }
    pieces
}

#[cfg(test)]
mod tests {
    use super::super::{Document, TokenKind};
    use super::*;

    fn kinds(doc: &Document) -> Vec<&'static str> {
        doc.blocks()
            .iter()
            .map(|b| match **b {
                Block::Paragraph(_) => "p",
                Block::Heading { .. } => "h",
                Block::Code(_) => "code",
                Block::List(_) => "list",
                Block::Quote(_) => "quote",
                Block::Table(_) => "table",
                Block::Image(_) => "img",
                Block::Rule => "hr",
                Block::Question(_) => "q",
            })
            .collect()
    }

    const SAMPLE: &str = "# Title\n\nSome **bold** and *it* with `code` and [a link](https://x.y).\n\n- one\n- [x] two\n\n> quoted\n\n| a | b |\n|:--|--:|\n| 1 | 2 |\n\n---\n\n![pic](https://img/p.png)\n\n```rust\nfn main() {}\n```\n\n```agenthub-question\nWhich one?\n- Red\n- Blue\n```\n";

    #[test]
    fn parses_every_kind_of_block() {
        let doc = Document::parse(SAMPLE);
        assert_eq!(
            kinds(&doc),
            ["h", "p", "list", "quote", "table", "hr", "img", "code", "q"]
        );
        let Block::Paragraph(inline) = &*doc.blocks()[1] else {
            panic!()
        };
        assert_eq!(&*inline.text, "Some bold and it with code and a link.");
        let styled = |s: &Span| (&inline.text[s.start as usize..s.end as usize], s.style);
        let spans: Vec<_> = inline.spans.iter().map(styled).collect();
        assert_eq!(
            spans,
            [
                ("bold", Style::BOLD),
                ("it", Style::ITALIC),
                ("code", Style::CODE),
                ("a link", Style::LINK)
            ]
        );
        assert_eq!(inline.links, ["https://x.y"]);
        let Block::Question(q) = &*doc.blocks()[8] else {
            panic!()
        };
        assert_eq!(
            (q.question.as_str(), q.options.clone()),
            ("Which one?", vec!["Red".to_string(), "Blue".to_string()])
        );
        let Block::List(list) = &*doc.blocks()[2] else {
            panic!()
        };
        assert_eq!(list.items[1].task, Some(true));
    }

    #[test]
    fn streaming_in_any_pieces_gives_the_same_blocks_as_parsing_at_once() {
        let whole = Document::parse(SAMPLE);
        for size in [1, 3, 7, 50] {
            let mut doc = Document::new();
            let chars: Vec<char> = SAMPLE.chars().collect();
            for piece in chars.chunks(size) {
                doc.push(&piece.iter().collect::<String>());
            }
            for (index, (got, want)) in doc.blocks().iter().zip(whole.blocks()).enumerate() {
                assert_eq!(got, want, "block {index}, pieces of {size}");
            }
            assert_eq!(doc.blocks().len(), whole.blocks().len(), "pieces of {size}");
        }
    }

    #[test]
    fn finished_blocks_keep_their_arc_while_the_answer_grows() {
        let mut doc = Document::parse("First paragraph.\n\nSecond");
        let first = doc.blocks()[0].clone();
        doc.push(" grows\n\nThird");
        assert!(Arc::ptr_eq(&first, &doc.blocks()[0]));
        assert_eq!(kinds(&doc), ["p", "p", "p"]);
    }

    #[test]
    fn a_streamed_code_block_is_split_into_pieces_of_at_most_200_lines() {
        let mut doc = Document::parse("Intro\n\n```python\n");
        for i in 0..450 {
            doc.push(&format!("x{i} = 'value {i}'  # note\n"));
        }
        let first_piece = doc.blocks()[1].clone();
        doc.push("```\n\nAfter.");
        assert_eq!(kinds(&doc), ["p", "code", "code", "code", "p"]);
        assert!(Arc::ptr_eq(&first_piece, &doc.blocks()[1]));
        let Block::Code(last) = &*doc.blocks()[3] else {
            panic!()
        };
        assert_eq!((last.first_line, last.text.lines().count()), (400, 50));
        assert!(last.spans.iter().any(|t| t.kind == TokenKind::Comment));
        let whole = Document::parse(doc.text());
        assert_eq!(whole.blocks(), doc.blocks());
    }

    #[test]
    fn a_half_written_closing_fence_is_not_shown_as_code() {
        let mut doc = Document::parse("```\nline\n``");
        let Block::Code(code) = &*doc.blocks()[0] else {
            panic!()
        };
        assert_eq!(&*code.text, "line\n");
        doc.push("`\nafter");
        assert_eq!(kinds(&doc), ["code", "p"]);
    }

    #[test]
    fn a_long_list_is_split_and_keeps_its_numbering() {
        let text: String = (1..=450).map(|i| format!("{i}. item\n")).collect();
        let doc = Document::parse(&text);
        let starts: Vec<_> = doc
            .blocks()
            .iter()
            .map(|b| match &**b {
                Block::List(l) => l.start,
                _ => None,
            })
            .collect();
        assert_eq!(starts, [Some(1), Some(201), Some(401)]);
    }

    #[test]
    fn reference_links_resolve_across_finished_blocks() {
        let mut doc = Document::parse("[site]: https://example.com\n\nSee ");
        doc.push("[the site][site].");
        let Block::Paragraph(inline) = &*doc.blocks()[0] else {
            panic!()
        };
        assert_eq!(inline.links, ["https://example.com"]);
    }
}
