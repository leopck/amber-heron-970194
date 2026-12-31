//! The window that shows another device's screen and, in a control session, passes the mouse and keyboard on.
//!
//! A new picture is cut into changed tiles on a background thread while the drawing thread keeps drawing; only those
//! tiles are uploaded at the next frame, which also tells the device the picture is shown. Pictures that arrive while
//! tiles are being made are taken together afterwards, so the newest picture wins and none queues up.
use std::cell::RefCell;
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

use agenthub_core::{InputEvent, MouseButton, Platform, ScreenSize};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Corners, Entity, FocusHandle, Focusable, InputPreference, InteractiveElement,
    IntoElement, KeyDownEvent, KeyUpEvent, KeystrokeEvent, ModifiersChangedEvent, MouseDownEvent, MouseMoveEvent, MouseUpEvent,
    ParentElement, Pixels, Point, Render, ScrollWheelEvent, SharedString, Styled, Subscription, Window, canvas, div,
    prelude::FluentBuilder, px,
};

use super::fit::{Placement, Scale, place};
use super::keyboard::Keyboard;
use super::pictures::{TilePictures, TileUpdate};
use super::pointer;
use super::source::ScreenSource;
use crate::devices::widgets::{ButtonKind, button, dot, muted};
use crate::theme::{size, theme};

pub const TOOLBAR_HEIGHT: Pixels = px(44.);

/// What the window shows.
pub enum Session {
    Opening,
    Open(Arc<dyn ScreenSource>),
    Refused(SharedString),
    Closed(SharedString),
}

/// Times from a picture's arrival to the end of the frame that showed it, for the benchmark.
pub type LatencyLog = Rc<RefCell<Vec<Duration>>>;

/// What painting shares with event handling: where the screen was drawn, and the picture waiting to be acknowledged.
#[derive(Default)]
struct PaintState {
    placement: Option<Placement>,
    /// New tiles are in place and not yet painted; the oldest picture among them arrived then.
    unshown_since: Option<Instant>,
}

pub struct RemoteScreenView {
    device_name: SharedString,
    session: Session,
    pictures: TilePictures,
    /// A background thread is making tiles.
    building: bool,
    /// Pictures arrived since the build under way took its changes.
    more_arrived: bool,
    /// The oldest picture not yet in the tiles.
    waiting_since: Option<Instant>,
    scale: Scale,
    keyboard: Keyboard,
    keyboard_captured: bool,
    held_buttons: Vec<MouseButton>,
    pointer: Option<Point<Pixels>>,
    focus: FocusHandle,
    paint: Rc<RefCell<PaintState>>,
    latency: Option<LatencyLog>,
    _subscriptions: Vec<Subscription>,
}

impl RemoteScreenView {
    pub fn new(device_name: SharedString, target: Platform, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let focus = cx.focus_handle();
        let subscriptions = vec![
            intercept_keys(window.window_handle(), cx.entity(), cx),
            cx.observe_window_activation(window, |this, window, cx| {
                if !window.is_window_active() {
                    this.give_keyboard_back(cx);
                }
            }),
            cx.on_blur(&focus, window, |this, _, cx| this.give_keyboard_back(cx)),
            cx.on_release(|this, _| this.end()),
        ];
        Self {
            device_name,
            session: Session::Opening,
            pictures: TilePictures::black(ScreenSize { width: 1, height: 1 }),
            building: false,
            more_arrived: false,
            waiting_since: None,
            scale: Scale::Fit,
            keyboard: Keyboard::new(this_platform(), target),
            keyboard_captured: false,
            held_buttons: Vec::new(),
            pointer: None,
            focus,
            paint: Rc::default(),
            latency: None,
            _subscriptions: subscriptions,
        }
    }

    /// Records the time from each picture's arrival to the frame that showed it.
    pub fn log_latency(&mut self, log: LatencyLog) {
        self.latency = Some(log);
    }

    pub fn opened(&mut self, source: Arc<dyn ScreenSource>, cx: &mut Context<Self>) {
        self.pictures = TilePictures::black(source.size());
        self.session = Session::Open(source);
        self.picture_arrived(Instant::now(), cx);
    }

    pub fn refused(&mut self, reason: SharedString, cx: &mut Context<Self>) {
        self.session = Session::Refused(reason);
        cx.notify();
    }

    /// The session ended on the device's or the server's side.
    pub fn closed(&mut self, reason: SharedString, cx: &mut Context<Self>) {
        self.keyboard_captured = false;
        self.keyboard.release_all();
        self.held_buttons.clear();
        self.session = Session::Closed(reason);
        cx.notify();
    }

    pub fn is_open(&self) -> bool {
        matches!(self.session, Session::Open(_))
    }

    fn source(&self) -> Option<&Arc<dyn ScreenSource>> {
        match &self.session {
            Session::Open(source) => Some(source),
            _ => None,
        }
    }

    /// A new picture (or a new screen size) is ready in the source.
    pub fn picture_arrived(&mut self, at: Instant, cx: &mut Context<Self>) {
        self.waiting_since.get_or_insert(at);
        if self.building {
            self.more_arrived = true;
        } else {
            self.build_tiles(cx);
        }
    }

    fn build_tiles(&mut self, cx: &mut Context<Self>) {
        let Some(source) = self.source().cloned() else { return };
        self.building = true;
        self.more_arrived = false;
        let since = self.waiting_since.take();
        let pictures = self.pictures.clone();
        let made = cx.background_spawn(async move {
            let patches = source.take_changes();
            pictures.updated(source.size(), &patches)
        });
        cx.spawn(async move |this, cx| {
            let update = made.await;
            this.update(cx, |this, cx| this.tiles_made(update, since, cx)).ok();
        })
        .detach();
    }

    fn tiles_made(&mut self, update: TileUpdate, since: Option<Instant>, cx: &mut Context<Self>) {
        self.building = false;
        if !update.is_empty() {
            for old in self.pictures.apply(update) {
                cx.drop_image(old, None);
            }
            let mut paint = self.paint.borrow_mut();
            paint.unshown_since = paint.unshown_since.or(since);
            cx.notify();
        } else if let Some(source) = self.source() {
            source.presented();
        }
        if self.more_arrived {
            self.build_tiles(cx);
        }
    }

    fn send(&self, events: Vec<InputEvent>) {
        let Some(source) = self.source() else { return };
        if events.is_empty() || !source.control() {
            return;
        }
        if let Err(e) = source.input(&events) {
            log::warn!("input for {} was not sent: {e}", self.device_name);
        }
    }

    fn can_control(&self) -> bool {
        self.source().is_some_and(|s| s.control())
    }

    fn remote_point(&self, at: Point<Pixels>) -> Option<(i32, i32)> {
        let source = self.source()?;
        self.paint.borrow().placement?.to_remote(at, source.size())
    }

    fn remote_point_clamped(&self, at: Point<Pixels>) -> Option<(i32, i32)> {
        let source = self.source()?;
        Some(self.paint.borrow().placement?.to_remote_clamped(at, source.size()))
    }

    fn mouse_down(&mut self, event: &MouseDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let (Some(button), Some((x, y))) = (pointer::button(event.button), self.remote_point(event.position)) else { return };
        if !self.can_control() {
            return;
        }
        self.capture_keyboard(window, cx);
        let mut events = self.keyboard.before_click(&event.modifiers);
        events.push(InputEvent::Down { x, y, button });
        if !self.held_buttons.contains(&button) {
            self.held_buttons.push(button);
        }
        self.send(events);
    }

    fn mouse_up(&mut self, event: &MouseUpEvent) {
        let Some(button) = pointer::button(event.button) else { return };
        let Some(at) = self.held_buttons.iter().position(|&b| b == button) else { return };
        self.held_buttons.remove(at);
        if let Some((x, y)) = self.remote_point_clamped(event.position) {
            self.send(vec![InputEvent::Up { x, y, button }]);
        }
    }

    fn mouse_move(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        self.pointer = Some(event.position);
        if self.scale == Scale::Actual {
            cx.notify();
        }
        let at = if self.held_buttons.is_empty() { self.remote_point(event.position) } else { self.remote_point_clamped(event.position) };
        if let Some((x, y)) = at {
            self.send(vec![InputEvent::Move { x, y }]);
        }
    }

    fn wheel(&mut self, event: &ScrollWheelEvent) {
        let (Some((x, y)), Some(placement)) = (self.remote_point(event.position), self.paint.borrow().placement) else { return };
        let (dx, dy) = pointer::wheel(event.delta, placement.zoom);
        if dx != 0. || dy != 0. {
            self.send(vec![InputEvent::Wheel { x, y, dx, dy }]);
        }
    }

    /// Handles a key press before the app's own shortcuts see it. Returns whether it went to the device.
    fn intercepted(&mut self, event: &KeystrokeEvent) -> bool {
        if !self.keyboard_captured || event.keystroke.is_modifier_key() {
            return false;
        }
        let down = KeyDownEvent {
            keystroke: event.keystroke.clone(),
            is_held: false,
            prefer_character_input: event.input_preference == InputPreference::CharacterInput,
        };
        let events = self.keyboard.key_down(&down);
        self.send(events);
        true
    }

    fn key_up(&mut self, event: &KeyUpEvent) {
        if self.keyboard_captured {
            let events = self.keyboard.key_up(&event.keystroke);
            self.send(events);
        }
    }

    fn modifiers_changed(&mut self, event: &ModifiersChangedEvent, cx: &mut Context<Self>) {
        if !self.keyboard_captured {
            return;
        }
        let outcome = self.keyboard.modifiers_changed(&event.modifiers);
        self.send(outcome.events);
        if outcome.release_keyboard {
            self.give_keyboard_back(cx);
        }
    }

    fn capture_keyboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.keyboard_captured && self.can_control() {
            self.keyboard_captured = true;
            window.focus(&self.focus, cx);
            cx.notify();
        }
    }

    /// Releases every key and button held on the device and lets the app have the keyboard again.
    pub fn give_keyboard_back(&mut self, cx: &mut Context<Self>) {
        let mut events = self.keyboard.release_all();
        let at = self.pointer.and_then(|p| self.remote_point_clamped(p)).unwrap_or((0, 0));
        events.extend(self.held_buttons.drain(..).map(|button| InputEvent::Up { x: at.0, y: at.1, button }));
        self.send(events);
        if self.keyboard_captured {
            self.keyboard_captured = false;
            cx.notify();
        }
    }

    fn set_scale(&mut self, scale: Scale, cx: &mut Context<Self>) {
        self.scale = scale;
        cx.notify();
    }

    /// The window was closed: release what is held and end the session.
    fn end(&mut self) {
        let events = self.keyboard.release_all();
        self.send(events);
        if let Some(source) = self.source() {
            source.close();
        }
    }

    fn toolbar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let (state_color, state) = match &self.session {
            Session::Opening => (t.warn, "Opening…".to_string()),
            Session::Open(s) if s.control() => (t.ok, "Controlling".to_string()),
            Session::Open(_) => (t.ok, "Watching".to_string()),
            Session::Refused(_) => (t.err, "Refused".to_string()),
            Session::Closed(_) => (t.muted, "Closed".to_string()),
        };
        let scale_button = |id: &'static str, label: &'static str, scale: Scale, cx: &mut Context<Self>| {
            let kind = if self.scale == scale { ButtonKind::Primary } else { ButtonKind::Plain };
            let entity = cx.entity();
            button(id, label, kind, Some(Box::new(move |_, _, cx| entity.update(cx, |this, cx| this.set_scale(scale, cx)))), cx)
        };
        let keyboard: Option<gpui::AnyElement> = match (self.can_control(), self.keyboard_captured) {
            (true, true) => {
                let entity = cx.entity();
                Some(
                    div()
                        .flex()
                        .items_center()
                        .gap(px(8.))
                        .child(muted(format!("Your keyboard types on {}. Ctrl+Alt gives it back.", self.device_name), &t))
                        .child(button(
                            "give-back",
                            "Give keyboard back",
                            ButtonKind::Primary,
                            Some(Box::new(move |_, _, cx| entity.update(cx, |this, cx| this.give_keyboard_back(cx)))),
                            cx,
                        ))
                        .into_any_element(),
                )
            }
            (true, false) => Some(muted("Click the screen to use your mouse and keyboard there", &t).into_any_element()),
            (false, _) => None,
        };
        div()
            .h(TOOLBAR_HEIGHT)
            .flex_none()
            .flex()
            .items_center()
            .gap(px(10.))
            .px(px(12.))
            .bg(t.bg_2)
            .border_b_1()
            .border_color(t.border)
            .child(dot(state_color))
            .child(div().text_size(px(size::BODY)).text_color(t.text).child(format!("{} · {state}", self.device_name)))
            .child(div().flex_1())
            .children(keyboard)
            .child(scale_button("fit", "Fit", Scale::Fit, cx))
            .child(scale_button("actual", "1:1", Scale::Actual, cx))
    }

    fn message(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let t = theme(cx);
        let text = match &self.session {
            Session::Opening => format!("Asking {} to show its screen…", self.device_name),
            Session::Refused(reason) => format!("{} refused: {reason}", self.device_name),
            Session::Closed(reason) => format!("The session ended: {reason}"),
            Session::Open(_) => return None,
        };
        Some(
            div()
                .absolute()
                .inset_0()
                .flex()
                .items_center()
                .justify_center()
                .child(div().max_w(px(520.)).p(px(16.)).rounded(px(10.)).bg(t.panel_2).text_color(t.text).child(text)),
        )
    }

    fn screen(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tiles = self.pictures.tiles().to_vec();
        let layout = self.pictures.layout();
        let size = self.source().map_or(ScreenSize { width: layout.width, height: layout.height }, |s| s.size());
        let (scale, pointer) = (self.scale, self.pointer);
        let paint = self.paint.clone();
        let source = self.source().cloned();
        let latency = self.latency.clone();
        let shown = matches!(self.session, Session::Open(_) | Session::Closed(_));
        let prepaint_state = self.paint.clone();
        let screen_canvas = canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let placement = place(size, bounds, scale, window.scale_factor(), pointer);
                prepaint_state.borrow_mut().placement = Some(placement);
                placement
            },
            move |_, placement, window, _| {
                if shown {
                    for (index, tile) in tiles.into_iter().enumerate() {
                        let r = layout.rect(index);
                        let at = placement.window_rect(r.x, r.y, r.w, r.h);
                        if let Err(e) = window.paint_image(at, at, Corners::default(), tile, 0, false) {
                            log::warn!("a tile of the remote screen could not be drawn: {e}");
                        }
                    }
                }
                let Some(since) = paint.borrow_mut().unshown_since.take() else { return };
                if let Some(source) = &source {
                    source.presented();
                }
                if let Some(latency) = &latency {
                    latency.borrow_mut().push(since.elapsed());
                }
            },
        )
        .size_full();
        div()
            .id("remote-screen")
            .relative()
            .flex_1()
            .overflow_hidden()
            .bg(gpui::black())
            .when(self.keyboard_captured, |d| d.cursor_none())
            .on_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, window, cx| this.mouse_down(e, window, cx)))
            .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, _, _| this.mouse_up(e)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.mouse_move(e, cx)))
            .on_scroll_wheel(cx.listener(|this, e: &ScrollWheelEvent, _, _| this.wheel(e)))
            .child(screen_canvas)
            .children(self.message(cx))
    }
}

/// Key presses reach the device before any of the app's shortcuts, so Cmd+W or Ctrl+Q act on the device while
/// the keyboard is given to it.
fn intercept_keys(window: AnyWindowHandle, view: Entity<RemoteScreenView>, cx: &mut Context<RemoteScreenView>) -> Subscription {
    let view = view.downgrade();
    cx.intercept_keystrokes(move |event, key_window, cx| {
        if key_window.window_handle() != window {
            return;
        }
        let taken = view.update(cx, |view, _| view.intercepted(event)).unwrap_or(false);
        if taken {
            cx.stop_propagation();
        }
    })
}

fn this_platform() -> Platform {
    if cfg!(target_os = "macos") { Platform::Mac } else { Platform::Windows }
}

impl Focusable for RemoteScreenView {
    fn focus_handle(&self, _: &App) -> FocusHandle {
        self.focus.clone()
    }
}

impl Render for RemoteScreenView {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .font_family(t.font.clone())
            .track_focus(&self.focus)
            .on_key_up(cx.listener(|this, e: &KeyUpEvent, _, _| this.key_up(e)))
            .on_modifiers_changed(cx.listener(|this, e: &ModifiersChangedEvent, _, cx| this.modifiers_changed(e, cx)))
            .child(self.toolbar(cx))
            .child(self.screen(cx))
    }
}
