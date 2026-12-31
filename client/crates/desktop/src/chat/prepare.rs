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
    markdown::{Block, CodeBlock, Inline, Style, TokenKind},
};
use gpui::SharedString;

use super::{
    row::{Nesting, RichText, Row, RowBody, RowKey, TextKind, ToolStep, TurnState},
    style::{Face, Ink, Run, RunStyle, Weight},
};

/// Gaps between rows, from the website's margins (`.md p { margin-bottom: 12px }` and friends).
mod gap {
    pub const BLOCK: f32 = 12.0;
    pub const LIST_ITEM: f32 = 4.0;
    pub const CODE_PIECE: f32 = 0.0;
    pub const TURN: f32 = 26.0;
    pub const HEAD: f32 = 6.0;
}

/// Tool groups up to this size are shown open, as on the website (`tools.length <= 2`).
const FOLD_TOOLS_ABOVE: usize = 2;

/// What the reader opened or closed by hand; rows are rebuilt with it.
#[derive(Clone, Debug, Default)]
pub struct Unfolded {
    pub groups: HashSet<SharedString>,
}

/// Everything a turn's rows depend on besides the turn.
#[derive(Clone, Default)]
pub struct PrepareContext {
    pub unfolded: Unfolded,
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
}

/// All rows of a turn, reusing rows of blocks that did not change since `cache` was filled.
pub fn turn_rows(turn: &Turn, cx: &PrepareContext, cache: &mut BlockCache) -> Vec<Arc<Row>> {
    let mut b = Builder { cx, turn_id: turn.id.as_str().into(), rows: Vec::new() };
    let attachments = turn.attachments.iter().map(|a| SharedString::from(a.name.clone())).collect();
    let prompt = plain(turn.prompt.clone().into(), Ink::Text);
    b.push(&[0], RowBody::Prompt { text: prompt, attachments, state: turn_state(&turn.status) }, gap::BLOCK);
    let mut next_cache = BlockCache::default();
    for (ri, response) in turn.responses.iter().enumerate() {
        response_rows(&mut b, ri, response, cache, &mut next_cache);
    }
    if let Some(last) = b.rows.pop() {
        let mut last = Arc::unwrap_or_clone(last);
        last.gap_after = gap::TURN;
        b.rows.push(Arc::new(last));
    }
    *cache = next_cache;
    b.rows
}

fn response_rows(b: &mut Builder, ri: usize, response: &Response, cache: &BlockCache, next: &mut BlockCache) {
    let state = turn_state(&response.status);
    b.push(
        &[1, ri],
        RowBody::ResponseHead {
            label: response.label.clone().into(),
            model: response.model.clone().unwrap_or_default().into(),
            provider: response.provider.clone().into(),
            state,
        },
        gap::HEAD,
    );
    let mut tools: Vec<&ToolPart> = Vec::new();
    for (pi, part) in response.parts.iter().enumerate() {
        if let Part::Tool(tool) = part {
            tools.push(tool);
            continue;
        }
        flush_tools(b, ri, pi, &mut tools, state == TurnState::Running);
        match part {
            Part::Text { blocks, .. } => {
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
            Part::Thinking { id, text } => {
                let group: SharedString = id.clone().into();
                let open = b.cx.unfolded.groups.contains(&group);
                let text = plain(text.clone().into(), Ink::Muted);
                b.push(&[3, ri, pi], RowBody::Thinking { part_id: group, text, open }, gap::BLOCK);
            }
            Part::Other { summary, .. } => b.push(&[4, ri, pi], RowBody::Note(summary.clone().into()), gap::BLOCK),
            Part::Tool(_) => unreachable!("tool parts are collected above"),
        }
    }
    flush_tools(b, ri, response.parts.len(), &mut tools, state == TurnState::Running);
    if let Some(error) = &response.error {
        b.push(&[5, ri], RowBody::Error(plain(error.clone().into(), Ink::Err)), gap::BLOCK);
    }
    if state == TurnState::Running {
        b.push(&[6, ri], RowBody::Working, gap::BLOCK);
    }
}

/// Consecutive tool steps become one row: folded unless short, still running, or opened by the reader.
fn flush_tools(b: &mut Builder, ri: usize, pi: usize, tools: &mut Vec<&ToolPart>, running: bool) {
    if tools.is_empty() {
        return;
    }
    let steps: Arc<[ToolStep]> = tools
        .drain(..)
        .map(|t| ToolStep {
            part_id: t.id.clone().into(),
            name: t.name.clone().into(),
            input: first_line(&t.input).into(),
            output: t.output.clone().into(),
            state: turn_state(&t.status),
            truncated: t.truncated,
        })
        .collect();
    let group: SharedString = steps[0].part_id.clone();
    let open = running || steps.len() <= FOLD_TOOLS_ABOVE || b.cx.unfolded.groups.contains(&group);
    b.push(&[7, ri, pi], RowBody::Tools { group, steps, open }, gap::BLOCK);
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
                response_id: response.id.clone().into(),
                question: q.question.clone().into(),
                options: q.options.iter().map(|o| SharedString::from(o.clone())).collect(),
                live: response.status == Status::Running,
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
    pub const TOOL_STEP: f32 = 64.0;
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
        RowBody::Table { rows, header, .. } => (rows.len() + usize::from(header.is_some())) as f32 * TABLE_ROW,
        RowBody::Image { .. } => super::render::IMAGE_HEIGHT,
        RowBody::Tools { steps, open: true, .. } => SMALL_ROW + steps.len() as f32 * TOOL_STEP,
        RowBody::Thinking { text, open: true, .. } => SMALL_ROW + text_lines(text.text.len(), CHARS_PER_LINE) * 20.0,
        RowBody::Question { options, .. } => 90.0 + (options.len() as f32 / 3.0).ceil() * 36.0,
        RowBody::Error(text) => text_lines(text.text.len(), CHARS_PER_LINE) * 20.0 + 20.0,
        RowBody::ResponseHead { .. }
        | RowBody::Tools { .. }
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
    let runs = if text.is_empty() { Vec::new() } else { vec![run(text.len(), RunStyle::plain(Face::Ui, Weight::Normal, ink))] };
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
