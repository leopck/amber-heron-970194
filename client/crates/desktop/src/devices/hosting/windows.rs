//! The overlay's three windows, made once at start and kept (macOS leaves them out of captures by their numbers, which
//! must not change): the frames of `show` over the whole screen, the indicator at the top, and the question in the
//! middle. They are hidden while they have nothing to show and never take the keyboard.
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Instant;

use agenthub_device::OsRect;
use agenthub_device::prompts::{ALLOW, REFUSE};
use gpui::{
    AnyWindowHandle, App, AsyncApp, InteractiveElement, StatefulInteractiveElement, AppContext, Bounds, Context, Entity, FontWeight, IntoElement, ParentElement, Pixels, Render, Styled, Subscription,
    TaskExt, Window, WindowBackgroundAppearance, WindowBounds, WindowKind, WindowOptions, canvas, div, point, prelude::FluentBuilder, px, size,
};

use super::{OverlayState, QuestionButtons};
use super::indicator::{STOP_HINT, indicator_lines};
use super::question::{Choice, Source};
use crate::devices::native::{self, Clicks};
use crate::devices::widgets::{ButtonKind, ClickHandler, button, dot};
use crate::theme::{size as text_size, theme};

const INDICATOR_SIZE: (f32, f32) = (620., 52.);
/// Above the text of `show`, which comes from the agent.
const AGENT_SHOWS: &str = "The agent shows (not checked)";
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
pub type WindowNumbers = Arc<Mutex<OverlayNumbers>>;

/// The overlay windows' CGWindowIDs (empty on Windows).
#[derive(Clone, Debug, Default)]
pub struct OverlayNumbers {
    /// Every overlay window, left out of captures.
    pub all: Vec<u32>,
    /// The click-through ones, which clicks pass to the app below.
    pub pass_through: Vec<u32>,
}

/// Where the overlay's windows go on a display.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct OverlayPlaces {
    /// The frames of `show`, over the whole display.
    pub marks: Bounds<Pixels>,
    /// At the top, in the middle.
    pub indicator: Bounds<Pixels>,
    /// In the middle.
    pub question: Bounds<Pixels>,
}

impl OverlayPlaces {
    pub fn on(display: Bounds<Pixels>) -> Self {
        let indicator = Bounds {
            origin: point(display.center().x - px(INDICATOR_SIZE.0 / 2.), display.origin.y + px(INDICATOR_TOP)),
            size: size(px(INDICATOR_SIZE.0), px(INDICATOR_SIZE.1)),
        };
        let question = Bounds::centered_at(display.center(), size(px(QUESTION_SIZE.0), px(QUESTION_SIZE.1)));
        Self { marks: display, indicator, question }
    }
}

/// How many windows the overlay has: the frames of `show`, the indicator and the question.
pub const OVERLAY_WINDOWS: usize = 3;

/// There is no display to open the overlay on.
#[derive(Debug, thiserror::Error)]
#[error("no display to show the overlay on")]
pub struct NoDisplay;

/// Opens the three overlay windows on the primary display. Each counts in `state` once it is open and in place.
pub fn open(state: &Entity<OverlayState>, numbers: &WindowNumbers, stop: Arc<dyn Fn(&mut App)>, cx: &mut App) -> Result<(), NoDisplay> {
    let display = cx.primary_display().ok_or(NoDisplay)?;
    let places = OverlayPlaces::on(display.bounds());
    let marks = Overlay { place: |places| places.marks, clicks: Clicks::PassThrough, shown_when: MarksView::has_content };
    marks.open(&places, state, numbers, cx, {
        let state = state.clone();
        move |cx| MarksView::new(state, cx)
    });
    let indicator = Overlay { place: |places| places.indicator, clicks: Clicks::Taken, shown_when: IndicatorView::has_content };
    indicator.open(&places, state, numbers, cx, {
        let state = state.clone();
        move |cx| IndicatorView::new(state, stop, cx)
    });
    let question = Overlay { place: |places| places.question, clicks: Clicks::Taken, shown_when: QuestionView::has_content };
    question.open(&places, state, numbers, cx, {
        let state = state.clone();
        move |cx| QuestionView::new(state, cx)
    });
    Ok(())
}

/// Which of the [`OverlayPlaces`] a window takes.
type Place = fn(&OverlayPlaces) -> Bounds<Pixels>;

/// One overlay window: where it goes, whether it takes clicks, and when it is on the screen.
struct Overlay {
    place: Place,
    clicks: Clicks,
    shown_when: fn(&OverlayState) -> bool,
}

impl Overlay {
    fn open<V: Render + 'static>(
        self,
        places: &OverlayPlaces,
        state: &Entity<OverlayState>,
        numbers: &WindowNumbers,
        cx: &mut App,
        build: impl FnOnce(&mut Context<V>) -> V + 'static,
    ) {
        let options = WindowOptions {
            window_bounds: Some(WindowBounds::Windowed((self.place)(places))),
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
        let (numbers, state, clicks, shown_when, place) = (numbers.clone(), state.clone(), self.clicks, self.shown_when, self.place);
        let state_for_count = state.clone();
        let opening = cx.open_window(options, move |window, cx| {
            native::make_overlay(window, clicks);
            if let Some(number) = native::window_number(window) {
                let mut numbers = numbers.lock().unwrap_or_else(PoisonError::into_inner);
                numbers.all.push(number);
                if clicks == Clicks::PassThrough {
                    numbers.pass_through.push(number);
                }
            }
            let view = cx.new(build);
            cx.new(|cx| OverlayWindow::new(view, &state, shown_when, place, window, cx))
        });
        // gpui does not place a hidden window on Windows, and macOS moved a titled one below the menu bar.
        let counted = state_for_count;
        cx.spawn(async move |cx| {
            place_now(opening.await?.into(), place, cx)?;
            counted.update(cx, |state, cx| state.window_opened(cx));
            anyhow::Ok(())
        })
        .detach_and_log_err(cx);
    }
}

/// Puts an overlay window at its place on the primary display as the display is now. Call it outside gpui's update of
/// the window: gpui hears of the new size only while nothing holds the window.
fn place_now(window: AnyWindowHandle, place: Place, cx: &mut AsyncApp) -> anyhow::Result<()> {
    let unplaced = window.update(cx, |_, window, cx| {
        let display = cx.primary_display()?.bounds();
        native::unplaced(window, place(&OverlayPlaces::on(display)))
    })?;
    if let Some(unplaced) = unplaced {
        unplaced.place();
    }
    Ok(())
}

/// The root of an overlay window: shows the window while its view has something to show, hides it otherwise. Each
/// time it appears it is put at its place again, so it follows a changed display.
struct OverlayWindow<V> {
    view: Entity<V>,
    shown: bool,
    _visibility: Subscription,
}

impl<V: Render + 'static> OverlayWindow<V> {
    fn new(
        view: Entity<V>,
        state: &Entity<OverlayState>,
        shown_when: fn(&OverlayState) -> bool,
        place: Place,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let shown = shown_when(state.read(cx));
        native::set_shown(window, shown);
        let visibility = cx.observe_in(state, window, move |this: &mut Self, state, window, cx| {
            let shown = shown_when(state.read(cx));
            native::set_shown(window, shown);
            if shown && !this.shown {
                let handle = window.window_handle();
                cx.spawn(async move |_, cx| place_now(handle, place, cx)).detach_and_log_err(cx);
            }
            this.shown = shown;
        });
        Self { view, shown, _visibility: visibility }
    }
}

impl<V: Render + 'static> Render for OverlayWindow<V> {
    fn render(&mut self, _: &mut Window, _: &mut Context<Self>) -> impl IntoElement {
        div().size_full().child(self.view.clone())
    }
}

/// Redraws `V` whenever the overlay's state changes.
fn redraw_on_change<V: 'static>(state: &Entity<OverlayState>, cx: &mut Context<V>) -> Subscription {
    cx.observe(state, |_, _, cx| cx.notify())
}

pub struct MarksView {
    state: Entity<OverlayState>,
    _redraw: Subscription,
}

impl MarksView {
    pub fn new(state: Entity<OverlayState>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_change(&state, cx);
        Self { state, _redraw: redraw }
    }

    /// Hidden while a question is open, so an agent's frames and words never stand beside it.
    fn has_content(state: &OverlayState) -> bool {
        (!state.marks.is_empty() || !state.shown_text.is_empty()) && state.questions.current().is_none()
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
        if !Self::has_content(state) {
            return div();
        }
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
                .child(div().text_size(px(text_size::META)).font_weight(FontWeight::BOLD).child(AGENT_SHOWS))
                .child(state.shown_text.clone())
        });
        div().size_full().relative().children(frames).children(text)
    }
}

pub struct IndicatorView {
    state: Entity<OverlayState>,
    stop: Arc<dyn Fn(&mut App)>,
    _redraw: Subscription,
}

impl IndicatorView {
    pub fn new(state: Entity<OverlayState>, stop: Arc<dyn Fn(&mut App)>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_change(&state, cx);
        Self { state, stop, _redraw: redraw }
    }

    fn has_content(state: &OverlayState) -> bool {
        !state.sessions.is_empty() || state.notice.is_some()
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

pub struct QuestionView {
    state: Entity<OverlayState>,
    _redraw: Subscription,
}

impl QuestionView {
    pub fn new(state: Entity<OverlayState>, cx: &mut Context<Self>) -> Self {
        let redraw = redraw_on_change(&state, cx);
        Self { state, _redraw: redraw }
    }

    fn has_content(state: &OverlayState) -> bool {
        state.questions.current().is_some()
    }
}

/// Keeps where the question window and its two buttons are on the display (`bounds` are the footer's children, in
/// window coordinates).
fn record_buttons(state: &Entity<OverlayState>, bounds: &[Bounds<Pixels>], window: &Window, cx: &mut App) {
    let [allow, refuse] = bounds else { return };
    let window = window.bounds();
    let on_display = |b: &Bounds<Pixels>| Bounds { origin: b.origin + window.origin, size: b.size };
    let buttons = QuestionButtons { window, allow: on_display(allow), refuse: on_display(refuse) };
    state.update(cx, |state, _| state.question_buttons = Some(buttons));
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
        let drawn = self.state.clone();
        let laid_out = self.state.clone();
        // Every click reaches `OverlayState::answer`, which refuses those within the delay: a redraw that comes late
        // must not leave the buttons without a handler. Until then they only look disabled.
        let click = |id: &'static str, label: &'static str, kind: ButtonKind, choice: Choice, cx: &App| {
            let state = self.state.clone();
            let handler: ClickHandler = Box::new(move |_: &gpui::ClickEvent, _: &mut Window, cx: &mut App| choose(&state, choice, cx));
            button(id, label, kind, Some(handler), cx).when(!armed, |b| b.opacity(0.45)).debug_selector(move || id.into())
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
            .child(div().flex_none().text_size(px(text_size::H3)).font_weight(FontWeight::BOLD).text_color(t.text).child(question.title))
            // Long text scrolls here, so the buttons below always stay in view.
            .child(
                div()
                    .id("question-text")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .flex()
                    .flex_col()
                    .gap(px(12.))
                    .children(sections)
                    .child(div().text_size(px(text_size::SMALL)).text_color(t.muted).child(question.footnote)),
            )
            .child(canvas(|_, _, _| (), move |_, _, _, cx| drawn.update(cx, |state, cx| state.question_drawn(cx))).absolute().size_0())
            .child(
                div()
                    .flex_none()
                    .flex()
                    .justify_end()
                    .gap(px(10.))
                    .on_children_prepainted(move |bounds, window, cx| record_buttons(&laid_out, &bounds, window, cx))
                    .child(click("allow", ALLOW, ButtonKind::Plain, Choice::Allow, cx))
                    .child(click("refuse", REFUSE, ButtonKind::Primary, Choice::Refuse, cx)),
            )
    }
}

#[cfg(test)]
mod tests {
    use agenthub_device::Question;
    use gpui::{Modifiers, TestAppContext, VisualTestContext};

    use super::*;
    use crate::devices::e2e::Recorded;
    use crate::devices::hosting::question::ARM_DELAY;
    use crate::theme::{Mode, Theme};

    /// A question window that was drawn once and not since.
    fn drawn_question(cx: &mut TestAppContext) -> (Recorded, &mut VisualTestContext) {
        cx.update(|cx| cx.set_global(Theme::new(Mode::Dark)));
        let state = cx.new(|_| OverlayState::default());
        let answers = Recorded::default();
        let question = Question::Act { device_sees: vec!["Press Send".into()], agent_says: None, steps_ran: false };
        state.update(cx, |state, cx| state.ask(&question, Box::new(answers.clone()), cx));
        let (_, cx) = cx.add_window_view(|_, cx| QuestionView::new(state, cx));
        (answers, cx)
    }

    fn click(selector: &'static str, cx: &mut VisualTestContext) {
        let bounds = cx.debug_bounds(selector).unwrap_or_else(|| panic!("{selector} is drawn"));
        cx.simulate_click(bounds.center(), Modifiers::default());
    }

    #[gpui::test]
    fn refuse_takes_a_click_after_the_delay_even_without_a_redraw_since(cx: &mut TestAppContext) {
        let (answers, cx) = drawn_question(cx);
        click("refuse", cx);
        assert!(answers.given().is_empty(), "too soon after the first drawing");
        std::thread::sleep(ARM_DELAY);
        click("refuse", cx);
        assert_eq!(answers.given(), [false]);
    }

    #[gpui::test]
    fn allow_takes_a_click_after_the_delay(cx: &mut TestAppContext) {
        let (answers, cx) = drawn_question(cx);
        std::thread::sleep(ARM_DELAY);
        click("allow", cx);
        assert_eq!(answers.given(), [true]);
    }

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
