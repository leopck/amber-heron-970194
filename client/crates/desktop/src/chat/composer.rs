//! The message box under the conversation, after `.composer` on the website: the text, the files to send with it
//! (chosen, dropped or pasted), the account, model and effort that answer, and send or stop. The page that owns it
//! does the sending and uploading; the composer says what the person asked for.

use std::path::PathBuf;

use agenthub_core::api::{Account, AccountChoice, Attachment, Model};
use gpui::{
    AnyElement, AppContext, ClipboardEntry, ClipboardItem, Context, Entity, EventEmitter, ExternalPaths, FontWeight,
    InteractiveElement, IntoElement, MouseButton, ParentElement, PathPromptOptions, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, WeakEntity, Window, deferred, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{InputEvent, Textarea, TextareaState};

use super::{library::Library, render::human_size};
use crate::{
    shell::Session,
    theme::{Theme, size, theme},
};

const MAX_ROWS: usize = 10;
/// Files per message, as the website allows.
pub const MAX_FILES: usize = 10;

/// What the person asked the composer for.
#[derive(Clone, Debug)]
pub enum ComposerEvent {
    Send { text: String, attachments: Vec<String> },
    Stop,
    Attach(Vec<PathBuf>),
    Remove { attachment: String },
}

/// What the conversation is doing, for the buttons and hints.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ComposerStatus {
    pub running: bool,
    pub queued: usize,
    pub offline: bool,
    pub sending: bool,
}

/// A file for the next message.
#[derive(Clone, Debug)]
pub enum PendingFile {
    Uploading { key: u64, name: SharedString, sent: u64, size: u64 },
    Ready(Attachment),
    Failed { key: u64, name: SharedString, error: SharedString },
}

pub struct Composer {
    library: Entity<Library>,
    input: Entity<TextareaState>,
    files: Vec<PendingFile>,
    next_key: u64,
    status: ComposerStatus,
    picker_open: bool,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ComposerEvent> for Composer {}

impl Composer {
    pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let input = cx.new(|cx| {
            let mut state = TextareaState::new(window, cx).auto_grow(1, MAX_ROWS).placeholder("Message the agent…");
            state.set_submit_on_enter(true, cx);
            state
        });
        let subscriptions = vec![
            cx.subscribe_in(&input, window, |this, _, event: &InputEvent, _, cx| match event {
                InputEvent::PressEnter { shift: false, .. } => this.send(cx),
                InputEvent::Change => cx.notify(),
                _ => {}
            }),
            cx.observe(&library, |_, _, cx| cx.notify()),
        ];
        Self { library, input, files: Vec::new(), next_key: 0, status: ComposerStatus::default(), picker_open: false, _subscriptions: subscriptions }
    }

    pub fn text(&self, cx: &gpui::App) -> SharedString {
        self.input.read(cx).value()
    }

    pub fn set_text(&mut self, text: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.set_value(text, window, cx));
    }

    pub fn focus(&self, window: &mut Window, cx: &mut Context<Self>) {
        self.input.update(cx, |input, cx| input.focus(window, cx));
    }

    pub fn set_status(&mut self, status: ComposerStatus, cx: &mut Context<Self>) {
        if self.status != status {
            self.status = status;
            cx.notify();
        }
    }

    /// The draft files of the conversation, as the server keeps them.
    pub fn set_files(&mut self, attachments: Vec<Attachment>, cx: &mut Context<Self>) {
        self.files = attachments.into_iter().map(PendingFile::Ready).collect();
        cx.notify();
    }

    pub fn file_count(&self) -> usize {
        self.files.len()
    }

    /// Files uploaded and ready to send.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn ready_count(&self) -> usize {
        self.ready_attachments().len()
    }

    /// What the send button does, for the end-to-end tour.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn press_send(&mut self, cx: &mut Context<Self>) {
        self.send(cx);
    }

    /// A file starts uploading; the key names it in later calls.
    pub fn upload_started(&mut self, name: SharedString, size: u64, cx: &mut Context<Self>) -> u64 {
        self.next_key += 1;
        let key = self.next_key;
        self.files.push(PendingFile::Uploading { key, name, sent: 0, size });
        cx.notify();
        key
    }

    pub fn upload_progress(&mut self, key: u64, bytes: u64, cx: &mut Context<Self>) {
        if let Some(PendingFile::Uploading { sent, .. }) = self.file_mut(key) {
            *sent = bytes;
            cx.notify();
        }
    }

    pub fn upload_finished(&mut self, key: u64, result: Result<Attachment, SharedString>, cx: &mut Context<Self>) {
        let Some(file) = self.file_mut(key) else { return };
        let name = match file {
            PendingFile::Uploading { name, .. } => name.clone(),
            _ => return,
        };
        *file = match result {
            Ok(attachment) => PendingFile::Ready(attachment),
            Err(error) => PendingFile::Failed { key, name, error },
        };
        cx.notify();
    }

    fn file_mut(&mut self, key: u64) -> Option<&mut PendingFile> {
        self.files.iter_mut().find(|f| match f {
            PendingFile::Uploading { key: k, .. } | PendingFile::Failed { key: k, .. } => *k == key,
            PendingFile::Ready(_) => false,
        })
    }

    pub fn remove_attachment(&mut self, id: &str, cx: &mut Context<Self>) {
        self.files.retain(|f| !matches!(f, PendingFile::Ready(a) if a.id == id));
        cx.notify();
    }

    /// Empties the composer after its message was sent.
    pub fn clear(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.files.retain(|f| matches!(f, PendingFile::Uploading { .. }));
        self.set_text("", window, cx);
        cx.notify();
    }

    fn is_uploading(&self) -> bool {
        self.files.iter().any(|f| matches!(f, PendingFile::Uploading { .. }))
    }

    fn ready_attachments(&self) -> Vec<String> {
        self.files.iter().filter_map(|f| if let PendingFile::Ready(a) = f { Some(a.id.clone()) } else { None }).collect()
    }

    fn can_send(&self, cx: &gpui::App) -> bool {
        let has_content = !self.text(cx).trim().is_empty() || !self.ready_attachments().is_empty();
        has_content && !self.status.sending && !self.status.offline && !self.is_uploading() && self.choice(cx).is_some()
    }

    fn send(&mut self, cx: &mut Context<Self>) {
        if !self.can_send(cx) {
            return;
        }
        let text = self.text(cx).trim().to_owned();
        cx.emit(ComposerEvent::Send { text, attachments: self.ready_attachments() });
    }

    fn pick_files(&mut self, cx: &mut Context<Self>) {
        let picked = cx.prompt_for_paths(PathPromptOptions { files: true, directories: false, multiple: true, prompt: None });
        cx.spawn(async move |this, cx| {
            if let Ok(Ok(Some(paths))) = picked.await {
                this.update(cx, |_, cx| cx.emit(ComposerEvent::Attach(paths))).ok();
            }
        })
        .detach();
    }

    /// A paste of files or a picture attaches it; text falls through to the text box.
    fn pasted(&mut self, item: &ClipboardItem, cx: &mut Context<Self>) -> bool {
        for entry in item.entries() {
            match entry {
                ClipboardEntry::ExternalPaths(paths) => {
                    cx.emit(ComposerEvent::Attach(paths.paths().to_vec()));
                    return true;
                }
                ClipboardEntry::Image(image) => {
                    self.attach_pasted_picture(image.clone(), cx);
                    return true;
                }
                ClipboardEntry::String(_) => {}
            }
        }
        false
    }

    /// Writes a pasted picture to a file off the drawing thread, then attaches that file.
    fn attach_pasted_picture(&mut self, image: gpui::Image, cx: &mut Context<Self>) {
        let extension = image.format.mime_type().rsplit('/').next().unwrap_or("png").to_owned();
        let path = std::env::temp_dir().join(format!("Pasted picture {}.{extension}", image.id));
        let written = cx.background_spawn({
            let path = path.clone();
            async move { std::fs::write(&path, &image.bytes) }
        });
        cx.spawn(async move |this, cx| match written.await {
            Ok(()) => this.update(cx, |_, cx| cx.emit(ComposerEvent::Attach(vec![path]))).ok(),
            Err(e) => {
                log::error!("the pasted picture could not be kept for upload: {e}");
                None
            }
        })
        .detach();
    }

    /// The accounts that can answer.
    fn accounts(cx: &gpui::App) -> Vec<Account> {
        Session::meta(cx).map(|m| m.accounts).unwrap_or_default()
    }

    /// The account, model and effort that answer: the person's choice if its account still exists, else the first
    /// account with its default model.
    pub fn choice(&self, cx: &gpui::App) -> Option<AccountChoice> {
        let accounts = Self::accounts(cx);
        let chosen = self.library.read(cx).choice().filter(|c| accounts.iter().any(|a| a.id == c.account)).cloned();
        chosen.or_else(|| accounts.first().map(|a| AccountChoice { account: a.id.clone(), model: None, effort: None }))
    }

    fn choose(&mut self, choice: AccountChoice, cx: &mut Context<Self>) {
        self.library.update(cx, |library, cx| library.set_choice(choice, cx));
    }

    fn choice_label(&self, cx: &gpui::App) -> SharedString {
        let Some(choice) = self.choice(cx) else { return "No account".into() };
        let accounts = Self::accounts(cx);
        let Some(account) = accounts.iter().find(|a| a.id == choice.account) else { return "No account".into() };
        let model = current_model(account, &choice).map(|m| m.name.clone());
        let effort = choice.effort.as_ref().and_then(|e| current_model(account, &choice)?.efforts.iter().find(|x| x.id == *e)).map(|e| e.name.clone());
        std::iter::once(account.label.clone()).chain(model).chain(effort).collect::<Vec<_>>().join(" · ").into()
    }
}

/// The model `choice` names on `account`, or the account's default.
fn current_model<'a>(account: &'a Account, choice: &AccountChoice) -> Option<&'a Model> {
    choice
        .model
        .as_ref()
        .and_then(|id| account.models.iter().find(|m| m.id == *id))
        .or_else(|| account.models.iter().find(|m| m.is_default))
        .or_else(|| account.models.first())
}

impl Composer {
    fn file_chip(&self, ix: usize, file: &PendingFile, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let (label, removable): (SharedString, Option<String>) = match file {
            PendingFile::Uploading { name, sent, size, .. } => {
                let percent = if *size == 0 { 100 } else { sent.saturating_mul(100) / size };
                (format!("Uploading {name}… {percent}%").into(), None)
            }
            PendingFile::Ready(a) => (format!("{} · {}", a.name, human_size(a.size)).into(), Some(a.id.clone())),
            PendingFile::Failed { name, error, .. } => (format!("{name}: {error}").into(), None),
        };
        let failed = matches!(file, PendingFile::Failed { .. });
        div()
            .flex()
            .items_center()
            .gap(px(6.))
            .px(px(8.))
            .py(px(3.))
            .rounded(px(6.))
            .border_1()
            .border_color(if failed { t.err } else { t.border })
            .bg(t.panel_2)
            .text_size(px(size::SMALL))
            .text_color(if failed { t.err } else { t.text_2 })
            .child(label)
            .when_some(removable, |d, id| {
                d.child(
                    div()
                        .id(("remove-file", ix))
                        .cursor_pointer()
                        .text_color(t.muted)
                        .hover(|s| s.text_color(t.text))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ComposerEvent::Remove { attachment: id.clone() })))
                        .child("✕"),
                )
            })
            .into_any_element()
    }

    fn picker_button(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        div()
            .relative()
            .child(
                div()
                    .id("account-picker")
                    .px(px(10.))
                    .py(px(5.))
                    .rounded(px(8.))
                    .border_1()
                    .border_color(t.border)
                    .text_size(px(size::SMALL))
                    .text_color(t.text_2)
                    .cursor_pointer()
                    .hover(|s| s.bg(t.panel_2))
                    .on_click(cx.listener(|this, _, _, cx| {
                        this.picker_open = !this.picker_open;
                        cx.notify();
                    }))
                    .child(format!("{} ▾", self.choice_label(cx))),
            )
            .when(self.picker_open, |d| d.child(deferred(self.picker_menu(t, cx)).with_priority(1)))
            .into_any_element()
    }

    /// The menu of accounts, and for the chosen one its models and reasoning efforts.
    fn picker_menu(&self, t: &Theme, cx: &mut Context<Self>) -> AnyElement {
        let accounts = Self::accounts(cx);
        let choice = self.choice(cx);
        let mut menu = div()
            .id("account-menu")
            .absolute()
            .bottom(px(36.))
            .left_0()
            .w(px(320.))
            .max_h(px(420.))
            .overflow_y_scroll()
            .p(px(6.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.border_2)
            .bg(t.bg_2)
            .shadow_lg()
            .flex()
            .flex_col()
            .gap(px(2.))
            .on_mouse_down_out(cx.listener(|this, _, _, cx| {
                this.picker_open = false;
                cx.notify();
            }))
            .child(menu_heading("Answer with", t));
        for (i, account) in accounts.iter().enumerate() {
            let on = choice.as_ref().is_some_and(|c| c.account == account.id);
            let pick = AccountChoice { account: account.id.clone(), model: None, effort: None };
            menu = menu.child(menu_item(("account", i), on, account.label.clone(), account.provider.clone(), t).on_click(
                cx.listener(move |this, _, _, cx| this.choose(pick.clone(), cx)),
            ));
        }
        if let Some((account, choice)) = choice.as_ref().and_then(|c| accounts.iter().find(|a| a.id == c.account).map(|a| (a, c))) {
            menu = self.model_section(menu, account, choice, t, cx);
        }
        menu.into_any_element()
    }

    fn model_section(
        &self,
        mut menu: gpui::Stateful<gpui::Div>,
        account: &Account,
        choice: &AccountChoice,
        t: &Theme,
        cx: &mut Context<Self>,
    ) -> gpui::Stateful<gpui::Div> {
        if account.models.is_empty() {
            return menu;
        }
        let current = current_model(account, choice);
        menu = menu.child(menu_heading("Model", t));
        for (i, model) in account.models.iter().enumerate() {
            let on = current.is_some_and(|m| m.id == model.id);
            let keep_effort = choice.effort.clone().filter(|e| model.efforts.iter().any(|x| x.id == *e));
            let pick = AccountChoice { account: account.id.clone(), model: Some(model.id.clone()), effort: keep_effort };
            menu = menu.child(menu_item(("model", i), on, model.name.clone(), model.description.clone(), t).on_click(
                cx.listener(move |this, _, _, cx| this.choose(pick.clone(), cx)),
            ));
        }
        let Some(model) = current.filter(|m| !m.efforts.is_empty()) else { return menu };
        menu = menu.child(menu_heading("Reasoning effort", t));
        let options = std::iter::once((None, "Auto".to_owned())).chain(model.efforts.iter().map(|e| (Some(e.id.clone()), e.name.clone())));
        let row = div().flex().flex_wrap().gap(px(4.)).px(px(6.)).children(options.enumerate().map(|(i, (effort, name))| {
            let on = choice.effort == effort;
            let pick = AccountChoice { account: account.id.clone(), model: Some(model.id.clone()), effort };
            div()
                .id(("effort", i))
                .px(px(8.))
                .py(px(3.))
                .rounded(px(6.))
                .border_1()
                .border_color(if on { t.accent } else { t.border })
                .text_size(px(size::SMALL))
                .text_color(if on { t.accent } else { t.text_2 })
                .cursor_pointer()
                .on_click(cx.listener(move |this, _, _, cx| this.choose(pick.clone(), cx)))
                .child(name)
        }));
        menu.child(row)
    }

    fn hint(&self) -> SharedString {
        let queued = match self.status.queued {
            0 => String::new(),
            1 => "1 message queued — it runs when the current turn finishes · ".to_owned(),
            n => format!("{n} messages queued — they run in order when the current turn finishes · "),
        };
        format!("{queued}Attach, drop or paste files · Enter to send · Shift+Enter for a new line").into()
    }
}

fn menu_heading(label: &'static str, t: &Theme) -> impl IntoElement {
    div().px(px(8.)).pt(px(6.)).pb(px(2.)).text_size(px(11.)).text_color(t.muted).child(label)
}

fn menu_item(id: (&'static str, usize), on: bool, name: String, sub: String, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .flex()
        .flex_col()
        .px(px(8.))
        .py(px(5.))
        .rounded(px(6.))
        .cursor_pointer()
        .when(on, |d| d.bg(t.accent_soft))
        .hover(|s| s.bg(t.panel_3))
        .child(div().text_size(px(13.)).text_color(t.text).font_weight(if on { FontWeight::SEMIBOLD } else { FontWeight::NORMAL }).child(name))
        .when(!sub.is_empty(), |d| d.child(div().text_size(px(11.)).text_color(t.muted).truncate().child(sub)))
}

fn round_button(id: &'static str, label: &'static str, enabled: bool, color: gpui::Hsla, t: &Theme) -> gpui::Stateful<gpui::Div> {
    div()
        .id(id)
        .size(px(32.))
        .flex()
        .items_center()
        .justify_center()
        .rounded_full()
        .text_size(px(15.))
        .text_color(gpui::white())
        .bg(if enabled { color } else { t.border_2 })
        .when(enabled, |d| d.cursor_pointer())
        .child(label)
}

impl Render for Composer {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let can_send = self.can_send(cx);
        let weak: WeakEntity<Self> = cx.entity().downgrade();
        let files: Vec<AnyElement> = self.files.clone().iter().enumerate().map(|(i, f)| self.file_chip(i, f, &t, cx)).collect();
        let accent = t.accent;
        let box_ = div()
            .id("composer")
            .w_full()
            .max_w(px(super::render::COLUMN_WIDTH))
            .flex()
            .flex_col()
            .gap(px(8.))
            .p(px(10.))
            .rounded(px(14.))
            .border_1()
            .border_color(t.border_2)
            .bg(t.bg_2)
            .drag_over::<ExternalPaths>(move |style, _, _, _| style.border_color(accent))
            .on_drop(cx.listener(|_, paths: &ExternalPaths, _, cx| cx.emit(ComposerEvent::Attach(paths.paths().to_vec()))))
            .when(!files.is_empty(), |d| d.child(div().flex().flex_wrap().gap(px(6.)).children(files)))
            .child(
                Textarea::new(&self.input)
                    .appearance(false)
                    .on_paste(move |item, _, cx| weak.update(cx, |this, cx| this.pasted(item, cx)).unwrap_or(false)),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(8.))
                    .child(
                        div()
                            .id("attach")
                            .px(px(8.))
                            .py(px(4.))
                            .rounded(px(8.))
                            .text_size(px(size::SMALL))
                            .text_color(t.text_2)
                            .cursor_pointer()
                            .hover(|s| s.bg(t.panel_2))
                            .on_click(cx.listener(|this, _, _, cx| this.pick_files(cx)))
                            .child("📎 Attach"),
                    )
                    .child(self.picker_button(&t, cx))
                    .child(div().flex_1())
                    .when(self.status.running, |d| {
                        d.child(round_button("stop", "■", true, t.err, &t).on_click(cx.listener(|_, _, _, cx| cx.emit(ComposerEvent::Stop))))
                    })
                    .child(round_button("send", "↑", can_send, t.accent, &t).on_click(cx.listener(|this, _, _, cx| this.send(cx)))),
            );
        div()
            .w_full()
            .flex()
            .flex_col()
            .items_center()
            .gap(px(6.))
            .px(px(28.))
            .pb(px(14.))
            .child(box_)
            .child(div().text_size(px(11.)).text_color(t.muted).child(self.hint()))
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
    }
}
