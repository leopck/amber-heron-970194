//! `--bench-remote-screen`: a made-up 1920×1080 remote screen changes 60 times a second (a small moving part, and
//! every 30th frame a large one), paced by the view's acknowledgements as a device is. The view lives in a window
//! that is never shown and is drawn offscreen as soon as it has something new, so nothing appears on the screen and
//! the app never comes to the front. Reports, for the oldest picture each drawing showed, the time it spent in each
//! stage from its arrival (before decoding) to the end of that drawing, and the drawing thread's time per drawing.
//! Painting copies new tiles into the GPU's texture atlas; a hidden window is never presented, so the GPU's own work
//! and the wait for the display's next refresh are not in the figures. Needs no server; exits when done.
use std::cell::RefCell;
use std::collections::HashMap;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agenthub_core::{Platform, ScreenSize};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    WindowBounds, WindowOptions, div, px, size,
};

use super::screen::RemoteScreenView;
use super::screen::stages::{PictureStages, StageLog};
use super::screen::synthetic::{DesktopPainter, SyntheticScreen};
use crate::metrics::{Percentiles, thread_cpu_time};
use crate::theme::{Mode, Theme};

const SCREEN: ScreenSize = ScreenSize { width: 1920, height: 1080 };
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// Pictures the device sends before the viewer has shown them, as core paces it.
const IN_FLIGHT: u64 = 2;
/// Drawings left out of the figures at the start, while the first uploads settle.
const WARM_UP: usize = 20;

pub fn run(frames: usize, cx: &mut App) {
    // No Dock icon and no menu bar: the benchmark never shows itself.
    #[cfg(target_os = "macos")]
    cx.set_activation_policy(gpui::ActivationPolicy::Accessory);
    cx.set_global(Theme::new(Mode::from_appearance(cx.window_appearance())));
    let source = Arc::new(SyntheticScreen::new(SCREEN, false).expect("a 1920x1080 screen is within the limits"));
    let stages: StageLog = Rc::default();
    let drawings: DrawingLog = Rc::default();
    let bounds = Bounds::centered(None, size(px(1280.), px(764.)), cx);
    let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, show: false, ..Default::default() };
    let (view_source, view_stages, view_drawings) = (source.clone(), stages.clone(), drawings.clone());
    let opened = cx.open_window(options, move |window, cx| {
        let screen = cx.new(|cx| {
            let mut view = RemoteScreenView::new("Bench".into(), Platform::Mac, window, cx);
            view.log_stages(view_stages.clone());
            view.opened(view_source, cx);
            view
        });
        let handle = window.window_handle();
        cx.new(|cx| BenchRoot::new(screen, handle, view_stages, view_drawings, cx))
    });
    let due = frames + WARM_UP;
    let (sends, sent) = async_channel::unbounded::<Sent>();
    std::thread::spawn({
        let source = source.clone();
        move || send_frames(&source, due, &sends)
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let window = match opened.await {
            Ok(window) => window,
            Err(e) => {
                eprintln!("agenthub --bench-remote-screen: cannot open a window: {e:#}");
                std::process::exit(2);
            }
        };
        let mut decoded = HashMap::new();
        while let Ok(picture) = sent.recv().await {
            decoded.insert(picture.arrived, picture);
            window.update(cx, |root, _, cx| root.screen.update(cx, |view, cx| view.picture_arrived(picture.arrived, cx))).ok();
        }
        cx.background_executor().timer(Duration::from_millis(300)).await;
        report(&Run { due, sent: &decoded, drawings: &drawings.borrow() });
        std::process::exit(0);
    })
    .detach();
}

/// A picture the made-up device sent.
#[derive(Clone, Copy, Debug)]
struct Sent {
    /// When the device's frame was due.
    due: Instant,
    /// When it reached the viewer, before decoding.
    arrived: Instant,
    decoded: Instant,
}

/// The device's side: every frame is encoded before the clock starts, so only the viewer's work is measured. Sends
/// one each 60th of a second unless two are not shown yet (then the newest frame wins), and hands it over at the
/// moment it "arrives".
fn send_frames(source: &SyntheticScreen, frames: usize, sends: &async_channel::Sender<Sent>) {
    let mut painter = DesktopPainter::new(SCREEN);
    let encoded: Vec<_> =
        (0..frames as u64).filter_map(|n| painter.frame(n).unwrap_or_else(|e| panic!("the made-up screen could not be encoded: {e}"))).collect();
    let started = Instant::now();
    for (n, rects) in encoded.iter().enumerate() {
        let due = started + FRAME_INTERVAL * n as u32;
        wait_until(due);
        if source.in_flight() >= IN_FLIGHT {
            continue;
        }
        let arrived = Instant::now();
        source.receive(rects).expect("a made-up picture decodes");
        if sends.send_blocking(Sent { due, arrived, decoded: Instant::now() }).is_err() {
            return;
        }
    }
}

/// Waits for `due` without a timer. The system delays the timers of a throttled process (on efficiency cores by up
/// to 200 ms), which made the made-up device send in bursts that a real device, on another computer, does not.
/// Yielding lets the viewer's threads run meanwhile.
fn wait_until(due: Instant) {
    while Instant::now() < due {
        std::thread::yield_now();
    }
}

/// One drawing of the hidden window.
struct Drawing {
    started: Instant,
    ended: Instant,
    cpu: Duration,
    /// The oldest new picture it showed, if any.
    showed: Option<PictureStages>,
}

type DrawingLog = Rc<RefCell<Vec<Drawing>>>;

struct Run<'a> {
    due: usize,
    sent: &'a HashMap<Instant, Sent>,
    drawings: &'a [Drawing],
}

/// A stage of a picture's way: its name and how long the picture spent in it.
type Stage = (&'static str, fn(&Sent, &PictureStages, &Drawing) -> Duration);

const STAGES: [Stage; 10] = [
    ("sender late (due → arrived)", |sent, _, _| sent.arrived.saturating_duration_since(sent.due)),
    ("decoding (arrived → decoded)", |sent, _, _| sent.decoded.saturating_duration_since(sent.arrived)),
    ("to the drawing thread", |sent, stages, _| stages.tiles.received.delivered.saturating_duration_since(sent.decoded)),
    ("waiting for earlier tiles", |_, stages, _| stages.tiles.started.saturating_duration_since(stages.tiles.received.delivered)),
    ("cutting tiles (background)", |_, stages, _| stages.tiles.made.saturating_duration_since(stages.tiles.started)),
    ("back to the drawing thread", |_, stages, _| stages.applied.saturating_duration_since(stages.tiles.made)),
    ("layout until painting", |_, stages, _| stages.painting.saturating_duration_since(stages.applied)),
    ("painting tiles (GPU upload)", |_, stages, _| stages.painted.saturating_duration_since(stages.painting)),
    ("rest of the drawing", |_, stages, drawing| drawing.ended.saturating_duration_since(stages.painted)),
    ("arrived → end of drawing", |sent, _, drawing| drawing.ended.saturating_duration_since(sent.arrived)),
];

fn report(run: &Run<'_>) {
    let showing: Vec<(&Sent, &PictureStages, &Drawing)> = run
        .drawings
        .iter()
        .filter_map(|drawing| {
            let stages = drawing.showed.as_ref()?;
            Some((run.sent.get(&stages.tiles.received.arrived)?, stages, drawing))
        })
        .skip(WARM_UP)
        .collect();
    println!(
        "remote screen {}x{}: {} frames due, {} pictures sent, {} drawings, {} of them with new pictures",
        SCREEN.width,
        SCREEN.height,
        run.due,
        run.sent.len(),
        run.drawings.len(),
        run.drawings.iter().filter(|d| d.showed.is_some()).count()
    );
    if showing.is_empty() {
        println!("no picture was drawn after the first {WARM_UP}");
        return;
    }
    println!("the oldest new picture of each drawing, by stage:");
    for (name, spent) in STAGES {
        let samples: Vec<Duration> = showing.iter().map(|(sent, stages, drawing)| spent(sent, stages, drawing)).collect();
        print_line(name, &samples);
    }
    let drawings = run.drawings.get(WARM_UP..).unwrap_or_default();
    print_line("drawing, wall time", &drawings.iter().map(|d| d.ended.saturating_duration_since(d.started)).collect::<Vec<_>>());
    print_line("drawing, thread CPU", &drawings.iter().map(|d| d.cpu).collect::<Vec<_>>());
}

fn print_line(name: &str, samples: &[Duration]) {
    if let Some(p) = Percentiles::of(samples) {
        println!("  {name:<32} {p}");
    }
}

/// Draws the hidden window whenever the screen view has something new, and times each drawing.
struct BenchRoot {
    screen: Entity<RemoteScreenView>,
    _redraw: Subscription,
}

impl BenchRoot {
    fn new(screen: Entity<RemoteScreenView>, window: AnyWindowHandle, stages: StageLog, drawings: DrawingLog, cx: &mut Context<Self>) -> Self {
        let redraw = cx.observe(&screen, move |_, _, cx| {
            let (stages, drawings) = (stages.clone(), drawings.clone());
            cx.defer(move |cx| {
                window.update(cx, |_, window, cx| drawings.borrow_mut().push(timed_drawing(&stages, window, cx))).ok();
            });
        });
        Self { screen, _redraw: redraw }
    }
}

fn timed_drawing(stages: &StageLog, window: &mut Window, cx: &mut App) -> Drawing {
    let logged = stages.borrow().len();
    let (started, cpu) = (Instant::now(), thread_cpu_time());
    window.draw(cx).clear(cx);
    let (ended, cpu) = (Instant::now(), thread_cpu_time().saturating_sub(cpu));
    Drawing { started, ended, cpu, showed: stages.borrow().get(logged).copied() }
}

impl Render for BenchRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.screen.clone())
    }
}
