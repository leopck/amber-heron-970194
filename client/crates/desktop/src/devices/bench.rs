//! `--bench-remote-screen`: a made-up 1920×1080 remote screen changes 60 times a second (a small moving part, and
//! every 30th frame a large one), paced by the view's acknowledgements as a device is; the benchmark reports the time
//! from a picture's arrival (before decoding) to the end of the frame that painted it, and the drawing thread's CPU
//! time per frame. Needs no server; exits when done.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agenthub_core::{Platform, ScreenSize};
use gpui::{App, AppContext, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled, Window, WindowBounds, WindowKind, WindowOptions, div, px, size};

use super::screen::RemoteScreenView;
use super::screen::synthetic::{DesktopPainter, SyntheticScreen};
use super::screen::view::LatencyLog;
use crate::metrics::{Percentiles, thread_cpu_time};
use crate::theme::{Mode, Theme};

const SCREEN: ScreenSize = ScreenSize { width: 1920, height: 1080 };
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// Pictures the device sends before the viewer has shown them, as core paces it.
const IN_FLIGHT: u64 = 2;
/// Frames left out at the start, while the window and the first upload settle.
const WARM_UP: usize = 20;

pub fn run(frames: usize, cx: &mut App) {
    cx.set_global(Theme::new(Mode::from_appearance(cx.window_appearance())));
    let source = Arc::new(SyntheticScreen::new(SCREEN, false).expect("a 1920x1080 screen is within the limits"));
    let latency: LatencyLog = Rc::default();
    let cpu: Rc<RefCell<Vec<Duration>>> = Rc::default();
    let bounds = Bounds::centered(None, size(px(1280.), px(764.)), cx);
    // Above other windows, so it is drawn (macOS does not draw hidden windows), without taking the keyboard.
    let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, kind: WindowKind::PopUp, inactive_frame_interval: None, ..Default::default() };
    let (view_source, view_latency, view_cpu) = (source.clone(), latency.clone(), cpu.clone());
    let opened = cx.open_window(options, move |window, cx| {
        let screen = cx.new(|cx| {
            let mut view = RemoteScreenView::new("Bench".into(), Platform::Mac, window, cx);
            view.log_latency(view_latency);
            view.opened(view_source, cx);
            view
        });
        cx.new(|_| BenchRoot { screen, cpu: view_cpu, last_cpu: None })
    });
    let (arrivals, arrived) = async_channel::unbounded::<Instant>();
    std::thread::spawn({
        let source = source.clone();
        move || send_frames(&source, frames + WARM_UP, &arrivals)
    });
    cx.spawn(async move |cx| {
        let window = match opened.await {
            Ok(window) => window,
            Err(e) => {
                eprintln!("agenthub --bench-remote-screen: cannot open a window: {e:#}");
                std::process::exit(2);
            }
        };
        while let Ok(at) = arrived.recv().await {
            window.update(cx, |root, _, cx| root.screen.update(cx, |view, cx| view.picture_arrived(at, cx))).ok();
        }
        cx.background_executor().timer(Duration::from_millis(300)).await;
        report(&latency.borrow(), &cpu.borrow(), source.presented_count());
        std::process::exit(0);
    })
    .detach();
}

/// The device's side: every frame is encoded before the clock starts, so only the viewer's work is measured. Sends
/// one each 60th of a second unless two are not shown yet (then the newest frame wins), and hands it over at the
/// moment it "arrives".
fn send_frames(source: &SyntheticScreen, frames: usize, arrivals: &async_channel::Sender<Instant>) {
    let mut painter = DesktopPainter::new(SCREEN);
    let encoded: Vec<_> = (0..frames as u64)
        .filter_map(|n| painter.frame(n).unwrap_or_else(|e| panic!("the made-up screen could not be encoded: {e}")))
        .collect();
    let mut sent = 0u64;
    let started = Instant::now();
    for (n, rects) in encoded.iter().enumerate() {
        let due = started + FRAME_INTERVAL * n as u32;
        std::thread::sleep(due.saturating_duration_since(Instant::now()));
        if sent >= source.presented_count() + IN_FLIGHT {
            continue;
        }
        let arrived = Instant::now();
        source.receive(rects).expect("a made-up picture decodes");
        sent += 1;
        if arrivals.send_blocking(arrived).is_err() {
            return;
        }
    }
}

fn report(latency: &[Duration], cpu: &[Duration], presented: u64) {
    let measured = latency.get(WARM_UP.min(latency.len())..).unwrap_or_default();
    println!("remote screen {}x{}, {} pictures shown", SCREEN.width, SCREEN.height, presented);
    match Percentiles::of(measured) {
        Some(p) => println!("arrival (before decoding) → end of painting:  {p}"),
        None => println!("no picture was painted"),
    }
    if let Some(p) = Percentiles::of(cpu.get(WARM_UP.min(cpu.len())..).unwrap_or_default()) {
        println!("drawing thread CPU per frame:               {p}");
    }
}

struct BenchRoot {
    screen: Entity<RemoteScreenView>,
    cpu: Rc<RefCell<Vec<Duration>>>,
    last_cpu: Option<Duration>,
}

impl Render for BenchRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        let now = thread_cpu_time();
        if let Some(last) = self.last_cpu.replace(now) {
            self.cpu.borrow_mut().push(now.saturating_sub(last));
        }
        div().size_full().child(self.screen.clone())
    }
}
