//! `--tour <dir> --tour-theme light|dark` (debug builds with `--features window-pictures`): walks the running app
//! through the chat against a real server, as e2e/run.mjs sets it up, and saves pictures of its own window on the
//! way. It acts through the same handlers the window's controls call (never the real mouse or keyboard) and fails
//! with exit code 1 on anything it does not see in time. Asks e2e/run.mjs on stdout to stop and start the server.

use std::{path::PathBuf, time::Duration};

use agenthub_core::{ConnectionState, api::Conversation};
use gpui::{App, AsyncApp, Entity, Window};

use super::{MainWindow, shell::Shell};
use crate::{
    chat::{
        composer::ComposerEvent,
        library::{Library, Loadable},
        page::ConversationPage,
        row::TurnState,
        view::ChatEvent,
    },
    pictures::{PictureError, Pictures},
    theme::{self, Mode},
};

/// How long the tour waits for something to show.
const PATIENCE: Duration = Duration::from_secs(30);
/// The client retries a lost connection with growing pauses; coming back may take this long.
const RECONNECT_PATIENCE: Duration = Duration::from_secs(90);
const POLL: Duration = Duration::from_millis(100);
/// Frames to draw before a picture, so the window shows the latest state.
const SETTLE: Duration = Duration::from_millis(600);

#[derive(Clone, Debug)]
pub struct TourOptions {
    pub dir: PathBuf,
    pub mode: Mode,
}

#[derive(Debug, thiserror::Error)]
enum TourError {
    #[error("waited {0:?} without seeing {1}")]
    Timeout(Duration, &'static str),
    #[error(transparent)]
    Picture(#[from] PictureError),
    #[error("the main window is gone")]
    NoWindow,
}

pub fn start(options: TourOptions, cx: &mut App) {
    cx.spawn(async move |cx| {
        let result = walk(&options, cx).await;
        match result {
            Ok(()) => {
                println!("tour: done");
                std::process::exit(0);
            }
            Err(e) => {
                println!("tour: FAILED: {e}");
                std::process::exit(1);
            }
        }
    })
    .detach();
}

/// The chat parts of the main window.
#[derive(Clone)]
struct Parts {
    library: Entity<Library>,
    page: Entity<ConversationPage>,
}

async fn walk(options: &TourOptions, cx: &mut AsyncApp) -> Result<(), TourError> {
    cx.update(|cx| theme::set_mode(options.mode, cx));
    let pictures = Pictures::into_dir(options.dir.clone());
    let suffix = match options.mode {
        Mode::Light => "light",
        Mode::Dark => "dark",
    };
    let snap = |name: &str| format!("chat-{name}-{suffix}");

    wait(cx, PATIENCE, "the signed-in chat", |cx| parts(cx).is_some()).await?;
    let parts = cx.update(parts).ok_or(TourError::NoWindow)?;
    let conversation = find_conversation(&parts, "Release checklist", cx).await?;
    in_window(cx, |window, cx| parts.page.update(cx, |page, cx| page.open(conversation.clone(), window, cx)))?;
    wait(cx, PATIENCE, "the conversation's three turns", |cx| turn_count(&parts, cx) == 3 && is_settled(&parts, cx)).await?;
    save(&pictures, &snap("conversation"), cx).await?;

    show_long_tool_output(&parts, cx).await?;
    save(&pictures, &snap("tool-output"), cx).await?;

    send(&parts, "Summarise the release for the team. chunks=120 delay=50", cx)?;
    wait(cx, PATIENCE, "a running answer", |cx| last_state(&parts, cx) == Some(TurnState::Running)).await?;
    cx.background_executor().timer(Duration::from_millis(1800)).await;
    save(&pictures, &snap("streaming"), cx).await?;
    composer_event(&parts, ComposerEvent::Stop, cx)?;
    wait(cx, PATIENCE, "the stopped answer", |cx| last_state(&parts, cx) == Some(TurnState::Cancelled)).await?;
    save(&pictures, &snap("stopped"), cx).await?;

    let file = std::env::temp_dir().join(format!("Release notes {}.txt", std::process::id()));
    std::fs::write(&file, "Ship on Friday after the last build passes.\n").map_err(|e| PictureError::Write { path: file.clone(), message: e.to_string() })?;
    composer_event(&parts, ComposerEvent::Attach(vec![file]), cx)?;
    wait(cx, PATIENCE, "the uploaded file in the composer", |cx| ready_files(&parts, cx) == 1).await?;
    save(&pictures, &snap("attached"), cx).await?;
    let before = cx.update(|cx| turn_count(&parts, cx));
    send(&parts, "Read the attached notes. chunks=8 delay=20", cx)?;
    wait(cx, PATIENCE, "the answer about the attached file", |cx| turn_count(&parts, cx) == before + 1 && last_state(&parts, cx) == Some(TurnState::Done)).await?;

    send(&parts, "Should we ship today? e2e:question chunks=6 delay=20", cx)?;
    wait(cx, PATIENCE, "a question to answer", |cx| turn_count(&parts, cx) == before + 2 && is_answerable(&parts, cx)).await?;
    save(&pictures, &snap("question"), cx).await?;
    let chat = cx.update(|cx| parts.page.read(cx).chat().clone());
    cx.update(|cx| chat.update(cx, |_, cx| cx.emit(ChatEvent::Answer { text: "Yes".into() })));
    wait(cx, PATIENCE, "the answer sent as the next message", |cx| turn_count(&parts, cx) == before + 3 && last_state(&parts, cx) == Some(TurnState::Done)).await?;

    cx.update(|cx| parts.library.update(cx, |library, cx| library.set_search("Pricing".into(), cx)));
    wait(cx, PATIENCE, "search results", |cx| matches!(parts.library.read(cx).search(), Some((_, Loadable::Ready(hits))) if !hits.is_empty())).await?;
    save(&pictures, &snap("search"), cx).await?;
    cx.update(|cx| parts.library.update(cx, |library, cx| library.set_search("".into(), cx)));

    println!("tour: stop the server");
    wait(cx, PATIENCE, "the offline notice", |cx| parts.library.read(cx).is_offline()).await?;
    save(&pictures, &snap("offline"), cx).await?;
    println!("tour: start the server");
    wait(cx, RECONNECT_PATIENCE, "the connection back", |cx| *parts.library.read(cx).connection() == ConnectionState::Online).await?;
    save(&pictures, &snap("online-again"), cx).await?;
    Ok(())
}

fn parts(cx: &mut App) -> Option<Parts> {
    let window = cx.try_global::<MainWindow>()?.0;
    let root = window.read(cx).ok()?.view().clone().downcast::<Shell>().ok()?;
    let (library, page) = root.read(cx).chat_parts()?;
    Some(Parts { library, page })
}

fn in_window(cx: &mut AsyncApp, f: impl FnOnce(&mut Window, &mut App)) -> Result<(), TourError> {
    cx.update(|cx| {
        let window = cx.try_global::<MainWindow>().map(|w| w.0).ok_or(TourError::NoWindow)?;
        window.update(cx, |_, window, cx| f(window, cx)).map_err(|_| TourError::NoWindow)
    })
}

async fn wait(cx: &mut AsyncApp, patience: Duration, what: &'static str, mut seen: impl FnMut(&mut App) -> bool) -> Result<(), TourError> {
    let started = std::time::Instant::now();
    while started.elapsed() < patience {
        if cx.update(&mut seen) {
            return Ok(());
        }
        cx.background_executor().timer(POLL).await;
    }
    Err(TourError::Timeout(patience, what))
}

async fn save(pictures: &Pictures, name: &str, cx: &mut AsyncApp) -> Result<(), TourError> {
    in_window(cx, |window, _| window.refresh())?;
    cx.background_executor().timer(SETTLE).await;
    let mut saved = Ok(());
    in_window(cx, |window, _| saved = pictures.save(window, name))?;
    Ok(saved?)
}

async fn find_conversation(parts: &Parts, title: &str, cx: &mut AsyncApp) -> Result<Conversation, TourError> {
    let mut found = None;
    wait(cx, PATIENCE, "the seeded conversation in the list", |cx| {
        let library = parts.library.read(cx);
        let Loadable::Ready(projects) = library.projects() else { return false };
        found = projects.iter().find_map(|p| match library.conversations(&p.id) {
            Some(Loadable::Ready(list)) => list.iter().find(|c| c.title == title).cloned(),
            _ => None,
        });
        found.is_some()
    })
    .await?;
    found.ok_or(TourError::Timeout(PATIENCE, "the seeded conversation in the list"))
}

/// Opens the build step of the second turn and asks for its whole output.
async fn show_long_tool_output(parts: &Parts, cx: &mut AsyncApp) -> Result<(), TourError> {
    let chat = cx.update(|cx| parts.page.read(cx).chat().clone());
    let turn = cx.update(|cx| chat.read(cx).turn_id(1)).ok_or(TourError::Timeout(PATIENCE, "the tool turn"))?;
    cx.update(|cx| {
        chat.update(cx, |chat, cx| {
            chat.scroll_to_turn(1);
            cx.emit(ChatEvent::ToggleFold { turn: turn.clone(), group: crate::chat::prepare::part_key(&turn, "tool-ls") });
            cx.emit(ChatEvent::ToggleStep { turn: turn.clone(), part: "tool-build".into() });
            cx.emit(ChatEvent::ShowAll { turn: turn.clone(), part: "tool-build".into() });
        })
    });
    wait(cx, PATIENCE, "the whole tool output", |cx| chat.read(cx).shows_whole_output(&turn)).await?;
    cx.update(|cx| chat.update(cx, |chat, _| chat.scroll_to_turn(1)));
    Ok(())
}

fn send(parts: &Parts, text: &str, cx: &mut AsyncApp) -> Result<(), TourError> {
    let composer = cx.update(|cx| parts.page.read(cx).composer().clone());
    in_window(cx, |window, cx| composer.update(cx, |composer, cx| composer.set_text(text, window, cx)))?;
    cx.update(|cx| composer.update(cx, |composer, cx| composer.press_send(cx)));
    Ok(())
}

fn composer_event(parts: &Parts, event: ComposerEvent, cx: &mut AsyncApp) -> Result<(), TourError> {
    let composer = cx.update(|cx| parts.page.read(cx).composer().clone());
    cx.update(|cx| composer.update(cx, |_, cx| cx.emit(event)));
    Ok(())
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
