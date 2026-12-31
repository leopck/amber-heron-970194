//! `--bench-scroll`: opens a generated 10,000-turn conversation and drives it frame by frame (a fast fling, jumps to
//! random places, then a streaming answer), and reports how long the drawing thread worked per frame and how much
//! memory the app uses. Needs no server and no login; exits when done.

pub mod generate;

use std::{
    cell::RefCell,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use agenthub_core::{
    api::{Part, Response, Status, ToolPart, Turn},
    markdown::Document,
};
use gpui::{
    App, AppContext, Bounds, Context, Entity, IntoElement, ListOffset, ParentElement, Render, SharedString, Styled,
    Window, WindowBounds, WindowOptions, div, px, size,
};

use crate::{
    chat::{
        admission::ShapingBudget,
        model::ConversationModel,
        row::TurnState,
        source::{SourceError, SourceFuture, TurnIndex, TurnSource, TurnSummary},
        view::ChatView,
    },
    images::{Decoded, ImageLoader, ImageStore, LoadError, LoadFuture, PICTURE_BUDGET_BYTES},
    pictures::Pictures,
    metrics::{Percentiles, heap_bytes, process_memory_bytes, thread_cpu_time},
    theme::{Mode, Theme},
};
use generate::Rng;

/// The frame budget on the drawing thread for a 60 Hz display with room for the compositor.
pub const BUDGET: Duration = Duration::from_millis(8);
const FLING_PX_PER_FRAME: f32 = 40.0;
const STREAM_CHARS_PER_FRAME: usize = 24;
const SETTLE_FRAMES: usize = 30;
/// Frames the empty window draws before its memory is read: the first frames set up the GPU and fonts.
const EMPTY_FRAMES: usize = 10;
/// A jump waits at most this many frames for its rows before the next jump.
const JUMP_WAIT_FRAMES: usize = 90;

#[derive(Clone, Debug)]
pub struct Options {
    pub turns: usize,
    pub frames_per_phase: usize,
    /// A picture of the window at the end of every phase.
    pub pictures: Pictures,
    /// `--unbounded-shaping`: every loaded row is let into the list at once, as before shaping was spread over
    /// frames, to compare with.
    pub unbounded_shaping: bool,
}

impl Default for Options {
    fn default() -> Self {
        Self { turns: 10_000, frames_per_phase: 600, pictures: Pictures::default(), unbounded_shaping: false }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Phase {
    Fling,
    Jump,
    Stream,
}

impl Phase {
    fn name(self) -> &'static str {
        match self {
            Phase::Fling => "fling up (40 px/frame)",
            Phase::Jump => "jump to random rows",
            Phase::Stream => "stream at the end",
        }
    }

    fn picture_name(self) -> &'static str {
        match self {
            Phase::Fling => "bench-fling",
            Phase::Jump => "bench-jump",
            Phase::Stream => "bench-stream",
        }
    }
}

const PHASES: [Phase; 3] = [Phase::Fling, Phase::Jump, Phase::Stream];

/// One drawn frame of a phase.
#[derive(Clone, Copy, Debug)]
struct FrameSample {
    /// The drawing thread's CPU time from this frame's start to the next one's, presenting included.
    cpu: Duration,
    /// Wall time of the conversation's own render, layout and paint.
    conversation: Option<Duration>,
    /// Bytes of newly loaded text the frame shaped.
    shaped: usize,
}

#[derive(Default)]
struct Samples {
    frames: Vec<FrameSample>,
    /// Jump frames that shaped no newly loaded rows (only placeholders moved); not counted.
    uncounted: usize,
}

/// Frame times collected by [`BenchRoot`].
#[derive(Default)]
struct FrameLog {
    phase: Option<Phase>,
    last_cpu: Option<Duration>,
    samples: Vec<(Phase, Samples)>,
}

impl FrameLog {
    fn current(&mut self) -> Option<&mut Samples> {
        let phase = self.phase?;
        if self.samples.last().is_none_or(|(p, _)| *p != phase) {
            self.samples.push((phase, Samples::default()));
        }
        self.samples.last_mut().map(|(_, s)| s)
    }

    /// A frame starts; the previous one, which `shaped` bytes and took `conversation` to draw, is recorded. A jump
    /// frame counts only when it shaped newly loaded rows, so frames that merely moved placeholders do not make a
    /// jump look cheap.
    fn frame_started(&mut self, shaped: usize, conversation: Option<Duration>) {
        let now = thread_cpu_time();
        let phase = self.phase;
        if let (Some(last), Some(samples)) = (self.last_cpu, self.current()) {
            if phase == Some(Phase::Jump) && shaped == 0 {
                samples.uncounted += 1;
            } else {
                samples.frames.push(FrameSample { cpu: now.saturating_sub(last), conversation, shaped });
            }
        }
        self.last_cpu = Some(now);
    }
}

struct BenchImages;

impl ImageLoader for BenchImages {
    fn load(&self, url: SharedString, max_px: u32) -> LoadFuture {
        Box::pin(async move {
            let n = url
                .rsplit('/')
                .next()
                .and_then(|n| n.parse::<u64>().ok())
                .ok_or_else(|| LoadError(format!("not a bench picture: {url}")))?;
            let (width, height, mut bgra) = generate::picture(n, max_px);
            for px in bgra.as_chunks_mut::<4>().0 {
                px.swap(0, 2);
            }
            Ok(Decoded { width, height, bgra })
        })
    }
}

enum Step {
    /// The window without a conversation, for the memory of an empty window.
    Empty(usize),
    Loading,
    Settling(usize),
    Running { phase: usize, frame: usize },
    Done,
}

struct Report {
    turns: usize,
    items: usize,
    loaded_turns: usize,
    shown_after: Duration,
    memory_empty: MemoryAt,
    memory_loaded: MemoryAt,
    memory_end: MemoryAt,
    image_bytes: usize,
    images: usize,
}

struct BenchRoot {
    chat: Entity<ChatView>,
    model: Entity<ConversationModel>,
    log: Rc<RefCell<FrameLog>>,
    options: Options,
    step: Step,
    rng: Rng,
    stream: Option<StreamState>,
    /// When the conversation was opened.
    started: Instant,
    shown_after: Duration,
    memory_empty: MemoryAt,
    memory_loaded: MemoryAt,
    /// Frames since the last jump.
    since_jump: usize,
}

struct StreamState {
    turn: Turn,
    doc: Document,
    source: String,
    at: usize,
}

impl BenchRoot {
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let (shaped, conversation) = self.chat.read(cx).last_frame();
        self.log.borrow_mut().frame_started(shaped, conversation);
        match self.step {
            Step::Empty(0) => {
                if let Err(e) = check_text_shaping(window, cx) {
                    eprintln!("agenthub --bench-scroll: {e}");
                    std::process::exit(3);
                }
                self.step = Step::Empty(1);
            }
            Step::Empty(n) if n < EMPTY_FRAMES => self.step = Step::Empty(n + 1),
            Step::Empty(_) => {
                self.memory_empty = MemoryAt::now();
                self.started = Instant::now();
                let source: Arc<dyn TurnSource> = Arc::new(GeneratedTurns { count: self.options.turns });
                self.model.update(cx, |model, cx| model.open(source, cx));
                self.step = Step::Loading;
            }
            Step::Loading => {
                if self.model.read(cx).loaded_count() > 0 {
                    self.shown_after = self.started.elapsed();
                    self.step = Step::Settling(0);
                }
            }
            Step::Settling(n) if n < SETTLE_FRAMES => self.step = Step::Settling(n + 1),
            Step::Settling(_) => {
                self.memory_loaded = MemoryAt::now();
                self.start_phase(0, cx);
            }
            Step::Running { phase, frame } if frame >= self.options.frames_per_phase => {
                if let Err(e) = self.options.pictures.save(window, PHASES[phase].picture_name()) {
                    eprintln!("agenthub --bench-scroll: {e}");
                    std::process::exit(2);
                }
                if phase + 1 < PHASES.len() {
                    self.start_phase(phase + 1, cx);
                } else {
                    self.step = Step::Done;
                    self.log.borrow_mut().phase = None;
                    self.finish(cx);
                    return;
                }
            }
            Step::Running { phase, frame } => {
                self.drive(PHASES[phase], cx);
                self.step = Step::Running { phase, frame: frame + 1 };
            }
            Step::Done => return,
        }
        self.chat.update(cx, |_, cx| cx.notify());
        cx.on_next_frame(window, |this, window, cx| this.tick(window, cx));
    }

    fn start_phase(&mut self, index: usize, cx: &mut Context<Self>) {
        let phase = PHASES[index];
        let list = self.chat.read(cx).list_state().clone();
        match phase {
            Phase::Fling => list.scroll_to_end(),
            Phase::Jump => {}
            Phase::Stream => {
                list.set_follow_mode(gpui::FollowMode::Tail);
                self.stream = Some(StreamState::new(self.options.turns, &mut self.rng));
            }
        }
        self.log.borrow_mut().phase = Some(phase);
        self.step = Step::Running { phase: index, frame: 0 };
    }

    fn drive(&mut self, phase: Phase, cx: &mut Context<Self>) {
        let list = self.chat.read(cx).list_state().clone();
        match phase {
            Phase::Fling => list.scroll_by(px(-FLING_PX_PER_FRAME)),
            Phase::Jump => {
                self.since_jump += 1;
                let settled = self.chat.read(cx).is_settled();
                if self.since_jump > 1 && (settled || self.since_jump >= JUMP_WAIT_FRAMES) {
                    let items = self.chat.read(cx).item_count();
                    list.scroll_to(ListOffset { item_ix: self.rng.below(items.max(1)), offset_in_item: px(0.) });
                    self.since_jump = 0;
                }
            }
            Phase::Stream => {
                let Some(stream) = self.stream.as_mut() else { return };
                let turn = stream.advance();
                self.model.update(cx, |model, cx| model.turn_changed(turn, cx));
            }
        }
    }

    fn finish(&mut self, cx: &mut Context<Self>) {
        let images = self.chat.read(cx).images().read(cx);
        let report = Report {
            turns: self.chat.read(cx).turn_count(),
            items: self.chat.read(cx).item_count(),
            loaded_turns: self.model.read(cx).loaded_count(),
            shown_after: self.shown_after,
            memory_empty: self.memory_empty,
            memory_loaded: self.memory_loaded,
            memory_end: MemoryAt::now(),
            image_bytes: images.used_bytes(),
            images: images.ready_count(),
        };
        print_report(&report, &self.log.borrow().samples);
        std::process::exit(0);
    }
}

impl StreamState {
    fn new(index: usize, rng: &mut Rng) -> Self {
        let mut source = String::new();
        for i in 0..8 {
            source.push_str(&generate::answer(index + i, rng));
        }
        let mut turn = bench_turn(index, &generate::prompt(index, rng), "", Status::Running, false);
        turn.id = "bench-stream".into();
        Self { turn, doc: Document::new(), source, at: 0 }
    }

    /// The streaming turn with a few more characters of its answer.
    fn advance(&mut self) -> Arc<Turn> {
        let mut end = (self.at + STREAM_CHARS_PER_FRAME).min(self.source.len());
        while !self.source.is_char_boundary(end) {
            end += 1;
        }
        self.doc.push(&self.source[self.at..end]);
        self.at = end;
        let response = &mut self.turn.responses[0];
        response.parts = vec![Part::Text { id: "p0".into(), text: Arc::from(self.doc.text()), blocks: self.doc.blocks().into() }];
        Arc::new(self.turn.clone())
    }
}

impl Render for BenchRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.chat.clone())
    }
}

/// Samples the conversation's text styles: plain, bold, code, Chinese and emoji.
const SHAPING_SAMPLES: [&str; 4] = ["Scroll the answer", "let x = compute();", "滚动长对话", "🚀✅"];

#[derive(Debug, thiserror::Error)]
#[error("the text system shaped {0:?} without any glyphs; numbers would not include text layout (is gpui built with font-kit?)")]
struct NoGlyphs(&'static str);

/// Fails when text is laid out without glyphs, as happens when gpui falls back to its no-op text system.
fn check_text_shaping(window: &Window, cx: &App) -> Result<(), NoGlyphs> {
    let theme = crate::theme::theme(cx);
    for (sample, family) in SHAPING_SAMPLES.iter().zip([&theme.font, &theme.mono, &theme.font, &theme.font]) {
        let run = gpui::TextRun {
            len: sample.len(),
            font: gpui::Font { family: family.clone(), weight: gpui::FontWeight::BOLD, ..gpui::Font::default() },
            color: theme.text,
            background_color: None,
            underline: None,
            strikethrough: None,
        };
        let line = window.text_system().layout_line(*sample, px(14.), &[run], None);
        if line.runs.iter().all(|r| r.glyphs.is_empty()) {
            return Err(NoGlyphs(sample));
        }
    }
    Ok(())
}

fn tool(i: usize) -> Part {
    Part::Tool(ToolPart {
        id: format!("tool-{i}"),
        name: "Bash".into(),
        input: format!("cargo test --package agenthub-{i}"),
        output: "running 12 tests\ntest result: ok. 12 passed".into(),
        status: Status::Done,
        truncated: false,
        output_length: 41,
    })
}

fn bench_turn(index: usize, prompt: &str, answer: &str, status: Status, with_tools: bool) -> Turn {
    let doc = Document::parse(answer);
    let mut parts = Vec::new();
    if with_tools {
        parts.extend((0..3).map(|k| tool(index * 10 + k)));
    }
    parts.push(Part::Text { id: format!("p{index}"), text: Arc::from(answer), blocks: doc.blocks().into() });
    Turn {
        id: format!("turn-{index}"),
        conversation_id: "bench".into(),
        prompt: Arc::from(prompt),
        status: status.clone(),
        created_at: 0,
        revision: Default::default(),
        attachments: Vec::new(),
        files: Vec::new(),
        responses: vec![Response {
            id: format!("response-{index}"),
            kind: "answer".into(),
            account_id: "claude:bench".into(),
            provider: "claude".into(),
            label: "Claude".into(),
            model: Some("claude-sonnet".into()),
            status,
            parts,
            error: None,
            started_at: None,
            finished_at: None,
        }],
    }
}

/// The generated conversation as a store would give it: the index at once, turns on demand. Every turn is generated
/// from its own seed, so loading a turn again gives the same turn.
struct GeneratedTurns {
    count: usize,
}

const TURN_ID_PREFIX: &str = "turn-";

fn turn_text(index: usize) -> (String, String) {
    let mut rng = Rng::new(0x5eed ^ (index as u64).wrapping_mul(0x9e37_79b9_7f4a_7c15));
    let prompt = generate::prompt(index, &mut rng);
    let answer = generate::answer(index, &mut rng);
    (prompt, answer)
}

fn generated_turn(index: usize) -> Arc<Turn> {
    let (prompt, answer) = turn_text(index);
    Arc::new(bench_turn(index, &prompt, &answer, Status::Done, index.is_multiple_of(6)))
}

impl TurnSource for GeneratedTurns {
    fn index(&self) -> SourceFuture<TurnIndex> {
        let count = self.count;
        Box::pin(async move {
            let turns = (0..count)
                .map(|i| {
                    let (prompt, answer) = turn_text(i);
                    TurnSummary {
                        id: format!("{TURN_ID_PREFIX}{i}").into(),
                        weight: (prompt.len() + answer.len()) as u32,
                        state: TurnState::Done,
                    }
                })
                .collect();
            Ok(TurnIndex { turns, revision: Default::default() })
        })
    }

    fn load(&self, ids: Vec<SharedString>) -> SourceFuture<Vec<Arc<Turn>>> {
        Box::pin(async move {
            ids.iter()
                .map(|id| {
                    id.strip_prefix(TURN_ID_PREFIX)
                        .and_then(|n| n.parse::<usize>().ok())
                        .map(generated_turn)
                        .ok_or_else(|| SourceError(format!("not a generated turn: {id}")))
                })
                .collect()
        })
    }

    fn full_output(&self, turn: SharedString, part: SharedString) -> SourceFuture<Arc<str>> {
        Box::pin(async move { Err(SourceError(format!("generated tool outputs are whole; {turn}/{part} has no more"))) })
    }
}

fn mib(bytes: u64) -> f64 {
    bytes as f64 / (1024.0 * 1024.0)
}

/// The process's memory at one moment.
#[derive(Clone, Copy, Debug, Default)]
struct MemoryAt {
    footprint: u64,
    heap: Option<u64>,
}

impl MemoryAt {
    fn now() -> Self {
        Self { footprint: process_memory_bytes(), heap: heap_bytes() }
    }
}

impl std::fmt::Display for MemoryAt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "{:>5.0} MiB", mib(self.footprint))?;
        match self.heap {
            Some(heap) => write!(f, " / {:>5.0} MiB", mib(heap)),
            None => write!(f, " / heap not measured"),
        }
    }
}

/// Prints the numbers, marking phases whose p99 is over the budget.
fn print_report(r: &Report, phases: &[(Phase, Samples)]) {
    println!("agenthub --bench-scroll");
    println!("conversation: {} turns; at the end {} list items, {} turns loaded", r.turns, r.items, r.loaded_turns);
    println!("first rows on screen {:.0} ms after start (index and turns read off the drawing thread)", ms(r.shown_after));
    println!("memory (whole process / heap in use, i.e. the app's own data):");
    println!("  empty window        {}", r.memory_empty);
    println!("  conversation open   {}", r.memory_loaded);
    println!("  end                 {}", r.memory_end);
    println!("  pictures            {:.1} MiB in {} decoded", mib(r.image_bytes as u64), r.images);
    println!("budget: {:.0} ms per frame on the drawing thread", ms(BUDGET));
    for (phase, samples) in phases {
        print_phase(*phase, samples);
    }
}

fn print_phase(phase: Phase, samples: &Samples) {
    match phase {
        Phase::Jump => println!("{} (frames that shaped newly loaded rows; {} placeholder-only frames not counted):", phase.name(), samples.uncounted),
        _ => println!("{}:", phase.name()),
    }
    let cpu: Vec<Duration> = samples.frames.iter().map(|f| f.cpu).collect();
    let conversation: Vec<Duration> = samples.frames.iter().filter_map(|f| f.conversation).collect();
    for (label, values) in [("  drawing thread CPU      ", &cpu), ("  conversation draw (wall)", &conversation)] {
        match Percentiles::of(values) {
            Some(p) => {
                let flag = if p.over_budget(BUDGET) { "  OVER BUDGET" } else { "" };
                println!("{label} {p}{flag}");
            }
            None => println!("{label} no frames"),
        }
    }
    if let Some(slowest) = samples.frames.iter().max_by_key(|f| f.cpu) {
        let shaped_frames = samples.frames.iter().filter(|f| f.shaped > 0).count();
        let shaped_max = samples.frames.iter().map(|f| f.shaped).max().unwrap_or(0);
        println!(
            "  slowest frame {:.2} ms CPU after shaping {} bytes; {} frames shaped new text, at most {} bytes in one",
            ms(slowest.cpu),
            slowest.shaped,
            shaped_frames,
            shaped_max
        );
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

pub fn run(options: Options, cx: &mut App) {
    let mode = Mode::from_appearance(cx.window_appearance());
    cx.set_global(Theme::new(mode));
    crate::chat::view::bind_keys(cx);
    let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
    let unbounded = options.unbounded_shaping;
    let open = cx.open_window(
        WindowOptions {
            window_bounds: Some(WindowBounds::Windowed(bounds)),
            titlebar: Some(gpui::TitlebarOptions { title: Some("AgentHub scroll benchmark".into()), ..Default::default() }),
            focus: true,
            ..Default::default()
        },
        move |window, cx| {
            let images = cx.new(|_| ImageStore::new(Arc::new(BenchImages), PICTURE_BUDGET_BYTES));
            let chat = cx.new(|cx| {
                let mut chat = ChatView::new(images, cx);
                if unbounded {
                    chat.set_shaping_budget(ShapingBudget::unbounded());
                }
                chat
            });
            let model = cx.new(|cx| ConversationModel::new(chat.clone(), cx));
            cx.new(|cx| {
                cx.on_next_frame(window, |this: &mut BenchRoot, window, cx| this.tick(window, cx));
                BenchRoot {
                    chat,
                    model,
                    log: Rc::default(),
                    options,
                    step: Step::Empty(0),
                    rng: Rng::new(42),
                    stream: None,
                    started: Instant::now(),
                    shown_after: Duration::ZERO,
                    memory_empty: MemoryAt::default(),
                    memory_loaded: MemoryAt::default(),
                    since_jump: 0,
                }
            })
        },
    );
    cx.spawn(async move |_| {
        if let Err(e) = open.await {
            eprintln!("agenthub --bench-scroll: cannot open a window: {e:#}");
            std::process::exit(2);
        }
    })
    .detach();
    cx.activate(true);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn streaming_reveals_the_whole_answer() {
        let mut stream = StreamState::new(3, &mut Rng::new(1));
        let mut last = None;
        while stream.at < stream.source.len() {
            last = Some(stream.advance());
        }
        let turn = last.expect("advanced");
        let Part::Text { text, .. } = &turn.responses[0].parts[0] else { panic!("text part") };
        assert_eq!(text.as_ref(), stream.source);
    }

    #[test]
    fn a_generated_turn_loads_the_same_every_time() {
        let source = GeneratedTurns { count: 12 };
        let index = futures_lite_block_on(source.index()).expect("index").turns;
        assert_eq!(index.len(), 12);
        let ids = vec![index[6].id.clone(), index[6].id.clone()];
        let turns = futures_lite_block_on(source.load(ids)).expect("turns");
        assert_eq!(turns[0].prompt, turns[1].prompt);
        assert!(matches!(turns[0].responses[0].parts[0], Part::Tool(_)), "every 6th turn has tool steps");
        let Part::Text { text, .. } = &turns[0].responses[0].parts[3] else { panic!("text part") };
        assert_eq!((turns[0].prompt.len() + text.len()) as u32, index[6].weight);
    }

    fn futures_lite_block_on<T>(future: SourceFuture<T>) -> Result<T, SourceError> {
        gpui::block_on(future)
    }
}
