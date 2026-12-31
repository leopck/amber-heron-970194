//! The overlay's three windows, made once at start and kept (macOS leaves them out of captures by their numbers, which
//! must not change): the frames of `show` over the whole screen, the indicator at the top, and the question in the
//! middle. They are hidden while they have nothing to show and never take the keyboard.
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use agenthub_device::OsRect;
use agenthub_device::prompts::{ALLOW, REFUSE};
use gpui::{
    App, AppContext, Bounds, Context, Entity, FontWeight, IntoElement, ParentElement, Pixels, Render, Styled, Subscription,
    Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, div, point, prelude::FluentBuilder, px, size,
};

use super::OverlayState;
use super::indicator::{STOP_HINT, indicator_lines};
use super::question::{Choice, Source};
use crate::devices::native::{self, Clicks};
use crate::devices::widgets::{ButtonKind, ClickHandler, button, dot};
use crate::theme::{size as text_size, theme};

const INDICATOR_SIZE: (f32, f32) = (620., 52.);
const INDICATOR_TOP: f32 = 34.;
const QUESTION_SIZE: (f32, f32) = (520., 400.);

/// The window area of `rect` (OS units of the shared display) inside a window covering that display: macOS units
/// are already window pixels; Windows counts physical pixels, `units_per_pixel` of them per window pixel.
pub fn mark_bounds(rect: OsRect, display_origin: (f64, f64), units_per_pixel: f32) -> Bounds<Pixels> {
    let scale = f64::from(units_per_pixel.max(0.01));
    let at = |v: f64| px(v as f32);
    Bounds {
        origin: point(at((rect.x - display_origin.0) / scale), at((rect.y - display_origin.1) / scale)),
        size: size(at(rect.w / scale), at(rect.h / scale)),
    }
}

/// The ids macOS captures must leave out, filled as the windows open.
pub type WindowNumbers = Arc<Mutex<Vec<u32>>>;

/// Opens the three overlay windows on the primary display.
pub fn open(state: &Entity<OverlayState>, numbers: &WindowNumbers, stop: Arc<dyn Fn(&mut App)>, cx: &mut App) {
    let Some(display) = cx.primary_display() else {
        log::error!("no display to show the overlay on");
        return;
    };
    let screen = display.bounds();
    let indicator = Bounds {
        origin: point(screen.center().x - px(INDICATOR_SIZE.0 / 2.), screen.origin.y + px(INDICATOR_TOP)),
        size: size(px(INDICATOR_SIZE.0), px(INDICATOR_SIZE.1)),
    };
    let question = Bounds::centered(Some(display.id()), size(px(QUESTION_SIZE.0), px(QUESTION_SIZE.1)), cx);
    let state = state.clone();
    open_overlay_window(screen, Clicks::PassThrough, numbers, cx, {
        let state = state.clone();
        move |window, cx| MarksView::new(state, window, cx)
    });
    open_overlay_window(indicator, Clicks::Taken, numbers, cx, {
        let state = state.clone();
        move |window, cx| IndicatorView::new(state, stop, window, cx)
    });
    open_overlay_window(question, Clicks::Taken, numbers, cx, move |window, cx| QuestionView::new(state, window, cx));
}

fn open_overlay_window<V: Render + 'static>(
    bounds: Bounds<Pixels>,
    clicks: Clicks,
    numbers: &WindowNumbers,
    cx: &mut App,
    build: impl FnOnce(&mut Window, &mut Context<V>) -> V + 'static,
) {
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        titlebar: None,
        focus: false,
        show: false,
        kind: WindowKind::PopUp,
        is_movable: false,
        is_resizable: false,
        is_minimizable: false,
        window_background: WindowBackgroundAppearance::Transparent,
        ..Default::default()
    };
    let numbers = numbers.clone();
    let opened = cx.open_window(options, move |window, cx| {
        native::make_overlay(window, clicks);
        if let Some(number) = native::window_number(window) {
            numbers.lock().unwrap_or_else(PoisonError::into_inner).push(number);
        }
        cx.new(|cx| build(window, cx))
    });
    if let Err(e) = opened {
        log::error!("an overlay window could not be opened: {e:#}");
    }
}

/// Keeps a window's visibility in step with whether its view has anything to show.
fn follow_state<V: 'static>(
    state: &Entity<OverlayState>,
    window: &mut Window,
    cx: &mut Context<V>,
    has_content: fn(&OverlayState) -> bool,
) -> Subscription {
    native::set_shown(window, has_content(state.read(cx)));
    cx.observe_in(state, window, move |_, state, window, cx| {
        native::set_shown(window, has_content(state.read(cx)));
        cx.notify();
    })
}

struct MarksView {
    state: Entity<OverlayState>,
    _follow: Subscription,
}

impl MarksView {
    fn new(state: Entity<OverlayState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let follow = follow_state(&state, window, cx, |s| !s.marks.is_empty() || !s.shown_text.is_empty());
        Self { state, _follow: follow }
    }
}

/// OS units per window pixel of the overlay.
fn units_per_pixel(window: &Window) -> f32 {
    if cfg!(windows) { window.scale_factor() } else { 1. }
}

impl Render for MarksView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let origin = window.bounds().origin;
        let units = units_per_pixel(window);
        let display_origin = (f64::from(f32::from(origin.x) * units), f64::from(f32::from(origin.y) * units));
        let frames = state.marks.iter().map(|rect| {
            let b = mark_bounds(*rect, display_origin, units);
            div().absolute().left(b.origin.x).top(b.origin.y).w(b.size.width).h(b.size.height).border_3().border_color(t.accent).rounded(px(6.))
        });
        let label = state.marks.first().map(|rect| mark_bounds(*rect, display_origin, units));
        let text = (!state.shown_text.is_empty()).then(|| {
            let (left, top) = label.map_or((px(40.), px(80.)), |b| (b.origin.x, b.origin.y + b.size.height + px(8.)));
            div()
                .absolute()
                .left(left)
                .top(top)
                .max_w(px(420.))
                .px(px(12.))
                .py(px(8.))
                .rounded(px(8.))
                .bg(t.accent)
                .text_color(gpui::white())
                .text_size(px(text_size::BODY))
                .child(state.shown_text.clone())
        });
        div().size_full().relative().children(frames).children(text)
    }
}

struct IndicatorView {
    state: Entity<OverlayState>,
    stop: Arc<dyn Fn(&mut App)>,
    _follow: Subscription,
}

impl IndicatorView {
    fn new(state: Entity<OverlayState>, stop: Arc<dyn Fn(&mut App)>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let follow = follow_state(&state, window, cx, |s| !s.sessions.is_empty() || s.notice.is_some());
        Self { state, stop, _follow: follow }
    }
}

impl Render for IndicatorView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let lines = indicator_lines(&state.sessions);
        let notice = state.notice;
        let stop = self.stop.clone();
        let body = match notice {
            Some(notice) if lines.is_empty() => div().text_color(t.text).child(notice),
            _ => div()
                .flex()
                .flex_col()
                .child(div().text_color(t.text).font_weight(FontWeight::MEDIUM).child(lines.join(" · ")))
                .child(div().text_size(px(text_size::META)).text_color(t.muted).child(STOP_HINT)),
        };
        div()
            .size_full()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(14.))
            .rounded(px(12.))
            .border_1()
            .border_color(t.err)
            .bg(t.bg_2)
            .text_size(px(text_size::SMALL + 1.))
            .child(dot(t.err))
            .child(body.flex_1().overflow_hidden())
            .when(!lines.is_empty(), |d| {
                d.child(button("stop-everything", "Stop", ButtonKind::Danger, Some(Box::new(move |_, _, cx| stop(cx))), cx))
            })
    }
}

struct QuestionView {
    state: Entity<OverlayState>,
    _follow: Subscription,
}

impl QuestionView {
    fn new(state: Entity<OverlayState>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let follow = follow_state(&state, window, cx, |s| s.questions.current().is_some());
        Self { state, _follow: follow }
    }
}

fn choose(state: &Entity<OverlayState>, choice: Choice, cx: &mut App) {
    let answered = state.update(cx, |state, cx| state.answer(choice, cx));
    if let Err(e) = answered {
        log::info!("a click on the question was not taken: {e}");
    }
}

impl Render for QuestionView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let state = self.state.read(cx);
        let Some(question) = state.questions.current().cloned() else { return div() };
        let armed = state.questions.armed_at().is_some_and(|at| Instant::now() >= at);
        let sections = question.sections.into_iter().map(|section| {
            let agent = section.source == Source::Agent;
            div()
                .flex()
                .flex_col()
                .gap(px(4.))
                .p(px(10.))
                .rounded(px(8.))
                .border_1()
                .when(agent, |d| d.border_dashed().border_color(t.border_2).bg(t.panel_2))
                .when(!agent, |d| d.border_color(t.warn).bg(t.bg))
                .child(div().text_size(px(text_size::META)).font_weight(FontWeight::BOLD).text_color(if agent { t.muted } else { t.warn }).child(section.heading))
                .children(section.lines.into_iter().map(|line| div().text_color(if agent { t.text_2 } else { t.text }).child(line)))
        });
        let click = |choice: Choice| -> Option<ClickHandler> {
            let state = self.state.clone();
            armed.then(|| Box::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| choose(&state, choice, cx)) as ClickHandler)
        };
        div()
            .size_full()
            .flex()
            .flex_col()
            .gap(px(12.))
            .p(px(18.))
            .rounded(px(14.))
            .border_1()
            .border_color(t.border_2)
            .bg(t.bg_2)
            .text_size(px(text_size::BODY - 0.5))
            .child(div().text_size(px(text_size::H3)).font_weight(FontWeight::BOLD).text_color(t.text).child(question.title))
            .children(sections)
            .child(div().text_size(px(text_size::SMALL)).text_color(t.muted).child(question.footnote))
            .child(div().flex_1())
            .child(
                div()
                    .flex()
                    .justify_end()
                    .gap(px(10.))
                    .child(button("allow", ALLOW, ButtonKind::Plain, click(Choice::Allow), cx))
                    .child(button("refuse", REFUSE, ButtonKind::Primary, click(Choice::Refuse), cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_land_where_the_device_meant_them() {
        let rect = OsRect { x: 300., y: 200., w: 100., h: 50. };
        let mac = mark_bounds(rect, (0., 0.), 1.);
        assert_eq!(mac, Bounds { origin: point(px(300.), px(200.)), size: size(px(100.), px(50.)) });
        let windows_at_150_percent = mark_bounds(rect, (0., 0.), 1.5);
        assert_eq!(windows_at_150_percent.origin, point(px(200.), px(133.33333)));
        assert_eq!(windows_at_150_percent.size.width, px(66.666664));
    }
}
