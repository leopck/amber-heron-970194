//! `--tour <dir> --tour-theme light|dark --data-dir <dir> --sign-in <server> <user>` (debug builds with
//! `--features window-pictures`): walks the app through the chat against a real server, as e2e/run.mjs sets it up,
//! and saves pictures of its window on the way. Everything runs on gpui's headless platform with Metal rendering
//! offscreen: no window, Dock icon or tray icon appears and nothing asks for a permission. The tour acts through the
//! handlers the window's controls call and fails on anything it does not see in time. It asks e2e/run.mjs on stdout
//! to stop and start the server.

use std::{
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use agenthub_core::api::Conversation;
use gpui::{App, AppContext, Entity, HeadlessAppContext, Window, WindowHandle, px, size};
use gpui_component::Root;

use super::{
    SignIn,
    shell::{Page, Shell},
};
use crate::{
    chat::{
        composer::ComposerEvent,
        library::{self, Library, Loadable},
        page::ConversationPage,
        prepare::part_key,
        sidebar::ConversationList,
        row::TurnState,
        view::ChatEvent,
    },
    shell::{self, Presence, Session},
    theme::{self, Mode},
};

const WINDOW: (f32, f32) = (1280.0, 860.0);
/// How long the tour waits for something to show.
const PATIENCE: Duration = Duration::from_secs(30);
/// The client retries a lost connection with growing pauses; coming back may take this long.
const RECONNECT_PATIENCE: Duration = Duration::from_secs(90);
/// One step of the simulated clock and of real time between frames.
const FRAME: Duration = Duration::from_millis(16);
/// One step of time while resting.
const REST_STEP: Duration = Duration::from_millis(100);
/// Frames drawn before a picture, so pictures and their layout have settled.
const SETTLE_FRAMES: usize = 20;

#[derive(Clone, Debug)]
pub struct TourOptions {
    pub pictures: PathBuf,
    pub mode: Mode,
    pub data_dir: PathBuf,
    pub sign_in: SignIn,
}

#[derive(Debug, thiserror::Error)]
pub enum TourError {
    #[error("waited {0:?} without seeing {1}")]
    Timeout(Duration, &'static str),
    #[error("offscreen rendering: {0}")]
    Render(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the app did not start: {0}")]
    Start(String),
}

impl From<anyhow::Error> for TourError {
    fn from(e: anyhow::Error) -> Self {
        TourError::Render(format!("{e:#}"))
    }
}

pub fn run(options: TourOptions) -> Result<(), TourError> {
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), gpui_platform::current_headless_renderer);
    let window = start(&mut cx, &options)?;
    let suffix = match options.mode {
        Mode::Light => "light",
        Mode::Dark => "dark",
    };
    let mut tour = Tour { cx, window, pictures: options.pictures.clone(), suffix };
    tour.walk()
}

/// Starts the app as `app::run` does, but quiet (nothing outside its window), signs in and opens the main window.
fn start(cx: &mut HeadlessAppContext, options: &TourOptions) -> Result<WindowHandle<Root>, TourError> {
    let sign_in = options.sign_in.clone();
    let shell_options = shell::Options { data_dir: Some(options.data_dir.clone()), presence: Presence::Headless, ..Default::default() };
    cx.update(|cx| {
        gpui_component::init(cx);
        theme::set_mode(options.mode, cx);
        crate::chat::view::bind_keys(cx);
        shell::start_with(cx, shell_options).map_err(|e| TourError::Start(e.to_string()))?;
        theme::set_mode(options.mode, cx);
        cx.observe_global::<Session>(|cx| {
            library::sync_with_session(cx);
        })
        .detach();
        shell::sign_in(sign_in.server, sign_in.username, sign_in.password, cx).detach();
        Ok::<_, TourError>(())
    })?;
    let window = cx.open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
        let frame = cx.new(|cx| Shell::new(window, cx));
        cx.new(|cx| Root::new(frame, window, cx))
    })?;
    Ok(window)
}

/// The chat parts of the main window.
#[derive(Clone)]
struct Parts {
    library: Entity<Library>,
    list: Entity<ConversationList>,
    page: Entity<ConversationPage>,
}

struct Tour {
    cx: HeadlessAppContext,
    window: WindowHandle<Root>,
    pictures: PathBuf,
    suffix: &'static str,
}

impl Tour {
    fn walk(&mut self) -> Result<(), TourError> {
        self.wait(PATIENCE, "the signed-in chat", |_, cx| parts(cx).is_some())?;
        let parts = self.parts()?;
        let conversation = self.find_conversation(&parts, "Release checklist")?;
        self.in_window(|window, cx| parts.page.update(cx, |page, cx| page.open(conversation.clone(), window, cx)))?;
        self.wait(PATIENCE, "the conversation's three turns", |p, cx| turn_count(p, cx) == 3 && is_settled(p, cx))?;
        self.snap("conversation")?;

        self.show_long_tool_output(&parts)?;
        self.snap("tool-output")?;

        self.send(&parts, "Summarise the release for the team. chunks=120 delay=50")?;
        self.wait(PATIENCE, "a running answer", |p, cx| last_state(p, cx) == Some(TurnState::Running))?;
        self.idle(Duration::from_millis(1800));
        self.snap("streaming")?;
        self.composer_event(&parts, ComposerEvent::Stop);
        self.wait(PATIENCE, "the stopped answer", |p, cx| last_state(p, cx) == Some(TurnState::Cancelled))?;
        self.snap("stopped")?;

        let file = std::env::temp_dir().join(format!("Release notes {}.txt", std::process::id()));
        std::fs::write(&file, "Ship on Friday after the last build passes.\n")?;
        self.composer_event(&parts, ComposerEvent::Attach(vec![file]));
        self.wait(PATIENCE, "the uploaded file in the composer", |p, cx| ready_files(p, cx) == 1)?;
        self.snap("attached")?;
        let before = self.cx.update(|cx| turn_count(&parts, cx));
        self.send(&parts, "Read the attached notes. chunks=8 delay=20")?;
        self.wait(PATIENCE, "the answer about the attached file", move |p, cx| {
            turn_count(p, cx) == before + 1 && last_state(p, cx) == Some(TurnState::Done)
        })?;

        self.send(&parts, "Should we ship today? e2e:question chunks=6 delay=20")?;
        self.wait(PATIENCE, "a question to answer", move |p, cx| turn_count(p, cx) == before + 2 && is_answerable(p, cx))?;
        self.snap("question")?;
        let chat = self.cx.update(|cx| parts.page.read(cx).chat().clone());
        self.cx.update(|cx| chat.update(cx, |_, cx| cx.emit(ChatEvent::Answer { text: "Yes".into() })));
        self.wait(PATIENCE, "the answer sent as the next message", move |p, cx| {
            turn_count(p, cx) == before + 3 && last_state(p, cx) == Some(TurnState::Done)
        })?;

        self.in_window(|window, cx| parts.list.update(cx, |list, cx| list.search_for("Pricing", window, cx)))?;
        self.wait(PATIENCE, "search results", |p, cx| {
            matches!(p.library.read(cx).search(), Some((_, Loadable::Ready(hits))) if !hits.is_empty())
        })?;
        self.snap("search")?;
        self.in_window(|window, cx| parts.list.update(cx, |list, cx| list.search_for("", window, cx)))?;

        self.show_page(Page::Notifications)?;
        self.idle(Duration::from_millis(1500));
        self.snap("notifications")?;
        self.show_page(Page::Chats)?;

        println!("tour: stop the server");
        self.wait(PATIENCE, "the offline notice", |p, cx| p.library.read(cx).is_offline())?;
        self.snap("offline")?;
        println!("tour: start the server");
        self.wait(RECONNECT_PATIENCE, "the connection back", |p, cx| !p.library.read(cx).is_offline())?;
        self.snap("online-again")?;
        if let Some(idle) = idle_after() {
            println!("tour: idling for {}s", idle.as_secs());
            self.rest(idle);
            println!("tour: idle over");
            self.snap("after-idle")?;
        }
        Ok(())
    }

    /// Runs what is due, moves the clock one frame and draws the window.
    fn frame(&mut self) {
        self.cx.run_until_parked();
        self.cx.advance_clock(FRAME);
        self.cx.run_until_parked();
        if let Err(e) = self.cx.update_window(self.window.into(), |_, window, cx| window.draw(cx).clear(cx)) {
            log::warn!("drawing the tour's window: {e:#}");
        }
        std::thread::sleep(FRAME);
    }

    /// Lets the app run its tasks for `time` without drawing, as a window nobody looks at.
    fn rest(&mut self, time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time {
            self.cx.run_until_parked();
            self.cx.advance_clock(REST_STEP);
            self.cx.run_until_parked();
            std::thread::sleep(REST_STEP);
        }
    }

    fn idle(&mut self, time: Duration) {
        let started = Instant::now();
        while started.elapsed() < time {
            self.frame();
        }
    }

    fn parts(&mut self) -> Result<Parts, TourError> {
        self.cx.update(parts).ok_or(TourError::Timeout(PATIENCE, "the signed-in chat"))
    }

    fn wait(&mut self, patience: Duration, what: &'static str, mut seen: impl FnMut(&Parts, &mut App) -> bool) -> Result<(), TourError> {
        let started = Instant::now();
        while started.elapsed() < patience {
            self.frame();
            if self.cx.update(|cx| parts(cx).is_some_and(|p| seen(&p, cx))) {
                return Ok(());
            }
        }
        println!("tour: waited for {what}");
        Err(TourError::Timeout(patience, what))
    }

    fn show_page(&mut self, page: Page) -> Result<(), TourError> {
        self.cx.update_window(self.window.into(), |root, window, cx| {
            if let Ok(frame) = root.downcast::<Root>().map(|r| r.read(cx).view().clone()).and_then(|v| v.downcast::<Shell>()) {
                frame.update(cx, |frame, cx| frame.show_page(page, window, cx));
            }
        })?;
        Ok(())
    }

    fn in_window(&mut self, f: impl FnOnce(&mut Window, &mut App)) -> Result<(), TourError> {
        self.cx.update_window(self.window.into(), |_, window, cx| f(window, cx))?;
        Ok(())
    }

    /// Saves the window as `chat-<name>-<theme>.png` in the pictures folder.
    fn snap(&mut self, name: &str) -> Result<(), TourError> {
        for _ in 0..SETTLE_FRAMES {
            self.frame();
        }
        let image = self.cx.capture_screenshot(self.window.into())?;
        let path = self.pictures.join(format!("chat-{name}-{}.png", self.suffix));
        image.save(&path).map_err(|e| TourError::Render(format!("saving {}: {e}", path.display())))?;
        println!("saved {}", path.display());
        Ok(())
    }

    fn find_conversation(&mut self, parts: &Parts, title: &'static str) -> Result<Conversation, TourError> {
        let library = parts.library.clone();
        let find = move |cx: &App| {
            let library = library.read(cx);
            let Loadable::Ready(projects) = library.projects() else { return None };
            projects.iter().find_map(|p| match library.conversations(&p.id) {
                Some(Loadable::Ready(list)) => list.iter().find(|c| c.title == title).cloned(),
                _ => None,
            })
        };
        let lookup = find.clone();
        self.wait(PATIENCE, "the seeded conversation in the list", move |_, cx| lookup(cx).is_some())?;
        self.cx.update(|cx| find(cx)).ok_or(TourError::Timeout(PATIENCE, "the seeded conversation in the list"))
    }

    /// Opens the folded tool calls of the second turn, then its build step, and asks for its whole output.
    fn show_long_tool_output(&mut self, parts: &Parts) -> Result<(), TourError> {
        let chat = self.cx.update(|cx| parts.page.read(cx).chat().clone());
        let turn = self.cx.update(|cx| chat.read(cx).turn_id(1)).ok_or(TourError::Timeout(PATIENCE, "the tool turn"))?;
        let group = part_key(&turn, "tool-ls");
        self.cx.update(|cx| {
            chat.update(cx, |chat, cx| {
                chat.scroll_to_turn(1);
                cx.emit(ChatEvent::ToggleFold { turn: turn.clone(), group });
            })
        });
        self.idle(Duration::from_millis(300));
        self.cx.update(|cx| chat.update(cx, |_, cx| cx.emit(ChatEvent::ToggleStep { turn: turn.clone(), part: "tool-build".into() })));
        self.idle(Duration::from_millis(300));
        self.cx.update(|cx| chat.update(cx, |_, cx| cx.emit(ChatEvent::ShowAll { turn: turn.clone(), part: "tool-build".into() })));
        let shown = turn.clone();
        self.wait(PATIENCE, "the whole tool output", move |_, cx| chat.read(cx).shows_whole_output(&shown))?;
        let chat = self.cx.update(|cx| parts.page.read(cx).chat().clone());
        self.cx.update(|cx| chat.update(cx, |chat, _| chat.scroll_to_turn(1)));
        Ok(())
    }

    fn send(&mut self, parts: &Parts, text: &str) -> Result<(), TourError> {
        let composer = self.cx.update(|cx| parts.page.read(cx).composer().clone());
        self.in_window(|window, cx| composer.update(cx, |composer, cx| composer.set_text(text, window, cx)))?;
        self.frame();
        self.cx.update(|cx| composer.update(cx, |composer, cx| composer.press_send(cx)));
        Ok(())
    }

    fn composer_event(&mut self, parts: &Parts, event: ComposerEvent) {
        let composer = self.cx.update(|cx| parts.page.read(cx).composer().clone());
        self.cx.update(|cx| composer.update(cx, |_, cx| cx.emit(event)));
    }
}

/// `AGENTHUB_TOUR_IDLE_SECONDS`: how long the tour leaves the app alone at its end, for e2e/run.mjs to watch its
/// load and the server's requests.
fn idle_after() -> Option<Duration> {
    let seconds = std::env::var("AGENTHUB_TOUR_IDLE_SECONDS").ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

fn parts(cx: &mut App) -> Option<Parts> {
    let root = cx.windows().into_iter().find_map(|w| w.downcast::<Root>())?;
    let frame = root.read(cx).ok()?.view().clone().downcast::<Shell>().ok()?;
    let (library, list, page) = frame.read(cx).chat_parts()?;
    Some(Parts { library, list, page })
}

fn turn_count(parts: &Parts, cx: &App) -> usize {
    parts.page.read(cx).chat().read(cx).turn_count()
}

fn is_settled(parts: &Parts, cx: &App) -> bool {
    parts.page.read(cx).chat().read(cx).is_settled()
}

fn last_state(parts: &Parts, cx: &App) -> Option<TurnState> {
    parts.page.read(cx).model().read(cx).last_turn(cx).map(|(_, s)| s)
}

fn is_answerable(parts: &Parts, cx: &App) -> bool {
    parts.page.read(cx).chat().read(cx).has_answerable_question()
}

fn ready_files(parts: &Parts, cx: &App) -> usize {
    parts.page.read(cx).composer().read(cx).ready_count()
}
