//! The window that shows another device's screen and, in a control session, passes the mouse and keyboard on.
//!
//! A new picture is cut into changed tiles on a background thread while the drawing thread keeps drawing; only those
//! tiles are uploaded at the next frame, which also tells the device the picture is shown. Pictures that arrive while
//! tiles are being made are taken together afterwards, so the newest picture wins and none queues up.
//!
//! While the keyboard is given to the device, shortcuts and other keys go to it as key presses before the app's own
//! shortcuts see them; typed text reaches the window's input handler instead, after any input method, dead key or
//! the system's character pickers composed it, and is sent once when it is committed.
use std::cell::RefCell;
use std::ops::Range;
use std::rc::Rc;
use std::sync::Arc;
use std::time::Instant;

use agenthub_core::{InputEvent, MouseButton, Platform, ScreenSize};
use gpui::{
    AnyWindowHandle, App, AppContext, Bounds, Context, Corners, ElementInputHandler, Entity, EntityInputHandler, FocusHandle, Focusable,
    InputPreference, InteractiveElement, IntoElement, KeyDownEvent, KeyUpEvent, KeystrokeEvent, ModifiersChangedEvent, MouseDownEvent,
    MouseMoveEvent, MouseUpEvent, ParentElement, Pixels, Point, Render, ScrollEvent, SharedString, Styled, Subscription, UTF16Selection,
    Window, anchored, canvas, deferred, div, px, size as bounds_size,
};

use super::composition::Composition;
use super::fit::{Placement, Scale, place};
use super::keyboard::{KeyPress, Keyboard};
use super::pictures::{TilePictures, TileUpdate};
use super::pointer;
use super::source::ScreenSource;
use super::stages::{PictureStages, Received, StageLog, TilesMade};
use crate::devices::widgets::{ButtonKind, button, dot, muted};
use crate::theme::{size, theme};

pub const TOOLBAR_HEIGHT: Pixels = px(44.);
/// The box showing composed text, whose bottom edge the input method's candidate window sits under.
const COMPOSING_HEIGHT: Pixels = px(26.);

/// What the window shows.
pub enum Session {
    Opening,
    Open(Arc<dyn ScreenSource>),
    Refused(SharedString),
    Closed(SharedString),
}

/// What painting shares with event handling: where the screen was drawn, and the picture waiting to be acknowledged.
#[derive(Default)]
struct PaintState {
    placement: Option<Placement>,
    /// New tiles are in place and not yet painted: the way of the oldest picture among them so far.
    unshown: Option<Unshown>,
}

#[derive(Clone, Copy)]
struct Unshown {
    tiles: TilesMade,
    applied: Instant,
}

pub struct RemoteScreenView {
    device_name: SharedString,
    session: Session,
    pictures: TilePictures,
    /// A background thread is making tiles.
    building: bool,
    /// The oldest picture not yet taken into tiles.
    waiting: Option<Received>,
    scale: Scale,
    keyboard: Keyboard,
    keyboard_captured: bool,
    composition: Composition,
    /// Where the person last clicked the screen, in window coordinates: most likely the field being typed in, so
    /// composed text and the input method's candidates show there.
    caret: Option<Point<Pixels>>,
    held_buttons: Vec<MouseButton>,
    pointer: Option<Point<Pixels>>,
    focus: FocusHandle,
    paint: Rc<RefCell<PaintState>>,
    stages: Option<StageLog>,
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
            waiting: None,
            scale: Scale::Fit,
            keyboard: Keyboard::new(this_platform(), target),
            keyboard_captured: false,
            composition: Composition::default(),
            caret: None,
            held_buttons: Vec::new(),
            pointer: None,
            focus,
            paint: Rc::default(),
            stages: None,
            _subscriptions: subscriptions,
        }
    }

    /// Records, for each drawing that shows new pictures, when the oldest of them passed each stage.
    pub fn log_stages(&mut self, log: StageLog) {
        self.stages = Some(log);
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
        self.composition.caret_moved();
        self.held_buttons.clear();
        self.session = Session::Closed(reason);
        cx.notify();
    }

    fn source(&self) -> Option<&Arc<dyn ScreenSource>> {
        match &self.session {
            Session::Open(source) => Some(source),
            _ => None,
        }
    }

    /// A new picture (or a new screen size), which arrived `at`, is ready in the source.
    pub fn picture_arrived(&mut self, at: Instant, cx: &mut Context<Self>) {
        self.waiting.get_or_insert(Received { arrived: at, delivered: Instant::now() });
        if !self.building {
            self.build_tiles(cx);
        }
    }

    /// Takes every waiting picture into new tiles on a background thread.
    fn build_tiles(&mut self, cx: &mut Context<Self>) {
        let (Some(source), Some(received)) = (self.source().cloned(), self.waiting.take()) else { return };
        self.building = true;
        let pictures = self.pictures.clone();
        let made = cx.background_spawn(async move {
            let started = Instant::now();
            let patches = source.take_changes();
            let update = pictures.updated(source.size(), &patches);
            (update, TilesMade { received, started, made: Instant::now() })
        });
        cx.spawn(async move |this, cx| {
            let (update, tiles) = made.await;
            this.update(cx, |this, cx| this.tiles_made(update, tiles, cx)).ok();
        })
        .detach();
    }

    fn tiles_made(&mut self, update: TileUpdate, tiles: TilesMade, cx: &mut Context<Self>) {
        self.building = false;
        if !update.is_empty() {
            for old in self.pictures.apply(update) {
                cx.drop_image(old, None);
            }
            self.paint.borrow_mut().unshown.get_or_insert(Unshown { tiles, applied: Instant::now() });
            cx.notify();
        } else if let Some(source) = self.source() {
            source.presented();
        }
        self.build_tiles(cx);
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
        self.caret = Some(event.position);
        self.composition.caret_moved();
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

    fn wheel(&mut self, event: &ScrollEvent) {
        let (Some((x, y)), Some(placement)) = (self.remote_point(event.position), self.paint.borrow().placement) else { return };
        let (dx, dy) = pointer::wheel(event.delta, placement.zoom);
        if dx != 0. || dy != 0. {
            self.send(vec![InputEvent::Wheel { x, y, dx, dy }]);
        }
    }

    /// Handles a key press before the app's own shortcuts see it. Returns whether it went to the device; a key that
    /// types text does not, so the system hands its text to the input handler.
    fn intercepted(&mut self, event: &KeystrokeEvent) -> bool {
        if !self.keyboard_captured || event.keystroke.is_modifier_key() {
            return false;
        }
        let down = KeyDownEvent {
            keystroke: event.keystroke.clone(),
            is_held: false,
            prefer_character_input: event.input_preference == InputPreference::CharacterInput,
        };
        let KeyPress::Keys(events) = self.keyboard.key_down(&down) else { return false };
        if !events.is_empty() {
            self.composition.caret_moved();
        }
        self.send(events);
        true
    }

    /// Text input reaches the device only while the person gave it the keyboard.
    fn takes_text(&self) -> bool {
        self.keyboard_captured && self.can_control()
    }

    /// Where composed text shows, and the input method's candidates under it.
    fn composing_bounds(&self, screen: Bounds<Pixels>) -> Bounds<Pixels> {
        let origin = self.caret.unwrap_or(screen.origin);
        Bounds { origin, size: bounds_size(px(1.), COMPOSING_HEIGHT) }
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
        self.composition.caret_moved();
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

    /// The text an input method is composing, at the caret; the device gets it once it is committed.
    fn composing(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let marked = self.composition.marked()?.to_owned();
        let at = self.caret?;
        let t = theme(cx);
        let text = div()
            .h(COMPOSING_HEIGHT)
            .px(px(6.))
            .flex()
            .items_center()
            .rounded(px(4.))
            .border_1()
            .border_color(t.accent)
            .bg(t.panel_2)
            .text_color(t.text)
            .text_size(px(size::BODY))
            .underline()
            .child(marked);
        Some(deferred(anchored().position(at).child(text)))
    }

    fn screen(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let tiles = self.pictures.tiles().to_vec();
        let layout = self.pictures.layout();
        let size = self.source().map_or(ScreenSize { width: layout.width, height: layout.height }, |s| s.size());
        let (scale, pointer) = (self.scale, self.pointer);
        let paint = self.paint.clone();
        let source = self.source().cloned();
        let stages = self.stages.clone();
        let shown = matches!(self.session, Session::Open(_) | Session::Closed(_));
        let prepaint_state = self.paint.clone();
        let text_input = self.takes_text().then(|| (self.focus.clone(), cx.entity()));
        let screen_canvas = canvas(
            move |bounds: Bounds<Pixels>, window, _| {
                let placement = place(size, bounds, scale, window.scale_factor(), pointer);
                prepaint_state.borrow_mut().placement = Some(placement);
                placement
            },
            move |bounds, placement, window, cx| {
                if let Some((focus, view)) = text_input {
                    window.handle_input(&focus, ElementInputHandler::new(bounds, view), cx);
                }
                let painting = Instant::now();
                if shown {
                    for (index, tile) in tiles.into_iter().enumerate() {
                        let r = layout.rect(index);
                        let at = placement.window_rect(r.x, r.y, r.w, r.h);
                        if let Err(e) = window.paint_image(at, at, Corners::default(), tile, 0, false) {
                            log::warn!("a tile of the remote screen could not be drawn: {e}");
                        }
                    }
                }
                let Some(unshown) = paint.borrow_mut().unshown.take() else { return };
                if let Some(source) = &source {
                    source.presented();
                }
                if let Some(stages) = &stages {
                    let painted = Instant::now();
                    stages.borrow_mut().push(PictureStages { tiles: unshown.tiles, applied: unshown.applied, painting, painted });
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
            .on_any_mouse_down(cx.listener(|this, e: &MouseDownEvent, window, cx| this.mouse_down(e, window, cx)))
            .capture_any_mouse_up(cx.listener(|this, e: &MouseUpEvent, _, _| this.mouse_up(e)))
            .on_mouse_move(cx.listener(|this, e: &MouseMoveEvent, _, cx| this.mouse_move(e, cx)))
            .on_scroll(cx.listener(|this, e: &ScrollEvent, _, _| this.wheel(e)))
            .child(screen_canvas)
            .children(self.message(cx))
            .children(self.composing(cx))
    }
}

/// The system's text input: keys that type, input methods, dead keys and the character pickers. Everything committed
/// goes to the device as text; composed text stays here until then.
impl EntityInputHandler for RemoteScreenView {
    fn text_for_range(&mut self, range: Range<usize>, adjusted: &mut Option<Range<usize>>, _: &mut Window, _: &mut Context<Self>) -> Option<String> {
        self.composition.text_for_range(range, adjusted)
    }

    fn selected_text_range(&mut self, _: bool, _: &mut Window, _: &mut Context<Self>) -> Option<UTF16Selection> {
        let caret = self.composition.caret();
        Some(UTF16Selection { range: caret..caret, reversed: false })
    }

    fn marked_text_range(&self, _: &mut Window, _: &mut Context<Self>) -> Option<Range<usize>> {
        self.composition.marked_range()
    }

    fn unmark_text(&mut self, _: &mut Window, cx: &mut Context<Self>) {
        let events = self.composition.unmark();
        self.send(events);
        cx.notify();
    }

    fn replace_text_in_range(&mut self, range: Option<Range<usize>>, text: &str, _: &mut Window, cx: &mut Context<Self>) {
        if !self.takes_text() {
            return;
        }
        let events = self.composition.commit(range, text);
        self.send(events);
        cx.notify();
    }

    fn replace_and_mark_text_in_range(
        &mut self,
        _: Option<Range<usize>>,
        text: &str,
        _: Option<Range<usize>>,
        _: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.takes_text() {
            self.composition.mark(text);
            cx.notify();
        }
    }

    fn bounds_for_range(&mut self, _: Range<usize>, element_bounds: Bounds<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<Bounds<Pixels>> {
        Some(self.composing_bounds(element_bounds))
    }

    fn character_index_for_point(&mut self, _: Point<Pixels>, _: &mut Window, _: &mut Context<Self>) -> Option<usize> {
        None
    }

    fn accepts_text_input(&self, _: &mut Window, _: &mut Context<Self>) -> bool {
        self.takes_text()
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

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use agenthub_core::screen::ScreenPatch;
    use gpui::{Modifiers, TestAppContext, VisualTestContext, point};

    use super::*;
    use crate::theme::{Mode, Theme};

    /// A controlled screen that records the input sent to it.
    #[derive(Default)]
    struct RecordingScreen {
        sent: Mutex<Vec<InputEvent>>,
    }

    impl RecordingScreen {
        /// What reached the device since the last call, without pointer events.
        fn typed(&self) -> Vec<InputEvent> {
            let sent = std::mem::take(&mut *self.sent.lock().unwrap());
            sent.into_iter().filter(|event| matches!(event, InputEvent::Key { .. } | InputEvent::Text { .. })).collect()
        }
    }

    impl ScreenSource for RecordingScreen {
        fn size(&self) -> ScreenSize {
            ScreenSize { width: 800, height: 600 }
        }

        fn control(&self) -> bool {
            true
        }

        fn take_changes(&self) -> Vec<ScreenPatch> {
            Vec::new()
        }

        fn presented(&self) {}

        fn input(&self, events: &[InputEvent]) -> agenthub_core::Result<()> {
            self.sent.lock().unwrap().extend_from_slice(events);
            Ok(())
        }

        fn close(&self) {}
    }

    fn text(text: &str) -> InputEvent {
        InputEvent::Text { text: text.into() }
    }

    /// A remote screen window whose keyboard the person gave to the device by clicking the middle of the screen.
    fn controlled(cx: &mut TestAppContext) -> (Entity<RemoteScreenView>, Arc<RecordingScreen>, Point<Pixels>, &mut VisualTestContext) {
        cx.update(|cx| cx.set_global(Theme::new(Mode::Dark)));
        let screen = Arc::new(RecordingScreen::default());
        let source: Arc<dyn ScreenSource> = screen.clone();
        let (view, cx) = cx.add_window_view(|window, cx| {
            let mut view = RemoteScreenView::new("Other".into(), this_platform(), window, cx);
            view.opened(source, cx);
            view
        });
        let window = cx.update(|window, _| window.bounds().size);
        let middle = point(window.width / 2., window.height / 2.);
        cx.simulate_click(middle, Modifiers::default());
        screen.typed();
        (view, screen, middle, cx)
    }

    #[gpui::test]
    fn typed_characters_reach_the_device_once_as_text(cx: &mut TestAppContext) {
        let (_, screen, _, cx) = controlled(cx);
        cx.simulate_input("hé");
        assert_eq!(screen.typed(), vec![text("h"), text("é")]);
    }

    #[gpui::test]
    fn a_shortcut_goes_as_key_presses_and_types_nothing(cx: &mut TestAppContext) {
        let (_, screen, _, cx) = controlled(cx);
        cx.simulate_keystrokes("ctrl-c");
        let control = InputEvent::Key { code: "ControlLeft".into(), down: true };
        assert_eq!(screen.typed(), vec![control, InputEvent::Key { code: "KeyC".into(), down: true }]);
    }

    #[gpui::test]
    fn composed_text_is_sent_once_when_it_is_committed(cx: &mut TestAppContext) {
        let (view, screen, _, cx) = controlled(cx);
        view.update_in(cx, |view, window, cx| {
            view.replace_and_mark_text_in_range(None, "n", None, window, cx);
            view.replace_and_mark_text_in_range(None, "ni", None, window, cx);
        });
        assert_eq!(screen.typed(), Vec::new(), "nothing reaches the device while composing");
        assert_eq!(view.read_with(cx, |view, _| view.composition.marked().map(str::to_owned)), Some("ni".into()));
        view.update_in(cx, |view, window, cx| view.replace_text_in_range(None, "你", window, cx));
        assert_eq!(screen.typed(), vec![text("你")]);
    }

    #[gpui::test]
    fn the_candidate_window_sits_where_the_person_clicked(cx: &mut TestAppContext) {
        let (view, _, middle, cx) = controlled(cx);
        let elsewhere = Bounds { origin: point(px(3.), px(4.)), size: bounds_size(px(10.), px(10.)) };
        let bounds = view.update_in(cx, |view, window, cx| view.bounds_for_range(0..0, elsewhere, window, cx)).unwrap();
        assert_eq!(bounds.origin, middle);
        assert_eq!(bounds.size.height, COMPOSING_HEIGHT);
    }

    #[gpui::test]
    fn text_after_the_keyboard_was_given_back_stays_here(cx: &mut TestAppContext) {
        let (view, screen, _, cx) = controlled(cx);
        view.update(cx, |view, cx| view.give_keyboard_back(cx));
        screen.typed();
        view.update_in(cx, |view, window, cx| view.replace_text_in_range(None, "a", window, cx));
        assert_eq!(screen.typed(), Vec::new());
    }
}
