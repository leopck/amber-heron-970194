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
    Window, WindowBounds, WindowOptions, canvas, div, px, size,
};

use crate::{
    chat::{model::ConversationModel, view::ChatView},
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

#[derive(Clone, Debug)]
pub struct Options {
    pub turns: usize,
    pub frames_per_phase: usize,
    /// A picture of the window at the end of every phase.
    pub pictures: Pictures,
}

impl Default for Options {
    fn default() -> Self {
        Self { turns: 10_000, frames_per_phase: 600, pictures: Pictures::default() }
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

#[derive(Default)]
struct Samples {
    wall: Vec<Duration>,
    cpu: Vec<Duration>,
}

/// Frame times collected by [`BenchRoot`]: wall time from the start of rendering to the end of painting, and the
/// drawing thread's CPU time from one frame to the next (which includes presenting).
#[derive(Default)]
struct FrameLog {
    phase: Option<Phase>,
    render_started: Option<Instant>,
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

    fn frame_started(&mut self) {
        let now = thread_cpu_time();
        if let (Some(last), Some(samples)) = (self.last_cpu, self.current()) {
            samples.cpu.push(now.saturating_sub(last));
        }
        self.last_cpu = Some(now);
    }

    fn painted(&mut self) {
        if let Some(started) = self.render_started.take() {
            let elapsed = started.elapsed();
            if let Some(samples) = self.current() {
                samples.wall.push(elapsed);
            }
        }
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
            let (width, height, rgba) = generate::picture(n, max_px);
            Ok(Decoded { width, height, rgba })
        })
    }
}

enum Step {
    Loading,
    Settling(usize),
    Running { phase: usize, frame: usize },
    Done,
}

struct Report {
    turns: usize,
    rows: usize,
    generate: Duration,
    shown_after: Duration,
    memory_turns: MemoryAt,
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
    started: Instant,
    generate: Duration,
    shown_after: Duration,
    memory_turns: MemoryAt,
    memory_loaded: MemoryAt,
}

struct StreamState {
    turn: Turn,
    doc: Document,
    source: String,
    at: usize,
}

impl BenchRoot {
    fn tick(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.log.borrow_mut().frame_started();
        match self.step {
            Step::Loading => {
                if let Err(e) = check_text_shaping(window, cx) {
                    eprintln!("agenthub --bench-scroll: {e}");
                    std::process::exit(3);
                }
                if self.chat.read(cx).row_count() > 0 {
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
                let rows = self.chat.read(cx).row_count();
                list.scroll_to(ListOffset { item_ix: self.rng.below(rows.max(1)), offset_in_item: px(0.) });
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
            turns: self.options.turns,
            rows: self.chat.read(cx).row_count(),
            generate: self.generate,
            shown_after: self.shown_after,
            memory_turns: self.memory_turns,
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
        self.log.borrow_mut().render_started = Some(Instant::now());
        let log = self.log.clone();
        div()
            .size_full()
            .child(self.chat.clone())
            .child(canvas(|_, _, _| (), move |_, _, _, _| log.borrow_mut().painted()).absolute().size_0())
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

/// The generated conversation, oldest first.
pub fn conversation(turns: usize) -> Vec<Arc<Turn>> {
    let mut rng = Rng::new(0x5eed);
    (0..turns)
        .map(|i| {
            let prompt = generate::prompt(i, &mut rng);
            let answer = generate::answer(i, &mut rng);
            Arc::new(bench_turn(i, &prompt, &answer, Status::Done, i % 6 == 0))
        })
        .collect()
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
    println!("conversation: {} turns, {} rows", r.turns, r.rows);
    println!("generated and parsed off the drawing thread in {:.0} ms; first frame with rows after {:.0} ms", ms(r.generate), ms(r.shown_after));
    println!("memory (whole process / heap in use, i.e. the app's own data):");
    println!("  turns generated     {}", r.memory_turns);
    println!("  rows drawn          {}", r.memory_loaded);
    println!("  end                 {}", r.memory_end);
    println!("  pictures            {:.1} MiB in {} decoded", mib(r.image_bytes as u64), r.images);
    println!("budget: {:.0} ms per frame on the drawing thread", ms(BUDGET));
    for (phase, samples) in phases {
        println!("{}:", phase.name());
        for (label, values) in [("  render to paint (wall)", &samples.wall), ("  drawing thread CPU   ", &samples.cpu)] {
            match Percentiles::of(values) {
                Some(p) => {
                    let flag = if p.over_budget(BUDGET) { "  OVER BUDGET" } else { "" };
                    println!("{label} {p}{flag}");
                }
                None => println!("{label} no frames"),
            }
        }
    }
}

fn ms(d: Duration) -> f64 {
    d.as_secs_f64() * 1000.0
}

pub fn run(options: Options, cx: &mut App) {
    let turns = options.turns;
    let mode = Mode::from_appearance(cx.window_appearance());
    cx.set_global(Theme::new(mode));
    crate::chat::view::bind_keys(cx);
    let started = Instant::now();
    let bounds = Bounds::centered(None, size(px(1280.), px(860.)), cx);
    let open = cx.open_window(
        WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: true, ..Default::default() },
        move |window, cx| {
            let images = cx.new(|_| ImageStore::new(Arc::new(BenchImages), PICTURE_BUDGET_BYTES));
            let chat = cx.new(|cx| ChatView::new(images, cx));
            let model = cx.new(|_| ConversationModel::new(chat.clone()));
            cx.new(|cx| {
                cx.on_next_frame(window, |this: &mut BenchRoot, window, cx| this.tick(window, cx));
                BenchRoot {
                    chat,
                    model,
                    log: Rc::default(),
                    options,
                    step: Step::Loading,
                    rng: Rng::new(42),
                    stream: None,
                    started,
                    generate: Duration::ZERO,
                    shown_after: Duration::ZERO,
                    memory_turns: MemoryAt::default(),
                    memory_loaded: MemoryAt::default(),
                }
            })
        },
    );
    let generated = cx.background_spawn(async move {
        let t = Instant::now();
        let conversation = conversation(turns);
        (conversation, t.elapsed())
    });
    cx.spawn(async move |cx| {
        let window = match open.await {
            Ok(w) => w,
            Err(e) => {
                eprintln!("agenthub --bench-scroll: cannot open a window: {e:#}");
                std::process::exit(2);
            }
        };
        let (conversation, took) = generated.await;
        window
            .update(cx, |root, _, cx| {
                root.generate = took;
                root.memory_turns = MemoryAt::now();
                root.model.update(cx, |model, cx| model.open(conversation, false, cx));
            })
            .ok();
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
    fn the_generated_conversation_has_the_requested_turns() {
        let turns = conversation(12);
        assert_eq!(turns.len(), 12);
        assert!(matches!(turns[0].responses[0].parts[0], Part::Tool(_)), "every 6th turn has tool steps");
    }
}
