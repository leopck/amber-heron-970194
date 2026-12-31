//! The main area of the Chats page, after web/src/pages/Chat.jsx: the open conversation's header (title to rename,
//! delete), its turns, notices for being offline, errors and interrupted answers, and the composer. What the reader
//! and the composer ask for is done here through the signed-in client.

use std::{
    path::{Path, PathBuf},
    sync::Arc,
};

use agenthub_core::{
    Client, ConversationChange,
    api::{AccountChoice, Conversation, Turn},
};
use gpui::{
    AnyElement, AppContext, Context, Entity, FontWeight, InteractiveElement, IntoElement, ParentElement, PromptLevel,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Task, Window, div, prelude::FluentBuilder,
    px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::{
    composer::{Composer, ComposerEvent, ComposerStatus, MAX_FILES},
    library::{Library, LibraryEvent},
    model::{ConversationModel, IndexStatus},
    row::TurnState,
    source::ClientTurns,
    view::{ChatEvent, ChatView},
};
use crate::{
    images::{ClientImages, ImageStore, PICTURE_BUDGET_BYTES},
    theme::{Theme, size, theme},
};

/// What the page shows.
#[derive(Clone, Debug)]
pub enum Opened {
    Nothing,
    /// A conversation not created yet: it is made on the first message or file.
    New { project: String },
    Conversation(Conversation),
}

/// A message about something that went wrong or finished, shown until dismissed or replaced.
#[derive(Clone, Debug)]
struct Notice {
    text: SharedString,
    error: bool,
}

pub struct ConversationPage {
    library: Entity<Library>,
    client: Client,
    opened: Opened,
    chat: Entity<ChatView>,
    model: Entity<ConversationModel>,
    composer: Entity<Composer>,
    renaming: Option<(Entity<InputState>, Subscription)>,
    notice: Option<Notice>,
    sending: bool,
    _subscriptions: Vec<Subscription>,
}

impl ConversationPage {
    pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let client = library.read(cx).client().clone();
        let images = cx.new(|_| ImageStore::new(Arc::new(ClientImages(client.clone())), PICTURE_BUDGET_BYTES));
        let chat = cx.new(|cx| ChatView::new(images, cx));
        let model = cx.new(|cx| ConversationModel::new(chat.clone(), cx));
        let composer = cx.new(|cx| Composer::new(library.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&chat, window, |this, _, event: &ChatEvent, window, cx| this.chat_event(event, window, cx)),
            cx.subscribe_in(&composer, window, |this, _, event: &ComposerEvent, window, cx| this.composer_event(event, window, cx)),
            cx.subscribe(&library, |this, _, event: &LibraryEvent, cx| this.library_event(event, cx)),
            cx.observe(&library, |this, _, cx| this.status_changed(cx)),
            cx.observe(&model, |this, _, cx| this.status_changed(cx)),
        ];
        Self {
            library,
            client,
            opened: Opened::Nothing,
            chat,
            model,
            composer,
            renaming: None,
            notice: None,
            sending: false,
            _subscriptions: subscriptions,
        }
    }

    pub fn opened(&self) -> &Opened {
        &self.opened
    }

    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn chat(&self) -> &Entity<ChatView> {
        &self.chat
    }

    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn composer(&self) -> &Entity<Composer> {
        &self.composer
    }

    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn model(&self) -> &Entity<ConversationModel> {
        &self.model
    }

    pub fn open(&mut self, conversation: Conversation, window: &mut Window, cx: &mut Context<Self>) {
        if matches!(&self.opened, Opened::Conversation(c) if c.id == conversation.id) {
            return;
        }
        self.leave(window, cx);
        let source = Arc::new(ClientTurns { client: self.client.clone(), conversation: conversation.id.clone() });
        self.model.update(cx, |model, cx| model.open(source, cx));
        let project = SharedString::from(conversation.project_id.clone());
        let server = self.client.server();
        self.chat.update(cx, |chat, _| chat.set_link_base(server, Some(project)));
        self.library.update(cx, |library, cx| library.reveal_project(&conversation.project_id, cx));
        self.follow_live(&conversation.id, cx);
        self.load_draft(&conversation.id, window, cx);
        self.opened = Opened::Conversation(conversation);
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    /// Opens the conversation with this id, finding it among the person's projects first.
    pub fn open_by_id(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let locate = self.library.update(cx, |library, cx| library.locate(id, cx));
        cx.spawn_in(window, async move |this, cx| {
            let found = locate.await;
            this.update_in(cx, |this, window, cx| match found {
                Ok(Some(conversation)) => this.open(conversation, window, cx),
                Ok(None) => this.show_error("That conversation no longer exists.", cx),
                Err(e) => this.show_error(format!("The conversation could not be found: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Starts a new conversation in `project`; it is created with the first message or file.
    pub fn start_new(&mut self, project: String, window: &mut Window, cx: &mut Context<Self>) {
        self.leave(window, cx);
        self.model.update(cx, |model, cx| model.close(cx));
        self.composer.update(cx, |composer, cx| {
            composer.set_files(Vec::new(), cx);
            composer.set_text("", window, cx);
            composer.focus(window, cx);
        });
        self.opened = Opened::New { project };
        cx.notify();
    }

    /// Keeps the composer's text as the draft of the conversation being left.
    fn leave(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.renaming = None;
        self.notice = None;
        if let Opened::Conversation(c) = &self.opened {
            let text = self.composer.read(cx).text(cx);
            let id = c.id.clone();
            self.library.update(cx, |library, _| library.set_draft(id, text));
        }
        self.composer.update(cx, |composer, cx| composer.set_text("", window, cx));
    }

    fn load_draft(&mut self, conversation: &str, window: &mut Window, cx: &mut Context<Self>) {
        let text = self.library.read(cx).draft(conversation).cloned().unwrap_or_default();
        self.composer.update(cx, |composer, cx| {
            composer.set_text(&text, window, cx);
            composer.set_files(Vec::new(), cx);
        });
        let (client, conversation) = (self.client.clone(), conversation.to_owned());
        cx.spawn(async move |this, cx| {
            let files = client.draft_attachments(&conversation).await;
            this.update(cx, |this, cx| match files {
                Ok(files) if this.is_open(&conversation) => this.composer.update(cx, |c, cx| c.set_files(files, cx)),
                Ok(_) => {}
                Err(e) => log::info!("draft files of {conversation} could not be listed: {e}"),
            })
            .ok();
        })
        .detach();
    }

    /// Asks the server for the newest turns and to follow the running ones live.
    fn follow_live(&self, conversation: &str, cx: &mut Context<Self>) {
        let (client, conversation) = (self.client.clone(), conversation.to_owned());
        cx.background_spawn(async move {
            if let Err(e) = client.open_conversation(&conversation).await {
                log::info!("conversation {conversation} is shown from this computer's copy: {e}");
            }
        })
        .detach();
    }

    fn is_open(&self, conversation: &str) -> bool {
        matches!(&self.opened, Opened::Conversation(c) if c.id == conversation)
    }

    fn open_id(&self) -> Option<&str> {
        match &self.opened {
            Opened::Conversation(c) => Some(&c.id),
            _ => None,
        }
    }

    fn project_id(&self) -> Option<&str> {
        match &self.opened {
            Opened::Conversation(c) => Some(&c.project_id),
            Opened::New { project } => Some(project),
            Opened::Nothing => None,
        }
    }

    fn show_error(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(Notice { text: text.into(), error: true });
        cx.notify();
    }

    fn show_info(&mut self, text: impl Into<SharedString>, cx: &mut Context<Self>) {
        self.notice = Some(Notice { text: text.into(), error: false });
        cx.notify();
    }

    /// Passes the conversation's and the connection's state on to the composer and the questions.
    fn status_changed(&mut self, cx: &mut Context<Self>) {
        let model = self.model.read(cx);
        let running = !model.running_turns().is_empty();
        let queued = model.queued_count();
        let answerable = model.last_turn(cx).filter(|(_, s)| !running && queued == 0 && s.is_finished()).map(|(id, _)| id);
        let status = ComposerStatus { running, queued, offline: self.library.read(cx).is_offline(), sending: self.sending };
        self.composer.update(cx, |composer, cx| composer.set_status(status, cx));
        self.chat.update(cx, |chat, cx| chat.set_answerable(answerable, cx));
        cx.notify();
    }

    fn library_event(&mut self, event: &LibraryEvent, cx: &mut Context<Self>) {
        match event {
            LibraryEvent::Turn { conversation, turn, .. } if self.is_open(conversation) => {
                self.model.update(cx, |model, cx| model.turn_changed(turn.clone(), cx));
            }
            LibraryEvent::Conversation { id, change } if self.is_open(id) => match change {
                ConversationChange::Newest(page) => self.model.update(cx, |model, cx| model.newest(page, cx)),
                ConversationChange::IndexGrew => self.model.update(cx, |model, cx| model.refresh_index(cx)),
            },
            LibraryEvent::Removed { id } if self.is_open(id) => {
                self.opened = Opened::Nothing;
                self.model.update(cx, |model, cx| model.close(cx));
                cx.notify();
            }
            _ => {}
        }
    }

    fn chat_event(&mut self, event: &ChatEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ChatEvent::Answer { text } => self.send(text.to_string(), Vec::new(), window, cx),
            ChatEvent::Cancel { turn } => self.cancel(vec![turn.to_string()], cx),
            ChatEvent::Download { path, name } => self.download(path.to_string(), name.to_string(), cx),
            ChatEvent::DownloadProjectFile { path } => {
                if let Some(project) = self.project_id() {
                    let (server_path, name) = project_file_download(project, path);
                    self.download(server_path, name, cx);
                }
            }
            ChatEvent::ToggleFold { .. } | ChatEvent::ToggleStep { .. } | ChatEvent::ShowAll { .. } | ChatEvent::Viewport { .. } => {}
        }
    }

    fn composer_event(&mut self, event: &ComposerEvent, window: &mut Window, cx: &mut Context<Self>) {
        match event {
            ComposerEvent::Send { text, attachments } => self.send(text.clone(), attachments.clone(), window, cx),
            ComposerEvent::Stop => {
                let running = self.model.read(cx).running_turns().iter().map(|id| id.to_string()).collect();
                self.cancel(running, cx);
            }
            ComposerEvent::Attach(paths) => self.attach(paths.clone(), window, cx),
            ComposerEvent::Remove { attachment } => self.remove_attachment(attachment.clone(), cx),
        }
    }

    fn choice(&self, cx: &gpui::App) -> Vec<AccountChoice> {
        self.composer.read(cx).choice(cx).into_iter().collect()
    }

    /// The open conversation, creating it first when the page shows a new one.
    fn ensure_conversation(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Task<Result<Conversation, SharedString>> {
        match &self.opened {
            Opened::Conversation(c) => Task::ready(Ok(c.clone())),
            Opened::Nothing => Task::ready(Err("Choose a conversation first.".into())),
            Opened::New { project } => {
                let created = self.library.update(cx, |library, cx| library.create_conversation(project, cx));
                cx.spawn_in(window, async move |this, cx| {
                    let conversation = created.await.map_err(|e| SharedString::from(format!("The conversation could not be created: {e}")))?;
                    this.update_in(cx, |this, window, cx| this.adopt_created(conversation.clone(), window, cx)).ok();
                    Ok(conversation)
                })
            }
        }
    }

    /// Shows a conversation just created for the page's new one, keeping what the composer holds.
    fn adopt_created(&mut self, conversation: Conversation, window: &mut Window, cx: &mut Context<Self>) {
        let source = Arc::new(ClientTurns { client: self.client.clone(), conversation: conversation.id.clone() });
        self.model.update(cx, |model, cx| model.open(source, cx));
        let project = SharedString::from(conversation.project_id.clone());
        let server = self.client.server();
        self.chat.update(cx, |chat, _| chat.set_link_base(server, Some(project)));
        self.opened = Opened::Conversation(conversation);
        self.composer.update(cx, |composer, cx| composer.focus(window, cx));
        cx.notify();
    }

    fn send(&mut self, text: String, attachments: Vec<String>, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        let choice = self.choice(cx);
        if choice.is_empty() {
            self.show_error("No account can answer yet. An admin can add one on the website's Accounts page.", cx);
            return;
        }
        self.sending = true;
        self.status_changed(cx);
        let conversation = self.ensure_conversation(window, cx);
        let client = self.client.clone();
        cx.spawn_in(window, async move |this, cx| {
            let result = match conversation.await {
                Ok(conversation) => client.send(&conversation.id, &text, &choice, &attachments).await.map_err(|e| SharedString::from(e.to_string())),
                Err(e) => Err(e),
            };
            this.update_in(cx, |this, window, cx| {
                this.sending = false;
                match result {
                    Ok(turn) => this.sent(turn, window, cx),
                    Err(e) => this.show_error(format!("The message was not sent: {e}"), cx),
                }
                this.status_changed(cx);
            })
            .ok();
        })
        .detach();
    }

    fn sent(&mut self, turn: Arc<Turn>, window: &mut Window, cx: &mut Context<Self>) {
        let queued = turn.status == agenthub_core::api::Status::Queued;
        self.model.update(cx, |model, cx| model.turn_changed(turn, cx));
        self.chat.update(cx, |chat, _| chat.list_state().set_follow_mode(gpui::FollowMode::Tail));
        self.composer.update(cx, |composer, cx| composer.clear(window, cx));
        if let Some(id) = self.open_id().map(str::to_owned) {
            self.library.update(cx, |library, _| library.set_draft(id, SharedString::default()));
        }
        self.notice = queued.then(|| Notice { text: "Queued — it starts when the current turn finishes.".into(), error: false });
        cx.notify();
    }

    fn continue_interrupted(&mut self, turn: SharedString, window: &mut Window, cx: &mut Context<Self>) {
        if self.sending {
            return;
        }
        self.sending = true;
        let (client, choice) = (self.client.clone(), self.choice(cx));
        cx.spawn_in(window, async move |this, cx| {
            let result = client.continue_turn(&turn, &choice).await;
            this.update_in(cx, |this, _, cx| {
                this.sending = false;
                match result {
                    Ok(turn) => this.model.update(cx, |model, cx| model.turn_changed(turn, cx)),
                    Err(e) => this.show_error(format!("The answer could not be continued: {e}"), cx),
                }
                this.status_changed(cx);
            })
            .ok();
        })
        .detach();
    }

    fn cancel(&mut self, turns: Vec<String>, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            for turn in turns {
                if let Err(e) = client.cancel(&turn).await {
                    this.update(cx, |this, cx| this.show_error(format!("The turn could not be stopped: {e}"), cx)).ok();
                }
            }
        })
        .detach();
    }

    fn attach(&mut self, paths: Vec<PathBuf>, window: &mut Window, cx: &mut Context<Self>) {
        if paths.is_empty() {
            return;
        }
        if paths.len() + self.composer.read(cx).file_count() > MAX_FILES {
            self.show_error(format!("Attach up to {MAX_FILES} files per message."), cx);
            return;
        }
        let conversation = self.ensure_conversation(window, cx);
        cx.spawn_in(window, async move |this, cx| {
            let conversation = match conversation.await {
                Ok(conversation) => conversation,
                Err(e) => {
                    this.update(cx, |this, cx| this.show_error(e, cx)).ok();
                    return;
                }
            };
            for path in paths {
                this.update(cx, |this, cx| this.upload(conversation.id.clone(), path, cx)).ok();
            }
        })
        .detach();
    }

    /// Uploads one file for the next message, showing its progress in the composer.
    fn upload(&mut self, conversation: String, path: PathBuf, cx: &mut Context<Self>) {
        let name: SharedString = path.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_else(|| "file".into()).into();
        let client = self.client.clone();
        let composer = self.composer.clone();
        cx.spawn(async move |_, cx| {
            let size = cx.background_spawn({
                let path = path.clone();
                async move { std::fs::metadata(&path).map(|m| m.len()) }
            });
            let size = match size.await {
                Ok(size) => size,
                Err(e) => {
                    let key = composer.update(cx, |c, cx| c.upload_started(name.clone(), 0, cx));
                    composer.update(cx, |c, cx| c.upload_finished(key, Err(e.to_string().into()), cx));
                    return;
                }
            };
            let key = composer.update(cx, |c, cx| c.upload_started(name, size, cx));
            let (progress, sent) = async_channel::unbounded::<u64>();
            let watch = composer.clone();
            cx.spawn(async move |cx| {
                while let Ok(bytes) = sent.recv().await {
                    watch.update(cx, |c, cx| c.upload_progress(key, bytes, cx));
                }
            })
            .detach();
            let result = client.upload(&conversation, &path, move |bytes| {
                // Only fails once the progress display is gone.
                let _ = progress.try_send(bytes);
            });
            let result = result.await.map_err(|e| SharedString::from(e.to_string()));
            composer.update(cx, |c, cx| c.upload_finished(key, result, cx));
        })
        .detach();
    }

    fn remove_attachment(&mut self, attachment: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = client.delete_attachment(&attachment).await;
            this.update(cx, |this, cx| match result {
                Ok(()) => this.composer.update(cx, |c, cx| c.remove_attachment(&attachment, cx)),
                Err(e) => this.show_error(format!("The file could not be removed: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    /// Saves a file from the server in the Downloads folder with the login, then shows it.
    fn download(&mut self, path: String, name: String, cx: &mut Context<Self>) {
        let client = self.client.clone();
        self.show_info(format!("Downloading {name}…"), cx);
        cx.spawn(async move |this, cx| {
            let folder = dirs::download_dir().unwrap_or_else(std::env::temp_dir);
            let dest = cx.background_spawn(async move { free_name(&folder, &name) }).await;
            let result = client.download(&path, &dest, |_| {}).await;
            this.update(cx, |this, cx| match result {
                Ok(_) => {
                    this.show_info(format!("Saved {} in Downloads.", dest.file_name().unwrap_or_default().to_string_lossy()), cx);
                    cx.reveal_path(&dest);
                }
                Err(e) => this.show_error(format!("The download failed: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn start_rename(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Opened::Conversation(conversation) = &self.opened else { return };
        let title = conversation.title.clone();
        let input = cx.new(|cx| InputState::new(window, cx).default_value(title));
        let subscription = cx.subscribe_in(&input, window, |this, input, event: &InputEvent, _, cx| match event {
            InputEvent::PressEnter { .. } | InputEvent::Blur => {
                let title = input.read(cx).value().trim().to_owned();
                this.finish_rename(title, cx);
            }
            _ => {}
        });
        input.update(cx, |input, cx| input.focus(window, cx));
        self.renaming = Some((input, subscription));
        cx.notify();
    }

    fn finish_rename(&mut self, title: String, cx: &mut Context<Self>) {
        self.renaming = None;
        cx.notify();
        let Opened::Conversation(conversation) = &self.opened else { return };
        if title.is_empty() || title == conversation.title {
            return;
        }
        let renamed = self.library.update(cx, |library, cx| library.rename(&conversation.id, &title, cx));
        cx.spawn(async move |this, cx| {
            let result = renamed.await;
            this.update(cx, |this, cx| match result {
                Ok(renamed) => {
                    if this.is_open(&renamed.id) {
                        this.opened = Opened::Conversation(renamed);
                    }
                    cx.notify();
                }
                Err(e) => this.show_error(format!("The conversation could not be renamed: {e}"), cx),
            })
            .ok();
        })
        .detach();
    }

    fn confirm_delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let Opened::Conversation(conversation) = self.opened.clone() else { return };
        let answer = window.prompt(PromptLevel::Warning, "Delete this conversation and its history?", None, &["Delete", "Cancel"], cx);
        cx.spawn(async move |this, cx| {
            if answer.await != Ok(0) {
                return;
            }
            let Ok(deleted) = this.update(cx, |this, cx| this.library.update(cx, |library, cx| library.delete(&conversation, cx))) else { return };
            if let Err(e) = deleted.await {
                this.update(cx, |this, cx| this.show_error(format!("The conversation could not be deleted: {e}"), cx)).ok();
            }
        })
        .detach();
    }
}

/// The server path and file name that download a file of `project`'s workspace.
fn project_file_download(project: &str, path: &str) -> (String, String) {
    let query: String = url::form_urlencoded::Serializer::new(String::new()).append_pair("raw", "1").append_pair("path", path).finish();
    let name = path.rsplit('/').next().unwrap_or(path).to_owned();
    (format!("/api/projects/{project}/file?{query}"), name)
}

/// Longest file name kept, in bytes; most file systems allow 255.
const MAX_NAME_BYTES: usize = 200;
/// Names Windows reserves for devices, with or without an extension.
const RESERVED_NAMES: [&str; 22] = [
    "CON", "PRN", "AUX", "NUL", "COM1", "COM2", "COM3", "COM4", "COM5", "COM6", "COM7", "COM8", "COM9", "LPT1", "LPT2",
    "LPT3", "LPT4", "LPT5", "LPT6", "LPT7", "LPT8", "LPT9",
];

/// Characters that change the direction text is shown in, so `invoice‮fdp.exe` cannot pose as a PDF.
fn is_direction_control(c: char) -> bool {
    matches!(c, '\u{061C}' | '\u{200E}' | '\u{200F}' | '\u{202A}'..='\u{202E}' | '\u{2066}'..='\u{2069}')
}

/// A file name from the server or an answer, made safe to save on the Mac and on Windows: no folders, no
/// characters either system reserves, no direction controls, no device names, not empty.
fn safe_file_name(name: &str) -> String {
    let last = name.rsplit(['/', '\\']).next().unwrap_or_default();
    let mut clean: String = last
        .chars()
        .filter(|c| !is_direction_control(*c))
        .map(|c| if c.is_control() || matches!(c, ':' | '*' | '?' | '"' | '<' | '>' | '|') { '_' } else { c })
        .collect();
    while clean.len() > MAX_NAME_BYTES {
        clean.pop();
    }
    let clean = clean.trim().trim_end_matches(['.', ' ']).trim_start_matches('.').to_owned();
    let stem = clean.split('.').next().unwrap_or_default().trim_end();
    match clean.as_str() {
        "" => "download".to_owned(),
        _ if RESERVED_NAMES.iter().any(|r| r.eq_ignore_ascii_case(stem)) => format!("_{clean}"),
        _ => clean,
    }
}

/// `name`, made safe, in `folder`, or `name (2)`, `name (3)`, … when that is taken. Reads the disk, so it runs off
/// the UI thread.
fn free_name(folder: &Path, name: &str) -> PathBuf {
    let name = safe_file_name(name);
    let candidate = folder.join(&name);
    if !candidate.exists() {
        return candidate;
    }
    let (stem, extension) = match name.rsplit_once('.') {
        Some((stem, extension)) if !stem.is_empty() => (stem.to_owned(), format!(".{extension}")),
        _ => (name.clone(), String::new()),
    };
    (2..)
        .map(|n| folder.join(format!("{stem} ({n}){extension}")))
        .find(|path| !path.exists())
        .expect("some numbered name is free")
}

impl ConversationPage {
    fn header(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let library = self.library.read(cx);
        let project = self.project_id().and_then(|p| library.project(p)).map(|p| p.name.clone()).unwrap_or_else(|| "Project".into());
        let title: SharedString = match &self.opened {
            Opened::Conversation(c) => c.title.clone().into(),
            _ => "New conversation".into(),
        };
        let title_element = match &self.renaming {
            Some((input, _)) => div().w(px(360.)).child(Input::new(input)).into_any_element(),
            None => div()
                .id("conversation-title")
                .text_color(t.text)
                .font_weight(FontWeight::SEMIBOLD)
                .truncate()
                .cursor_pointer()
                .on_click(cx.listener(|this, _, window, cx| this.start_rename(window, cx)))
                .child(title)
                .into_any_element(),
        };
        let deletable = matches!(self.opened, Opened::Conversation(_));
        div()
            .flex()
            .items_center()
            .gap(px(8.))
            .px(px(20.))
            .h(px(52.))
            .flex_none()
            .border_b_1()
            .border_color(t.border)
            .text_size(px(14.))
            .child(div().text_color(t.muted).child(project))
            .child(div().text_color(t.muted).child("/"))
            .child(div().flex_1().min_w_0().child(title_element))
            .when(deletable, |d| {
                d.child(
                    div()
                        .id("delete-conversation")
                        .px(px(8.))
                        .py(px(4.))
                        .rounded(px(6.))
                        .text_size(px(size::SMALL))
                        .text_color(t.muted)
                        .cursor_pointer()
                        .hover(|s| s.text_color(t.err).bg(t.panel_2))
                        .on_click(cx.listener(|this, _, window, cx| this.confirm_delete(window, cx)))
                        .child("Delete"),
                )
            })
            .into_any_element()
    }

    fn banner(id: &'static str, text: SharedString, color: gpui::Hsla, bg: gpui::Hsla) -> gpui::Stateful<gpui::Div> {
        div()
            .id(id)
            .mx(px(28.))
            .mt(px(8.))
            .px(px(12.))
            .py(px(8.))
            .rounded(px(8.))
            .bg(bg)
            .flex()
            .items_center()
            .gap(px(10.))
            .text_size(px(13.))
            .text_color(color)
            .child(div().flex_1().child(text))
    }

    fn banners(&self, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut banners = Vec::new();
        if self.library.read(cx).is_offline() {
            let text = "Offline — showing what this computer has kept. Reconnecting…".into();
            banners.push(Self::banner("offline", text, t.warn, t.panel_2).into_any_element());
        }
        if let Some((turn, TurnState::Interrupted)) = self.model.read(cx).last_turn(cx) {
            let text = "Interrupted — the server restarted before this answer finished.".into();
            banners.push(
                Self::banner("interrupted", text, t.warn, t.panel_2)
                    .child(
                        div()
                            .id("continue")
                            .px(px(10.))
                            .py(px(3.))
                            .rounded(px(6.))
                            .border_1()
                            .border_color(t.border_2)
                            .text_color(t.text)
                            .cursor_pointer()
                            .on_click(cx.listener(move |this, _, window, cx| this.continue_interrupted(turn.clone(), window, cx)))
                            .child("Continue"),
                    )
                    .into_any_element(),
            );
        }
        if let Some(notice) = &self.notice {
            let (color, bg) = if notice.error { (t.err, t.err_soft) } else { (t.text_2, t.panel_2) };
            banners.push(
                Self::banner("notice", notice.text.clone(), color, bg)
                    .child(
                        div()
                            .id("dismiss-notice")
                            .cursor_pointer()
                            .text_color(t.muted)
                            .on_click(cx.listener(|this, _, _, cx| {
                                this.notice = None;
                                cx.notify();
                            }))
                            .child("✕"),
                    )
                    .into_any_element(),
            );
        }
        banners
    }

    fn body(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let center = |text: SharedString| {
            div().size_full().flex().flex_col().items_center().justify_center().gap(px(10.)).text_size(px(size::BODY)).text_color(t.muted).child(text)
        };
        match &self.opened {
            Opened::Nothing => center("Choose a conversation, or start a new one.".into()).into_any_element(),
            Opened::New { project } => {
                let name = self.library.read(cx).project(project).map(|p| p.name.clone()).unwrap_or_else(|| "this project".into());
                center(format!("What should we work on in {name}?").into()).into_any_element()
            }
            Opened::Conversation(_) => match self.model.read(cx).index_status().clone() {
                IndexStatus::Failed(e) => center(format!("The conversation could not be loaded: {e}").into())
                    .child(
                        div()
                            .id("retry")
                            .px(px(12.))
                            .py(px(5.))
                            .rounded(px(8.))
                            .border_1()
                            .border_color(t.border_2)
                            .text_color(t.text)
                            .cursor_pointer()
                            .on_click(cx.listener(|this, _, _, cx| this.model.update(cx, |model, cx| model.refresh_index(cx))))
                            .child("Retry"),
                    )
                    .into_any_element(),
                IndexStatus::Loading | IndexStatus::Ready => self.chat.clone().into_any_element(),
            },
        }
    }
}

impl Render for ConversationPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let header = (!matches!(self.opened, Opened::Nothing)).then(|| self.header(&t, cx));
        let banners = self.banners(&t, cx);
        let body = self.body(&t, cx);
        div()
            .size_full()
            .flex()
            .flex_col()
            .bg(t.bg)
            .children(header)
            .children(banners)
            .child(div().flex_1().min_h_0().child(body))
            .when(!matches!(self.opened, Opened::Nothing), |d| d.child(self.composer.clone()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn project_files_download_through_the_file_endpoint() {
        let (path, name) = project_file_download("p1", "docs/my plan.md");
        assert_eq!(path, "/api/projects/p1/file?raw=1&path=docs%2Fmy+plan.md");
        assert_eq!(name, "my plan.md");
    }

    #[test]
    fn a_taken_download_name_gets_a_number() {
        let folder = std::env::temp_dir().join(format!("agenthub-free-name-{}", std::process::id()));
        std::fs::create_dir_all(&folder).expect("temp folder");
        std::fs::write(folder.join("report.csv"), "x").expect("write");
        std::fs::write(folder.join("report (2).csv"), "x").expect("write");
        assert_eq!(free_name(&folder, "report.csv"), folder.join("report (3).csv"));
        assert_eq!(free_name(&folder, "../escape.txt"), folder.join("escape.txt"));
        std::fs::remove_dir_all(&folder).expect("cleanup");
    }

    #[test]
    fn download_names_lose_what_either_system_could_misread() {
        assert_eq!(safe_file_name("..\\..\\Windows\\evil.dll"), "evil.dll");
        assert_eq!(safe_file_name("report:2024?.csv"), "report_2024_.csv");
        assert_eq!(safe_file_name("invoice\u{202E}fdp.exe"), "invoicefdp.exe");
        assert_eq!(safe_file_name("con.txt"), "_con.txt");
        assert_eq!(safe_file_name("LPT1"), "_LPT1");
        assert_eq!(safe_file_name("notes. . "), "notes");
        assert_eq!(safe_file_name(".hidden"), "hidden");
        assert_eq!(safe_file_name("tab\there"), "tab_here");
        assert_eq!(safe_file_name(""), "download");
        assert!(safe_file_name(&"x".repeat(400)).len() <= MAX_NAME_BYTES);
    }
}
