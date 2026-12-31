//! `--bench-remote-screen`: a made-up 1920×1080 remote screen changes 60 times a second (a small moving part, and
//! every 30th frame a large one), paced by the view's acknowledgements as a device is. The view lives in a window
//! that is never shown and is drawn offscreen as soon as it has something new, so nothing appears on the screen and
//! the app never comes to the front. Reports the time from a picture's arrival (before decoding) to the end of the
//! drawing that showed it (on a display the picture then waits for the next refresh), and the drawing thread's CPU
//! time per drawing. Needs no server; exits when done.
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agenthub_core::{Platform, ScreenSize};
use gpui::{
    AnyWindowHandle, App, AppContext, AsyncApp, Bounds, Context, Entity, IntoElement, ParentElement, Render, Styled, Subscription, Window,
    WindowBounds, WindowOptions, div, px, size,
};

use super::screen::RemoteScreenView;
use super::screen::synthetic::{DesktopPainter, SyntheticScreen};
use super::screen::view::LatencyLog;
use crate::metrics::{Percentiles, thread_cpu_time};
use crate::theme::{Mode, Theme};

const SCREEN: ScreenSize = ScreenSize { width: 1920, height: 1080 };
const FRAME_INTERVAL: Duration = Duration::from_micros(16_667);
/// Pictures the device sends before the viewer has shown them, as core paces it.
const IN_FLIGHT: u64 = 2;
/// Pictures left out of the figures at the start, while the first uploads settle.
const WARM_UP: usize = 20;

pub fn run(frames: usize, cx: &mut App) {
    cx.set_global(Theme::new(Mode::from_appearance(cx.window_appearance())));
    let source = Arc::new(SyntheticScreen::new(SCREEN, false).expect("a 1920x1080 screen is within the limits"));
    let latency: LatencyLog = Rc::default();
    let cpu: CpuLog = Rc::default();
    let bounds = Bounds::centered(None, size(px(1280.), px(764.)), cx);
    let options = WindowOptions { window_bounds: Some(WindowBounds::Windowed(bounds)), focus: false, show: false, ..Default::default() };
    let (view_source, view_latency, view_cpu) = (source.clone(), latency.clone(), cpu.clone());
    let opened = cx.open_window(options, move |window, cx| {
        let screen = cx.new(|cx| {
            let mut view = RemoteScreenView::new("Bench".into(), Platform::Mac, window, cx);
            view.log_latency(view_latency);
            view.opened(view_source, cx);
            view
        });
        let handle = window.window_handle();
        cx.new(|cx| BenchRoot::new(screen, handle, view_cpu, cx))
    });
    let (arrivals, arrived) = async_channel::unbounded::<Instant>();
    std::thread::spawn({
        let source = source.clone();
        move || send_frames(&source, frames + WARM_UP, &arrivals)
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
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
    let measured = |samples: &[Duration]| Percentiles::of(samples.get(WARM_UP.min(samples.len())..).unwrap_or_default());
    println!("remote screen {}x{}, {} pictures shown", SCREEN.width, SCREEN.height, presented);
    match measured(latency) {
        Some(p) => println!("arrival (before decoding) → end of drawing:  {p}"),
        None => println!("no picture was drawn"),
    }
    if let Some(p) = measured(cpu) {
        println!("drawing thread CPU per drawing:             {p}");
    }
}

type CpuLog = Rc<std::cell::RefCell<Vec<Duration>>>;

/// Draws the hidden window whenever the screen view has something new, and times each drawing.
struct BenchRoot {
    screen: Entity<RemoteScreenView>,
    _redraw: Subscription,
}

impl BenchRoot {
    fn new(screen: Entity<RemoteScreenView>, window: AnyWindowHandle, cpu: CpuLog, cx: &mut Context<Self>) -> Self {
        let redraw = cx.observe(&screen, move |_, _, cx| {
            let cpu = cpu.clone();
            cx.defer(move |cx| {
                window
                    .update(cx, |_, window, cx| {
                        let started = thread_cpu_time();
                        window.draw(cx).clear(cx);
                        cpu.borrow_mut().push(thread_cpu_time().saturating_sub(started));
                    })
                    .ok();
            });
        });
        Self { screen, _redraw: redraw }
    }
}

impl Render for BenchRoot {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.screen.clone())
    }
}
