//! The end-to-end tour (debug builds with `--features window-pictures`): walks the app through the chat against a
//! server set up by e2e/run.mjs and takes pictures on the way. It acts through the handlers the window's controls
//! call, never the real mouse or keyboard, and fails on anything it does not see in time.
//!
//! - `--tour <dir>` runs offscreen on gpui's headless platform with Metal rendering (the Mac): no window, Dock icon or
//!   tray icon appears, and nothing asks for a permission. Pictures are rendered from the window into `<dir>`.
//! - `--tour-on-screen` runs the real app in a real window (a disposable CI machine). For each picture it prints
//!   `tour: picture <name>` and waits for e2e/run.mjs to save a screenshot as `<name>.png` in `--tour-pictures`.
//!
//! The tour asks e2e/run.mjs on stdout to stop and start the server.
//!
//! `--tour-scenario standin-app-key` runs against a stand-in behind a Cloudflare-like browser check: the tour signs
//! in without the app key (`AGENTHUB_APP_KEY`) and must be stopped, then with it, gets a live answer, and shows the
//! chat's notice for a wrong key.

use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    sync::Arc,
    time::{Duration, Instant},
};

use agenthub_core::api::Conversation;
use gpui::{AnyWindowHandle, App, AppContext, AsyncApp, Entity, HeadlessAppContext, Window, px, size};
use gpui_component::Root;

use super::{
    SignIn,
    shell::{Page, Shell},
};
use crate::{
    chat::{
        composer::ComposerEvent,
        library::{self, Library, Loadable, Reach},
        page::ConversationPage,
        prepare::part_key,
        row::TurnState,
        sidebar::ConversationList,
        view::ChatEvent,
    },
    shell::{self, Presence, Session, login::LoginError},
    theme::{self, Mode},
};

const WINDOW: (f32, f32) = (1280.0, 860.0);
/// How long the tour waits for something to show.
const PATIENCE: Duration = Duration::from_secs(30);
/// The client retries a lost connection with growing pauses; coming back may take this long.
const RECONNECT_PATIENCE: Duration = Duration::from_secs(90);
/// How often the tour looks again, and one step of the offscreen clock.
const FRAME: Duration = Duration::from_millis(16);
/// One step of time while resting.
const REST_STEP: Duration = Duration::from_millis(100);
/// Time for the window to draw the latest state before a picture.
const SETTLE: Duration = Duration::from_millis(500);
/// How long a screenshot by e2e/run.mjs may take.
const SCREENSHOT_PATIENCE: Duration = Duration::from_secs(20);
/// An app key the server does not know.
const WRONG_APP_KEY: &str = "not-the-servers-app-key";

/// The server the tour runs against and what it holds.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scenario {
    /// The AgentHub server from the repository, seeded by e2e/run.mjs.
    Repository,
    /// client/ci/standin: its own fixed data, kept in memory only.
    Standin,
    /// The stand-in behind Cloudflare's browser check (`STANDIN_APP_KEY`): signing in through it with the app key.
    StandinAppKey,
}

impl Scenario {
    /// The conversation opened first, with its number of turns.
    fn conversation(self) -> (&'static str, usize) {
        match self {
            Scenario::Repository => ("Release checklist", 3),
            Scenario::Standin | Scenario::StandinAppKey => ("Welcome", 2),
        }
    }

    /// The seeded conversation has tool calls with a long output (the repository's scripted agent only).
    fn has_long_tool_output(self) -> bool {
        self == Scenario::Repository
    }

    /// Text that finds another seeded conversation.
    fn search(self) -> &'static str {
        match self {
            Scenario::Repository => "Pricing",
            Scenario::Standin | Scenario::StandinAppKey => "Long",
        }
    }

    /// The stand-in keeps its data in memory, so restarting it would forget the person's login.
    fn can_restart_server(self) -> bool {
        self == Scenario::Repository
    }
}

/// How pictures are taken.
#[derive(Clone, Debug)]
pub enum Pictures {
    /// Rendered offscreen into this folder.
    Offscreen(PathBuf),
    /// Screenshots e2e/run.mjs saves into this folder.
    OnScreen(PathBuf),
}

#[derive(Clone, Debug)]
pub struct TourOptions {
    pub pictures: Pictures,
    pub mode: Mode,
    pub scenario: Scenario,
    pub data_dir: PathBuf,
    pub sign_in: SignIn,
}

#[derive(Debug, thiserror::Error)]
pub enum TourError {
    #[error("waited {0:?} without seeing {1}")]
    Timeout(Duration, &'static str),
    #[error("taking a picture: {0}")]
    Picture(String),
    #[error("{0}")]
    Io(#[from] std::io::Error),
    #[error("the app did not start: {0}")]
    Start(String),
    #[error("the main window is gone")]
    NoWindow,
    #[error("signing in: {0}")]
    SignIn(#[from] LoginError),
    #[error("{0}")]
    Unexpected(String),
}

impl From<anyhow::Error> for TourError {
    fn from(e: anyhow::Error) -> Self {
        TourError::Picture(format!("{e:#}"))
    }
}

/// The offscreen tour: the app on gpui's headless platform, drawn frame by frame here.
pub fn run_offscreen(options: TourOptions) -> Result<(), TourError> {
    let Pictures::Offscreen(dir) = options.pictures.clone() else {
        return Err(TourError::Start("the offscreen tour renders its own pictures".into()));
    };
    let text_system = gpui_platform::current_platform(true).text_system();
    let mut cx = HeadlessAppContext::with_platform(text_system, Arc::new(()), gpui_platform::current_headless_renderer);
    cx.update(|cx| start_quiet(&options, cx))?;
    let window: AnyWindowHandle = cx
        .open_window(size(px(WINDOW.0), px(WINDOW.1)), |window, cx| {
            let frame = cx.new(|cx| Shell::new(window, cx));
            cx.new(|cx| Root::new(frame, window, cx))
        })?
        .into();
    let camera = Camera::Offscreen(Rc::default());
    let outcome: Rc<RefCell<Option<Result<(), TourError>>>> = Rc::default();
    let (walk_camera, walk_outcome) = (camera.clone(), outcome.clone());
    let async_cx = cx.update(|cx| cx.to_async());
    cx.foreground_executor()
        .spawn(async move {
            let result = walk(options, walk_camera, async_cx).await;
            *walk_outcome.borrow_mut() = Some(result);
        })
        .detach();
    loop {
        draw_frame(&mut cx, window);
        if let Camera::Offscreen(requests) = &camera {
            take_requested_picture(&mut cx, window, requests, &dir)?;
        }
        if let Some(result) = outcome.borrow_mut().take() {
            return result;
        }
    }
}

/// The on-screen tour: started inside the running app (`app::run`), exits the process when done.
pub fn start_on_screen(options: TourOptions, cx: &mut App) {
    let Pictures::OnScreen(dir) = options.pictures.clone() else { return };
    choose_theme(options.mode, cx);
    let async_cx = cx.to_async();
    cx.foreground_executor()
        .spawn(async move {
            let result = walk(options, Camera::OnScreen(dir), async_cx).await;
            finish(result);
        })
        .detach();
}

/// Prints the outcome and ends the process with its exit code.
pub fn finish(result: Result<(), TourError>) -> ! {
    match result {
        Ok(()) => {
            println!("tour: done");
            std::process::exit(0)
        }
        Err(e) => {
            println!("tour: FAILED: {e}");
            std::process::exit(1)
        }
    }
}

/// Sets the theme as the Settings page would, so the window following the system's appearance cannot undo it.
fn choose_theme(mode: Mode, cx: &mut App) {
    let choice = match mode {
        Mode::Light => shell::preferences::ThemeChoice::Light,
        Mode::Dark => shell::preferences::ThemeChoice::Dark,
    };
    shell::update_preferences(cx, |preferences| preferences.theme = choice);
    theme::set_mode(mode, cx);
}

fn mode_suffix(mode: Mode) -> &'static str {
    match mode {
        Mode::Light => "light",
        Mode::Dark => "dark",
    }
}

/// Starts the app as `app::run` does, but quiet (nothing outside its window).
fn start_quiet(options: &TourOptions, cx: &mut App) -> Result<(), TourError> {
    let shell_options = shell::Options { data_dir: Some(options.data_dir.clone()), presence: Presence::Headless, ..Default::default() };
    gpui_component::init(cx);
    crate::chat::view::bind_keys(cx);
    shell::start_with(cx, shell_options).map_err(|e| TourError::Start(e.to_string()))?;
    choose_theme(options.mode, cx);
    cx.observe_global::<Session>(|cx| {
        library::sync_with_session(cx);
    })
    .detach();
    Ok(())
}

fn draw_frame(cx: &mut HeadlessAppContext, window: AnyWindowHandle) {
    cx.run_until_parked();
    cx.advance_clock(FRAME);
    cx.run_until_parked();
    if let Err(e) = cx.update_window(window, |_, window, cx| window.draw(cx).clear(cx)) {
        log::warn!("drawing the tour's window: {e:#}");
    }
    std::thread::sleep(FRAME);
}

fn take_requested_picture(
    cx: &mut HeadlessAppContext,
    window: AnyWindowHandle,
    requests: &Rc<RefCell<PictureRequest>>,
    dir: &std::path::Path,
) -> Result<(), TourError> {
    let Some(name) = requests.borrow_mut().wanted.take() else { return Ok(()) };
    let image = cx.capture_screenshot(window)?;
    let path = dir.join(format!("{name}.png"));
    image.save(&path).map_err(|e| TourError::Picture(format!("saving {}: {e}", path.display())))?;
    println!("saved {}", path.display());
    requests.borrow_mut().taken = Some(name);
    Ok(())
}

#[derive(Default)]
struct PictureRequest {
    wanted: Option<String>,
    taken: Option<String>,
}

/// Takes the tour's pictures.
#[derive(Clone)]
enum Camera {
    /// Asks the offscreen loop, which owns the window's renderer.
    Offscreen(Rc<RefCell<PictureRequest>>),
    /// Asks e2e/run.mjs for a screenshot of the screen.
    OnScreen(PathBuf),
}

impl Camera {
    async fn snap(&self, name: &str, cx: &mut AsyncApp) -> Result<(), TourError> {
        pause(SETTLE, cx).await;
        match self {
            Camera::Offscreen(requests) => {
                requests.borrow_mut().wanted = Some(name.to_owned());
                let started = Instant::now();
                while requests.borrow().taken.as_deref() != Some(name) {
                    if started.elapsed() > SCREENSHOT_PATIENCE {
                        return Err(TourError::Timeout(SCREENSHOT_PATIENCE, "the offscreen picture"));
                    }
                    pause(FRAME, cx).await;
                }
                Ok(())
            }
            Camera::OnScreen(dir) => {
                let path = dir.join(format!("{name}.png"));
                println!("tour: picture {name}");
                let started = Instant::now();
                while !path.exists() {
                    if started.elapsed() > SCREENSHOT_PATIENCE {
                        return Err(TourError::Timeout(SCREENSHOT_PATIENCE, "the screenshot from e2e/run.mjs"));
                    }
                    pause(FRAME, cx).await;
                }
                Ok(())
            }
        }
    }
}

async fn pause(time: Duration, cx: &mut AsyncApp) {
    cx.background_executor().timer(time).await;
}

/// The chat parts of the main window.
#[derive(Clone)]
struct Parts {
    window: AnyWindowHandle,
    shell: Entity<Shell>,
    library: Entity<Library>,
    list: Entity<ConversationList>,
    page: Entity<ConversationPage>,
}

fn parts(cx: &mut App) -> Option<Parts> {
    let (window, root) = cx.windows().into_iter().find_map(|w| Some((w, w.downcast::<Root>()?)))?;
    let shell = root.read(cx).ok()?.view().clone().downcast::<Shell>().ok()?;
    let (library, list, page) = shell.read(cx).chat_parts()?;
    Some(Parts { window, shell, library, list, page })
}

async fn wait(cx: &mut AsyncApp, patience: Duration, what: &'static str, mut seen: impl FnMut(&Parts, &mut App) -> bool) -> Result<(), TourError> {
    let started = Instant::now();
    while started.elapsed() < patience {
        if cx.update(|cx| parts(cx).is_some_and(|p| seen(&p, cx))) {
            return Ok(());
        }
        pause(FRAME, cx).await;
    }
    println!("tour: waited for {what}");
    Err(TourError::Timeout(patience, what))
}

fn in_window(parts: &Parts, cx: &mut AsyncApp, f: impl FnOnce(&mut Window, &mut App)) -> Result<(), TourError> {
    cx.update_window(parts.window, |_, window, cx| f(window, cx)).map_err(|_| TourError::NoWindow)
}

async fn walk(options: TourOptions, camera: Camera, mut cx: AsyncApp) -> Result<(), TourError> {
    let cx = &mut cx;
    let (scenario, suffix) = (options.scenario, mode_suffix(options.mode));
    let snap = |name: &str| format!("chat-{name}-{suffix}");
    let app_key = match scenario {
        Scenario::StandinAppKey => Some(sign_in_past_cloudflare(&options.sign_in, cx).await?),
        Scenario::Repository | Scenario::Standin => {
            sign_in_as(&options.sign_in, None, cx).await?;
            None
        }
    };
    wait(cx, PATIENCE, "the signed-in chat", |_, _| true).await?;
    let parts = cx.update(parts).ok_or(TourError::NoWindow)?;

    let (title, turns) = scenario.conversation();
    let conversation = find_conversation(&parts, title, cx).await?;
    in_window(&parts, cx, |window, cx| parts.page.update(cx, |page, cx| page.open(conversation.clone(), window, cx)))?;
    wait(cx, PATIENCE, "the conversation's turns", move |p, cx| turn_count(p, cx) == turns && is_settled(p, cx)).await?;
    if let Some(key) = app_key {
        live_answer(&parts, &camera, &snap, cx).await?;
        return wrong_app_key_and_back(&parts, &key, &camera, &snap, cx).await;
    }
    camera.snap(&snap("conversation"), cx).await?;

    if scenario.has_long_tool_output() {
        show_long_tool_output(&parts, cx).await?;
        camera.snap(&snap("tool-output"), cx).await?;
    }

    stream_and_stop(&parts, &camera, &snap, cx).await?;
    attach_and_send(&parts, &camera, &snap, cx).await?;
    answer_a_question(&parts, &camera, &snap, cx).await?;
    search(&parts, scenario.search(), &camera, &snap, cx).await?;

    in_window(&parts, cx, |window, cx| parts.shell.update(cx, |shell, cx| shell.show_page(Page::Notifications, window, cx)))?;
    pause(Duration::from_millis(1500), cx).await;
    camera.snap(&snap("notifications"), cx).await?;
    in_window(&parts, cx, |window, cx| parts.shell.update(cx, |shell, cx| shell.show_page(Page::Chats, window, cx)))?;

    if scenario.can_restart_server() {
        offline_and_back(&camera, &snap, cx).await?;
    } else {
        println!("tour: offline and back not run (the server keeps its data in memory)");
    }
    if let Some(idle) = idle_after() {
        println!("tour: idling for {}s", idle.as_secs());
        pause_in_steps(idle, cx).await;
        println!("tour: idle over");
        camera.snap(&snap("after-idle"), cx).await?;
    }
    Ok(())
}

async fn sign_in_as(sign_in: &SignIn, app_key: Option<String>, cx: &mut AsyncApp) -> Result<(), LoginError> {
    let attempt = shell::SignInAttempt {
        server: sign_in.server.clone(),
        username: sign_in.username.clone(),
        password: sign_in.password.clone(),
        app_key,
    };
    cx.update(|cx| shell::sign_in(attempt, cx)).await
}

/// Signs in without the app key, which Cloudflare's check must stop, then with it; returns the key.
async fn sign_in_past_cloudflare(sign_in: &SignIn, cx: &mut AsyncApp) -> Result<String, TourError> {
    let key = std::env::var("AGENTHUB_APP_KEY").map_err(|_| TourError::Start("the app-key scenario needs AGENTHUB_APP_KEY".into()))?;
    match sign_in_as(sign_in, None, cx).await {
        Err(LoginError::CloudflareChallenge { app_key_sent: false }) => println!("tour: stopped by Cloudflare's check without the app key"),
        other => return Err(TourError::Unexpected(format!("signing in without the app key gave {other:?}, not Cloudflare's check"))),
    }
    sign_in_as(sign_in, Some(key.clone()), cx).await?;
    println!("tour: signed in with the app key");
    Ok(key)
}

async fn live_answer(parts: &Parts, camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    let before = cx.update(|cx| turn_count(parts, cx));
    send(parts, "Does the app key let us through? chunks=30 delay=40", cx)?;
    wait(cx, PATIENCE, "a running answer", |p, cx| last_state(p, cx) == Some(TurnState::Running)).await?;
    wait(cx, PATIENCE, "the finished answer", move |p, cx| {
        turn_count(p, cx) == before + 1 && last_state(p, cx) == Some(TurnState::Done)
    })
    .await?;
    camera.snap(&snap("app-key-answered"), cx).await
}

/// Swaps in a key the server does not know, shows the chat's notice, and puts the right key back.
async fn wrong_app_key_and_back(
    parts: &Parts,
    key: &str,
    camera: &Camera,
    snap: &impl Fn(&str) -> String,
    cx: &mut AsyncApp,
) -> Result<(), TourError> {
    let client = cx.update(|cx| parts.library.read(cx).client().clone());
    shell::login::set_app_key(&client, Some(WRONG_APP_KEY)).await?;
    // The device link notices the new key at once; offscreen there is none, so the list asks the server again.
    parts.library.update(cx, |library, cx| library.refresh_projects(cx));
    let stopped = Reach::CloudflareChallenge { app_key_sent: true };
    wait(cx, RECONNECT_PATIENCE, "the notice about the wrong app key", move |p, cx| p.library.read(cx).reach() == stopped).await?;
    camera.snap(&snap("app-key-wrong"), cx).await?;
    shell::login::set_app_key(&client, Some(key)).await?;
    wait(cx, RECONNECT_PATIENCE, "the chat back with the right app key", |p, cx| !p.library.read(cx).is_offline()).await
}

async fn stream_and_stop(parts: &Parts, camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    send(parts, "Summarise the release for the team. chunks=120 delay=50", cx)?;
    wait(cx, PATIENCE, "a running answer", |p, cx| last_state(p, cx) == Some(TurnState::Running)).await?;
    pause(Duration::from_millis(1800), cx).await;
    camera.snap(&snap("streaming"), cx).await?;
    composer_event(parts, ComposerEvent::Stop, cx);
    wait(cx, PATIENCE, "the stopped answer", |p, cx| last_state(p, cx) == Some(TurnState::Cancelled)).await?;
    camera.snap(&snap("stopped"), cx).await
}

async fn attach_and_send(parts: &Parts, camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    let file = std::env::temp_dir().join(format!("Release notes {}.txt", std::process::id()));
    std::fs::write(&file, "Ship on Friday after the last build passes.\n")?;
    composer_event(parts, ComposerEvent::Attach(vec![file]), cx);
    wait(cx, PATIENCE, "the uploaded file in the composer", |p, cx| ready_files(p, cx) == 1).await?;
    camera.snap(&snap("attached"), cx).await?;
    let before = cx.update(|cx| turn_count(parts, cx));
    send(parts, "Read the attached notes. chunks=8 delay=20", cx)?;
    wait(cx, PATIENCE, "the answer about the attached file", move |p, cx| {
        turn_count(p, cx) == before + 1 && last_state(p, cx) == Some(TurnState::Done)
    })
    .await
}

async fn answer_a_question(parts: &Parts, camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    let before = cx.update(|cx| turn_count(parts, cx));
    // Without `chunks=`, which both servers answer with numbered words only.
    send(parts, "Should we ship today? e2e:question", cx)?;
    wait(cx, PATIENCE, "a question to answer", move |p, cx| turn_count(p, cx) == before + 1 && is_answerable(p, cx)).await?;
    camera.snap(&snap("question"), cx).await?;
    let chat = cx.update(|cx| parts.page.read(cx).chat().clone());
    chat.update(cx, |_, cx| cx.emit(ChatEvent::Answer { text: "Yes".into() }));
    wait(cx, PATIENCE, "the answer sent as the next message", move |p, cx| {
        turn_count(p, cx) == before + 2 && last_state(p, cx) == Some(TurnState::Done)
    })
    .await
}

async fn search(parts: &Parts, query: &'static str, camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    in_window(parts, cx, |window, cx| parts.list.update(cx, |list, cx| list.search_for(query, window, cx)))?;
    wait(cx, PATIENCE, "search results", |p, cx| {
        matches!(p.library.read(cx).search(), Some((_, Loadable::Ready(hits))) if !hits.is_empty())
    })
    .await?;
    camera.snap(&snap("search"), cx).await?;
    in_window(parts, cx, |window, cx| parts.list.update(cx, |list, cx| list.search_for("", window, cx)))
}

async fn offline_and_back(camera: &Camera, snap: &impl Fn(&str) -> String, cx: &mut AsyncApp) -> Result<(), TourError> {
    println!("tour: stop the server");
    wait(cx, PATIENCE, "the offline notice", |p, cx| p.library.read(cx).is_offline()).await?;
    camera.snap(&snap("offline"), cx).await?;
    println!("tour: start the server");
    wait(cx, RECONNECT_PATIENCE, "the connection back", |p, cx| !p.library.read(cx).is_offline()).await?;
    camera.snap(&snap("online-again"), cx).await
}

/// Leaves the app alone for `time`, for e2e/run.mjs to watch its load and the server's requests.
async fn pause_in_steps(time: Duration, cx: &mut AsyncApp) {
    let started = Instant::now();
    while started.elapsed() < time {
        pause(REST_STEP, cx).await;
    }
}

/// `AGENTHUB_TOUR_IDLE_SECONDS`: how long the tour leaves the app alone at its end.
fn idle_after() -> Option<Duration> {
    let seconds = std::env::var("AGENTHUB_TOUR_IDLE_SECONDS").ok()?.parse().ok()?;
    Some(Duration::from_secs(seconds))
}

async fn find_conversation(parts: &Parts, title: &'static str, cx: &mut AsyncApp) -> Result<Conversation, TourError> {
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
    wait(cx, PATIENCE, "the seeded conversation in the list", move |_, cx| lookup(cx).is_some()).await?;
    cx.update(|cx| find(cx)).ok_or(TourError::Timeout(PATIENCE, "the seeded conversation in the list"))
}

/// Opens the folded tool calls of the second turn, then its build step, and asks for its whole output.
async fn show_long_tool_output(parts: &Parts, cx: &mut AsyncApp) -> Result<(), TourError> {
    let chat = cx.update(|cx| parts.page.read(cx).chat().clone());
    let turn = cx.update(|cx| chat.read(cx).turn_id(1)).ok_or(TourError::Timeout(PATIENCE, "the tool turn"))?;
    let group = part_key(&turn, "tool-ls");
    chat.update(cx, |chat, cx| {
        chat.scroll_to_turn(1);
        cx.emit(ChatEvent::ToggleFold { turn: turn.clone(), group });
    });
    pause(Duration::from_millis(300), cx).await;
    chat.update(cx, |_, cx| cx.emit(ChatEvent::ToggleStep { turn: turn.clone(), part: "tool-build".into() }));
    pause(Duration::from_millis(300), cx).await;
    chat.update(cx, |_, cx| cx.emit(ChatEvent::ShowAll { turn: turn.clone(), part: "tool-build".into() }));
    let (shown, watched) = (turn.clone(), chat.clone());
    wait(cx, PATIENCE, "the whole tool output", move |_, cx| watched.read(cx).shows_whole_output(&shown)).await?;
    chat.update(cx, |chat, _| chat.scroll_to_turn(1));
    Ok(())
}

fn send(parts: &Parts, text: &str, cx: &mut AsyncApp) -> Result<(), TourError> {
    let composer = cx.update(|cx| parts.page.read(cx).composer().clone());
    in_window(parts, cx, |window, cx| composer.update(cx, |composer, cx| composer.set_text(text, window, cx)))?;
    composer.update(cx, |composer, cx| composer.press_send(cx));
    Ok(())
}

fn composer_event(parts: &Parts, event: ComposerEvent, cx: &mut AsyncApp) {
    let composer = cx.update(|cx| parts.page.read(cx).composer().clone());
    composer.update(cx, |_, cx| cx.emit(event));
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
