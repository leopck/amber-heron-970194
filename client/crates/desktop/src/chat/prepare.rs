//! Turns into rows. Runs on a background thread: everything the drawing thread needs (strings, style runs, list
//! markers, folding) is computed here once. Colours are named by role and resolved when drawn, so a theme change does
//! not rebuild rows.

use std::{
    collections::{HashMap, HashSet},
    hash::{DefaultHasher, Hash, Hasher},
    sync::Arc,
};

use agenthub_core::{
    api::{Part, Response, Status, ToolPart, Turn},
    markdown::{Block, CodeBlock, Inline, MAX_BLOCK_LINES, Style, TokenKind},
};
use gpui::SharedString;

use super::{
    row::{AttachedFile, GeneratedFile, Nesting, OutputLength, RichText, Row, RowBody, RowKey, TextKind, ToolStep, TurnState},
    style::{Face, Ink, Run, RunStyle, Weight},
};

/// Gaps between rows, from the website's margins (`.md p { margin-bottom: 12px }` and friends).
mod gap {
    pub const BLOCK: f32 = 12.0;
    pub const LIST_ITEM: f32 = 4.0;
    pub const CODE_PIECE: f32 = 0.0;
    pub const TURN: f32 = 26.0;
    pub const HEAD: f32 = 6.0;
    pub const STEP: f32 = 6.0;
}

/// Tool groups up to this size are shown open, as on the website (`tools.length <= 2`).
const FOLD_TOOLS_ABOVE: usize = 2;
/// Characters of a tool's output shown before "Show all", as the website (`OUTPUT_CAP`).
pub const OUTPUT_CAP: usize = 4000;
/// Bytes per row of a tool output shown whole, so a huge output becomes many small rows.
const OUTPUT_PIECE_BYTES: usize = 16 * 1024;
/// File lists up to this length show as chips; longer ones fold into a summary (`FEW_FILES` on the website).
pub const FEW_FILES: usize = 6;

/// The key of a part's reader state. Part ids repeat between turns, so the turn is part of it.
pub fn part_key(turn: &str, part: &str) -> SharedString {
    format!("{turn}/{part}").into()
}

/// What the reader opened, closed or fetched; rows are rebuilt with it.
#[derive(Clone, Debug, Default)]
pub struct PrepareContext {
    /// Tool groups, thinking and file lists the reader toggled away from how they start.
    pub toggled: HashSet<SharedString>,
    /// Tool calls opened to show their input and output.
    pub open_steps: HashSet<SharedString>,
    /// Tool outputs shown whole instead of their first [`OUTPUT_CAP`] characters.
    pub whole_outputs: HashSet<SharedString>,
    /// Outputs the server shortened, fetched whole.
    pub full_outputs: HashMap<SharedString, Arc<str>>,
    /// Outputs being fetched.
    pub fetching: HashSet<SharedString>,
}

/// Rows of a block from the last build, so an unchanged block (the same `Arc`) is not converted again.
#[derive(Default)]
pub struct BlockCache {
    entries: HashMap<BlockSlot, (Arc<Block>, Vec<Arc<Row>>)>,
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct BlockSlot {
    response: usize,
    part: usize,
    block: usize,
    ptr: usize,
}

pub fn turn_state(status: &Status) -> TurnState {
    match status {
        Status::Queued => TurnState::Queued,
        Status::Running => TurnState::Running,
        Status::Done => TurnState::Done,
        Status::Error => TurnState::Failed,
        Status::Cancelled => TurnState::Cancelled,
        Status::Interrupted => TurnState::Interrupted,
        Status::Other(_) => TurnState::Done,
    }
}

struct Builder<'a> {
    cx: &'a PrepareContext,
    turn_id: SharedString,
    rows: Vec<Arc<Row>>,
}

impl Builder<'_> {
    fn key(&self, path: &[usize]) -> RowKey {
        let mut h = DefaultHasher::new();
        self.turn_id.hash(&mut h);
        path.hash(&mut h);
        RowKey(h.finish())
    }

    fn push(&mut self, path: &[usize], body: RowBody, gap_after: f32) {
        let key = self.key(path);
        self.rows.push(Arc::new(Row { key, turn_id: self.turn_id.clone(), body, gap_after }));
    }

    fn part_key(&self, part: &str) -> SharedString {
        part_key(&self.turn_id, part)
    }

    /// Whether something that starts `open_by_default` is open, given what the reader toggled.
    fn is_open(&self, key: &SharedString, open_by_default: bool) -> bool {
        open_by_default != self.cx.toggled.contains(key)
    }
}

/// All rows of a turn, reusing rows of blocks that did not change since `cache` was filled.
pub fn turn_rows(turn: &Turn, cx: &PrepareContext, cache: &mut BlockCache) -> Vec<Arc<Row>> {
    let mut b = Builder { cx, turn_id: turn.id.as_str().into(), rows: Vec::new() };
    let attachments = turn
        .attachments
        .iter()
        .map(|a| AttachedFile { name: a.name.clone().into(), url: a.url.clone().into() })
        .collect();
    let prompt = plain(turn.prompt.clone().into(), Ink::Text);
    b.push(&[0], RowBody::Prompt { text: prompt, attachments, state: turn_state(&turn.status) }, gap::BLOCK);
    let mut next_cache = BlockCache::default();
    for (ri, response) in turn.responses.iter().enumerate() {
        response_rows(&mut b, ri, response, cache, &mut next_cache);
    }
    files_row(&mut b, turn);
    if let Some(last) = b.rows.pop() {
        let mut last = Arc::unwrap_or_clone(last);
        last.gap_after = gap::TURN;
        b.rows.push(Arc::new(last));
    }
    *cache = next_cache;
    b.rows
}

fn response_label(response: &Response) -> SharedString {
    match response.kind.as_str() {
        "evaluation" | "verdict" => format!("Evaluation · judged by {}", response.label).into(),
        _ => response.label.clone().into(),
    }
}

fn response_rows(b: &mut Builder, ri: usize, response: &Response, cache: &BlockCache, next: &mut BlockCache) {
    let state = turn_state(&response.status);
    b.push(
        &[1, ri],
        RowBody::ResponseHead {
            label: response_label(response),
            model: response.model.clone().unwrap_or_default().into(),
            provider: response.provider.clone().into(),
            state,
        },
        gap::HEAD,
    );
    let running = state == TurnState::Running;
    let mut tools: Vec<(usize, &ToolPart)> = Vec::new();
    for (pi, part) in response.parts.iter().enumerate() {
        if let Part::Tool(tool) = part {
            tools.push((pi, tool));
            continue;
        }
        flush_tools(b, ri, &mut tools, false);
        match part {
            Part::Text { blocks, .. } => text_part_rows(b, ri, pi, blocks, response, cache, next),
            Part::Thinking { id, text } => {
                let part_id: SharedString = id.clone().into();
                let open = b.is_open(&b.part_key(id), false);
                let text = plain(text.clone().into(), Ink::Muted);
                b.push(&[3, ri, pi], RowBody::Thinking { part_id, text, open }, gap::BLOCK);
            }
            Part::Other { summary, .. } => b.push(&[4, ri, pi], RowBody::Note(summary.clone().into()), gap::BLOCK),
            Part::Tool(_) => unreachable!("tool parts are collected above"),
        }
    }
    flush_tools(b, ri, &mut tools, running);
    match (&response.error, state) {
        (Some(_), TurnState::Done) | (None, _) => {}
        // Stopped on purpose: the head already says so; the server's reason is a quiet note, not an error.
        (Some(reason), TurnState::Cancelled) => b.push(&[5, ri], RowBody::Note(reason.clone().into()), gap::BLOCK),
        (Some(error), _) => b.push(&[5, ri], RowBody::Error(plain(error.clone().into(), Ink::Err)), gap::BLOCK),
    }
    if running {
        b.push(&[6, ri], RowBody::Working, gap::BLOCK);
    }
}

fn text_part_rows(
    b: &mut Builder,
    ri: usize,
    pi: usize,
    blocks: &[Arc<Block>],
    response: &Response,
    cache: &BlockCache,
    next: &mut BlockCache,
) {
    for (bi, block) in blocks.iter().enumerate() {
        let slot = BlockSlot { response: ri, part: pi, block: bi, ptr: Arc::as_ptr(block) as usize };
        let rows = match cache.entries.get(&slot) {
            Some((_, rows)) => rows.clone(),
            None => {
                let start = b.rows.len();
                block_rows(b, &[2, ri, pi, bi], block, &Nesting::default(), response);
                b.rows.drain(start..).collect()
            }
        };
        b.rows.extend(rows.iter().cloned());
        next.entries.insert(slot, (block.clone(), rows));
    }
}

/// Consecutive tool calls: one line each, under a folded summary line when there are many and the answer is done.
/// The last group of a running answer stays open, as on the website.
fn flush_tools(b: &mut Builder, ri: usize, tools: &mut Vec<(usize, &ToolPart)>, running: bool) {
    let Some(&(first_pi, first)) = tools.first() else { return };
    let foldable = !running && tools.len() > FOLD_TOOLS_ABOVE;
    if foldable {
        let group = b.part_key(&first.id);
        let open = b.is_open(&group, false);
        let failed = tools.iter().filter(|(_, t)| t.status == Status::Error).count();
        b.push(&[7, ri, first_pi], RowBody::ToolGroup { group, count: tools.len(), failed, open }, gap::STEP);
        if !open {
            tools.clear();
            return;
        }
    }
    for (pi, tool) in tools.drain(..) {
        tool_rows(b, ri, pi, tool);
    }
    if let Some(last) = b.rows.last_mut() {
        Arc::make_mut(last).gap_after = gap::BLOCK;
    }
}

fn tool_rows(b: &mut Builder, ri: usize, pi: usize, tool: &ToolPart) {
    let key = b.part_key(&tool.id);
    let open = b.cx.open_steps.contains(&key);
    let step = ToolStep {
        part_id: tool.id.clone().into(),
        name: tool.name.clone().into(),
        input: first_line(&tool.input).into(),
        state: turn_state(&tool.status),
    };
    b.push(&[8, ri, pi], RowBody::ToolStep { step, open }, gap::STEP);
    if !open {
        return;
    }
    if !tool.input.is_empty() {
        let text = plain_in(tool.input.clone().into(), Face::Mono, Ink::Text2);
        b.push(&[9, ri, pi, 0], RowBody::ToolOutput { label: Some("Input".into()), text, last: tool.output.is_empty() }, gap::CODE_PIECE);
    }
    output_rows(b, ri, pi, tool, &key);
    if let Some(last) = b.rows.last_mut() {
        Arc::make_mut(last).gap_after = gap::STEP;
    }
}

fn output_rows(b: &mut Builder, ri: usize, pi: usize, tool: &ToolPart, key: &SharedString) {
    let fetched = b.cx.full_outputs.get(key);
    let output: &str = fetched.map_or(tool.output.as_str(), |o| o.as_ref());
    if output.is_empty() {
        return;
    }
    let whole = b.cx.whole_outputs.contains(key) && (fetched.is_some() || !tool.truncated);
    let shown = if whole { output } else { prefix_chars(output, OUTPUT_CAP) };
    let pieces = split_pieces(shown);
    let count = pieces.len();
    for (k, piece) in pieces.into_iter().enumerate() {
        let label = (k == 0).then(|| SharedString::from("Output"));
        let text = plain_in(SharedString::from(piece.to_owned()), Face::Mono, Ink::Text2);
        b.push(&[9, ri, pi, k + 1], RowBody::ToolOutput { label, text, last: k + 1 == count }, gap::CODE_PIECE);
    }
    let total = tool.output_length.max(output.chars().count() as u64);
    if total as usize <= OUTPUT_CAP {
        return;
    }
    let length = if b.cx.fetching.contains(key) {
        OutputLength::Fetching
    } else if whole {
        OutputLength::Whole
    } else {
        OutputLength::Shortened { total }
    };
    b.push(&[10, ri, pi], RowBody::ShowAll { part_id: tool.id.clone().into(), length }, gap::STEP);
}

/// The first `chars` characters of `text`.
fn prefix_chars(text: &str, chars: usize) -> &str {
    text.char_indices().nth(chars).map_or(text, |(end, _)| &text[..end])
}

/// `text` in pieces of at most [`MAX_BLOCK_LINES`] lines and about [`OUTPUT_PIECE_BYTES`] bytes, cut after a newline
/// where one is near.
fn split_pieces(text: &str) -> Vec<&str> {
    let mut pieces = Vec::new();
    let mut rest = text;
    while !rest.is_empty() {
        let mut end = rest.len().min(OUTPUT_PIECE_BYTES);
        if let Some((line_end, _)) = rest.match_indices('\n').nth(MAX_BLOCK_LINES - 1) {
            end = end.min(line_end + 1);
        }
        if end < rest.len()
            && let Some(newline) = rest[..end].rfind('\n')
            && newline > 0
        {
            end = end.min(newline + 1);
        }
        while !rest.is_char_boundary(end) {
            end -= 1;
        }
        let (piece, tail) = rest.split_at(end.max(1).min(rest.len()));
        pieces.push(piece.strip_suffix('\n').unwrap_or(piece));
        rest = tail;
    }
    pieces
}

fn files_row(b: &mut Builder, turn: &Turn) {
    if turn.files.is_empty() {
        return;
    }
    let group = b.part_key("files");
    let open = b.is_open(&group, turn.files.len() <= FEW_FILES);
    let files: Arc<[GeneratedFile]> = turn.files.iter().map(|f| GeneratedFile { path: f.path.clone().into(), size: f.size }).collect();
    b.push(&[11], RowBody::Files { group, files, open }, gap::BLOCK);
}

fn first_line(text: &str) -> String {
    text.lines().next().unwrap_or_default().to_owned()
}

fn block_rows(b: &mut Builder, path: &[usize], block: &Block, nesting: &Nesting, response: &Response) {
    match block {
        Block::Paragraph(inline) => {
            let text = rich(inline, Weight::Normal);
            b.push(path, RowBody::Text { text, kind: TextKind::Paragraph, nesting: nesting.clone() }, gap::BLOCK);
        }
        Block::Heading { level, text } => {
            let text = rich(text, Weight::Semibold);
            b.push(path, RowBody::Text { text, kind: TextKind::Heading(*level), nesting: nesting.clone() }, gap::BLOCK);
        }
        Block::Code(code) => {
            let body = RowBody::Code {
                lang: code.lang.clone().unwrap_or_default().into(),
                text: highlighted(code),
                first: code.first_line == 0,
                nesting: nesting.clone(),
            };
            b.push(path, body, gap::CODE_PIECE);
        }
        Block::List(list) => list_rows(b, path, list, nesting, response),
        Block::Quote(blocks) => {
            let inner = Nesting { quote_depth: nesting.quote_depth + 1, ..nesting.clone() };
            for (i, child) in blocks.iter().enumerate() {
                block_rows(b, &with(path, i), child, &inner, response);
            }
        }
        Block::Table(table) => {
            let cell = |c: &Inline| rich(c, Weight::Normal);
            let header = table.header.as_ref().map(|h| h.iter().map(|c| rich(c, Weight::Semibold)).collect());
            let rows = table.rows.iter().map(|r| r.iter().map(cell).collect()).collect();
            let copy = table_copy_text(table.header.as_deref(), &table.rows).into();
            b.push(path, RowBody::Table { align: table.align.clone(), header, rows, copy }, gap::BLOCK);
        }
        Block::Image(image) => {
            let body = RowBody::Image { url: image.url.clone().into(), alt: image.alt.clone().into() };
            b.push(path, body, gap::BLOCK);
        }
        Block::Rule => b.push(path, RowBody::Rule, gap::BLOCK),
        Block::Question(q) => {
            let body = RowBody::Question {
                question: q.question.clone().into(),
                options: q.options.iter().map(|o| SharedString::from(o.clone())).collect(),
            };
            b.push(path, body, gap::BLOCK);
        }
    }
}

fn list_rows(b: &mut Builder, path: &[usize], list: &agenthub_core::markdown::List, nesting: &Nesting, response: &Response) {
    for (i, item) in list.items.iter().enumerate() {
        let marker: SharedString = match (item.task, list.start) {
            (Some(true), _) => "☑".into(),
            (Some(false), _) => "☐".into(),
            (None, Some(start)) => format!("{}.", start + i as u64).into(),
            (None, None) => "•".into(),
        };
        let inner = Nesting { list_depth: nesting.list_depth + 1, quote_depth: nesting.quote_depth, marker: None };
        for (j, child) in item.blocks.iter().enumerate() {
            let child_nesting = Nesting { marker: (j == 0).then(|| marker.clone()), ..inner.clone() };
            let start = b.rows.len();
            block_rows(b, &with(&with(path, i), j), child, &child_nesting, response);
            if b.rows.len() > start
                && let Some(last) = b.rows.last_mut()
            {
                Arc::make_mut(last).gap_after = gap::LIST_ITEM;
            }
        }
    }
    if let Some(last) = b.rows.last_mut() {
        Arc::make_mut(last).gap_after = gap::BLOCK;
    }
}

fn with(path: &[usize], i: usize) -> Vec<usize> {
    let mut p = path.to_vec();
    p.push(i);
    p
}

fn table_copy_text(header: Option<&[Inline]>, rows: &[Vec<Inline>]) -> String {
    let line = |cells: &[Inline]| cells.iter().map(|c| c.text.as_ref()).collect::<Vec<_>>().join("\t");
    header.into_iter().map(line).chain(rows.iter().map(|r| line(r))).collect::<Vec<_>>().join("\n")
}

/// Rough metrics of the text column, for estimated heights of rows that are not measured yet.
mod metric {
    pub const CHARS_PER_LINE: f32 = 110.0;
    pub const PROMPT_CHARS_PER_LINE: f32 = 90.0;
    pub const BODY_LINE: f32 = 23.2;
    pub const CODE_LINE: f32 = 19.4;
    pub const CODE_HEAD: f32 = 36.0;
    pub const TABLE_ROW: f32 = 34.0;
    pub const SMALL_ROW: f32 = 22.0;
    pub const TOOL_STEP: f32 = 32.0;
    pub const FILE_CHIP_ROW: f32 = 40.0;
    /// Prompt bubble padding, response head and gaps of a typical turn.
    pub const TURN_OVERHEAD: f32 = 110.0;
}

fn text_lines(len: usize, per_line: f32) -> f32 {
    (len as f32 / per_line).ceil().max(1.0)
}

/// Estimated height of a row before it is drawn.
pub fn estimate_row(row: &Row) -> f32 {
    use metric::*;
    let body = match &row.body {
        RowBody::Prompt { text, .. } => text_lines(text.text.len(), PROMPT_CHARS_PER_LINE) * BODY_LINE + 24.0,
        RowBody::Text { text, kind: TextKind::Heading(_), .. } => text_lines(text.text.len(), CHARS_PER_LINE) * BODY_LINE * 1.2 + 8.0,
        RowBody::Text { text, .. } => text_lines(text.text.len(), CHARS_PER_LINE) * BODY_LINE,
        RowBody::Code { text, first, .. } => {
            text.text.lines().count().max(1) as f32 * CODE_LINE + if *first { CODE_HEAD + 12.0 } else { 0.0 } + 12.0
        }
        RowBody::ToolOutput { text, label, .. } => {
            text.text.lines().count().max(1) as f32 * CODE_LINE + if label.is_some() { SMALL_ROW } else { 0.0 }
        }
        RowBody::Table { rows, header, .. } => (rows.len() + usize::from(header.is_some())) as f32 * TABLE_ROW,
        RowBody::Image { .. } => super::render::IMAGE_HEIGHT,
        RowBody::ToolStep { .. } => TOOL_STEP,
        RowBody::Thinking { text, open: true, .. } => SMALL_ROW + text_lines(text.text.len(), CHARS_PER_LINE) * 20.0,
        RowBody::Question { options, .. } => 130.0 + (options.len() as f32 / 3.0).ceil() * 36.0,
        RowBody::Files { files, open, .. } => SMALL_ROW + if *open { (files.len() as f32 / 3.0).ceil() * FILE_CHIP_ROW } else { FILE_CHIP_ROW },
        RowBody::Error(text) => text_lines(text.text.len(), CHARS_PER_LINE) * 20.0 + 20.0,
        RowBody::ResponseHead { .. }
        | RowBody::ToolGroup { .. }
        | RowBody::ShowAll { .. }
        | RowBody::Thinking { .. }
        | RowBody::Rule
        | RowBody::Note(_)
        | RowBody::Working => SMALL_ROW,
    };
    body + row.gap_after
}

/// Estimated height of a turn whose rows are known.
pub fn estimate_rows(rows: &[Arc<Row>]) -> f32 {
    rows.iter().map(|r| estimate_row(r)).sum()
}

/// Estimated height of a turn from the size of its text alone.
pub fn estimate_weight(weight: u32) -> f32 {
    metric::TURN_OVERHEAD + text_lines(weight as usize, metric::CHARS_PER_LINE) * metric::BODY_LINE
}

fn run(len: usize, style: RunStyle) -> Run {
    Run { len: len as u32, style }
}

/// Unstyled text in one colour.
pub fn plain(text: SharedString, ink: Ink) -> RichText {
    plain_in(text, Face::Ui, ink)
}

/// Unstyled text in one face and colour.
fn plain_in(text: SharedString, face: Face, ink: Ink) -> RichText {
    let runs = if text.is_empty() { Vec::new() } else { vec![run(text.len(), RunStyle::plain(face, Weight::Normal, ink))] };
    RichText { text, runs, links: Vec::new() }
}

/// Markdown inline text: bold, italic, struck, `code` and links as style runs.
pub fn rich(inline: &Inline, weight: Weight) -> RichText {
    let text = &inline.text;
    let base = RunStyle::plain(Face::Ui, weight, Ink::Text);
    let mut runs = Vec::with_capacity(inline.spans.len() * 2 + 1);
    let mut links = Vec::new();
    let mut at = 0usize;
    for span in &inline.spans {
        let (start, end) = (span.start as usize, span.end as usize);
        if start > at {
            runs.push(run(start - at, base));
        }
        runs.push(run(end - start, span_style(span.style, weight)));
        if let Some(target) = span.link.and_then(|l| inline.links.get(l as usize)) {
            links.push((start..end, SharedString::from(target.clone())));
        }
        at = end;
    }
    if text.len() > at {
        runs.push(run(text.len() - at, base));
    }
    RichText { text: SharedString::from(text.clone()), runs, links }
}

fn span_style(style: Style, weight: Weight) -> RunStyle {
    let code = style.contains(Style::CODE);
    let link = style.contains(Style::LINK);
    RunStyle {
        face: if code { Face::Mono } else { Face::Ui },
        weight: if style.contains(Style::BOLD) { Weight::Bold } else { weight },
        italic: style.contains(Style::ITALIC),
        ink: if link { Ink::Accent } else { Ink::Text },
        code_background: code,
        link,
        strike: style.contains(Style::STRIKE),
    }
}

/// A code piece with its highlighting. The text is shared with the block, final newline included; the row hides the empty line it makes.
fn highlighted(code: &CodeBlock) -> RichText {
    let text = &code.text;
    let plain_code = RunStyle::plain(Face::Mono, Weight::Normal, Ink::Text2);
    let mut runs = Vec::with_capacity(code.spans.len() * 2 + 1);
    let mut at = 0usize;
    for token in &code.spans {
        let (start, end) = ((token.start as usize).min(text.len()), (token.end as usize).min(text.len()));
        if start >= end {
            continue;
        }
        if start > at {
            runs.push(run(start - at, plain_code));
        }
        runs.push(run(end - start, RunStyle { ink: token_ink(token.kind), ..plain_code }));
        at = end;
    }
    if text.len() > at {
        runs.push(run(text.len() - at, plain_code));
    }
    RichText { text: SharedString::from(text.clone()), runs, links: Vec::new() }
}

fn token_ink(kind: TokenKind) -> Ink {
    match kind {
        TokenKind::Keyword => Ink::Accent,
        TokenKind::String => Ink::Codex,
        TokenKind::Number => Ink::Claude,
        TokenKind::Comment => Ink::Muted,
        TokenKind::Function => Ink::DeepInfra,
        TokenKind::Type => Ink::Gemini,
        TokenKind::Constant | TokenKind::Attribute => Ink::Warn,
        TokenKind::Inserted => Ink::Ok,
        TokenKind::Deleted => Ink::Err,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use agenthub_core::markdown::Document;

    fn context() -> PrepareContext {
        PrepareContext::default()
    }

    fn turn(answer: &str, status: Status) -> Turn {
        let doc = Document::parse(answer);
        Turn {
            id: "t1".into(),
            conversation_id: "c1".into(),
            prompt: "hello".into(),
            status: status.clone(),
            created_at: 0,
            revision: Default::default(),
            attachments: Vec::new(),
            files: Vec::new(),
            responses: vec![Response {
                id: "r1".into(),
                kind: "answer".into(),
                account_id: "claude:a".into(),
                provider: "claude".into(),
                label: "Claude".into(),
                model: Some("sonnet".into()),
                status,
                parts: vec![Part::Text { id: "p1".into(), text: answer.into(), blocks: doc.blocks().into() }],
                error: None,
                started_at: None,
                finished_at: None,
            }],
        }
    }

    fn kinds(rows: &[Arc<Row>]) -> Vec<&'static str> {
        rows.iter()
            .map(|r| match &r.body {
                RowBody::Prompt { .. } => "prompt",
                RowBody::ResponseHead { .. } => "head",
                RowBody::Text { nesting, .. } if nesting.marker.is_some() => "item",
                RowBody::Text { .. } => "text",
                RowBody::Code { .. } => "code",
                RowBody::Table { .. } => "table",
                RowBody::Image { .. } => "image",
                RowBody::Working => "working",
                _ => "other",
            })
            .collect()
    }

    #[test]
    fn every_markdown_block_and_list_item_is_its_own_row() {
        let rows = turn_rows(
            &turn("Intro\n\n- one\n- two\n\n```rust\nlet a = 1;\n```\n\n|a|b|\n|-|-|\n|1|2|\n\n![x](u)\n", Status::Done),
            &context(),
            &mut BlockCache::default(),
        );
        assert_eq!(kinds(&rows), ["prompt", "head", "text", "item", "item", "code", "table", "image"]);
    }

    #[test]
    fn a_running_answer_ends_with_the_working_row() {
        let rows = turn_rows(&turn("Partial", Status::Running), &context(), &mut BlockCache::default());
        assert_eq!(kinds(&rows).last(), Some(&"working"));
    }

    #[test]
    fn unchanged_blocks_reuse_their_rows_while_streaming() {
        let mut cache = BlockCache::default();
        let mut doc = Document::parse("First paragraph.\n\nSecond");
        let mut t = turn("", Status::Running);
        t.responses[0].parts = vec![Part::Text { id: "p1".into(), text: "".into(), blocks: doc.blocks().into() }];
        let before = turn_rows(&t, &context(), &mut cache);
        doc.push(" grows.");
        t.responses[0].parts = vec![Part::Text { id: "p1".into(), text: "".into(), blocks: doc.blocks().into() }];
        let after = turn_rows(&t, &context(), &mut cache);
        assert!(Arc::ptr_eq(&before[2], &after[2]), "the finished first paragraph is the same row");
        assert_eq!(before[2].key, after[2].key);
        assert!(!Arc::ptr_eq(&before[3], &after[3]), "the growing paragraph is rebuilt");
    }

    fn tool(id: &str, output: &str, output_length: u64, truncated: bool) -> Part {
        Part::Tool(ToolPart {
            id: id.into(),
            name: "Bash".into(),
            input: "ls".into(),
            output: output.into(),
            status: Status::Done,
            truncated,
            output_length,
        })
    }

    fn with_tools(tools: Vec<Part>) -> Turn {
        let mut t = turn("Done.", Status::Done);
        let text = t.responses[0].parts.remove(0);
        t.responses[0].parts = tools;
        t.responses[0].parts.push(text);
        t
    }

    #[test]
    fn many_tool_calls_fold_into_one_line_until_opened() {
        let t = with_tools((0..3).map(|i| tool(&format!("t{i}"), "ok", 2, false)).collect());
        let folded = turn_rows(&t, &context(), &mut BlockCache::default());
        assert!(matches!(folded[2].body, RowBody::ToolGroup { count: 3, open: false, .. }));
        assert!(!folded.iter().any(|r| matches!(r.body, RowBody::ToolStep { .. })));
        let mut cx = context();
        cx.toggled.insert(part_key("t1", "t0"));
        let opened = turn_rows(&t, &cx, &mut BlockCache::default());
        assert_eq!(opened.iter().filter(|r| matches!(r.body, RowBody::ToolStep { .. })).count(), 3);
    }

    #[test]
    fn a_long_output_shows_its_start_and_offers_the_rest() {
        let output = "x".repeat(OUTPUT_CAP + 10);
        let t = with_tools(vec![tool("t0", &output, 50_000, true)]);
        let mut cx = context();
        cx.open_steps.insert(part_key("t1", "t0"));
        let rows = turn_rows(&t, &cx, &mut BlockCache::default());
        let shown: usize = rows
            .iter()
            .filter_map(|r| match &r.body {
                RowBody::ToolOutput { label: Some(l), text, .. } if l.as_ref() == "Output" => Some(text.text.len()),
                _ => None,
            })
            .sum();
        assert_eq!(shown, OUTPUT_CAP);
        assert!(rows.iter().any(|r| matches!(r.body, RowBody::ShowAll { length: OutputLength::Shortened { total: 50_000 }, .. })));
    }

    #[test]
    fn a_fetched_whole_output_comes_in_small_pieces() {
        let line = "a line of output\n";
        let whole: Arc<str> = line.repeat(MAX_BLOCK_LINES * 3).into();
        let t = with_tools(vec![tool("t0", "short preview", whole.len() as u64, true)]);
        let key = part_key("t1", "t0");
        let mut cx = context();
        cx.open_steps.insert(key.clone());
        cx.whole_outputs.insert(key.clone());
        cx.full_outputs.insert(key, whole.clone());
        let rows = turn_rows(&t, &cx, &mut BlockCache::default());
        let pieces: Vec<&RichText> = rows
            .iter()
            .filter_map(|r| match &r.body {
                RowBody::ToolOutput { text, label, .. } if label.as_deref() != Some("Input") => Some(text),
                _ => None,
            })
            .collect();
        assert_eq!(pieces.len(), 3);
        assert!(pieces.iter().all(|p| p.text.lines().count() <= MAX_BLOCK_LINES));
        let joined: String = pieces.iter().map(|p| format!("{}\n", p.text)).collect();
        assert_eq!(joined, whole.as_ref());
        assert!(rows.iter().any(|r| matches!(r.body, RowBody::ShowAll { length: OutputLength::Whole, .. })));
    }

    #[test]
    fn many_generated_files_fold_and_a_few_show() {
        let file = |i: usize| agenthub_core::api::GeneratedFile { path: format!("docs/f{i}.md"), size: Some(10) };
        let mut few = turn("Done.", Status::Done);
        few.files = (0..FEW_FILES).map(file).collect();
        let rows = turn_rows(&few, &context(), &mut BlockCache::default());
        assert!(matches!(rows.last().map(|r| &r.body), Some(RowBody::Files { open: true, .. })));
        let mut many = few.clone();
        many.files = (0..FEW_FILES + 1).map(file).collect();
        let rows = turn_rows(&many, &context(), &mut BlockCache::default());
        assert!(matches!(rows.last().map(|r| &r.body), Some(RowBody::Files { open: false, .. })));
    }

    #[test]
    fn style_runs_cover_the_text_exactly() {
        let doc = Document::parse("Some **bold** and `code` and [a link](https://x.y) end");
        let Block::Paragraph(inline) = doc.blocks()[0].as_ref() else { panic!("paragraph") };
        let text = rich(inline, Weight::Normal);
        assert_eq!(text.runs.iter().map(|r| r.len as usize).sum::<usize>(), text.text.len());
        let link_at = text.text.find("a link").expect("link text");
        assert_eq!(text.link_at(link_at).map(|s| s.as_ref()), Some("https://x.y"));
    }
}
