//! The main window's frame, after `.app`, `.sidebar` and `.main` in web/src/styles.css: a sidebar with the brand,
//! the conversations and the pages, and the page itself. Signed out, the window shows the sign-in instead. The
//! devices page and the live assistant come from `crate::devices`, which registers them with
//! [`DevicesHooks::register`] once someone is signed in.

use std::{rc::Rc, sync::Arc};

use gpui::{
    AnyElement, AnyView, App, AppContext, Context, Entity, FontWeight, Global, InteractiveElement, IntoElement,
    ParentElement, Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div,
    prelude::FluentBuilder, px,
};

use crate::{
    chat::{
        library::{self, Library},
        page::{ConversationPage, Opened},
        sidebar::{ConversationList, ListEvent},
    },
    shell::{Session, inbox::NotificationsPage, settings::SettingsPage, signin::SignInView},
    theme::theme,
};

const SIDEBAR_WIDTH: f32 = 272.0;
const LOGO_SIZE: f32 = 28.0;
/// Pixels of the logo: twice its size, sharp on high-density screens.
const LOGO_PIXELS: u32 = 56;

/// The AgentHub mark of the website's favicon, drawn once per window.
fn logo() -> Option<Arc<gpui::RenderImage>> {
    let mark = crate::shell::icon::color_mark(LOGO_PIXELS, false);
    let mut bgra = mark.rgba;
    for px in bgra.as_chunks_mut::<4>().0 {
        px.swap(0, 2);
    }
    let buffer = image::RgbaImage::from_raw(mark.size, mark.size, bgra)?;
    Some(Arc::new(gpui::RenderImage::new([image::Frame::new(buffer)])))
}

/// Builds the devices page; called once per main window.
pub type BuildPage = Rc<dyn Fn(&mut Window, &mut App) -> AnyView>;

/// What the devices part of the app adds to the shell.
#[derive(Clone)]
pub struct DevicesHooks {
    pub page: BuildPage,
    /// Opens or closes the live assistant bar; called by the global shortcut and the tray.
    pub toggle_assistant: Rc<dyn Fn(&mut App)>,
}

impl Global for DevicesHooks {}

impl DevicesHooks {
    pub fn register(self, cx: &mut App) {
        cx.set_global(self);
    }

    pub fn toggle_assistant(cx: &mut App) {
        if let Some(toggle) = cx.try_global::<Self>().map(|h| h.toggle_assistant.clone()) {
            toggle(cx);
        }
    }

    fn page(window: &mut Window, cx: &mut App) -> Option<AnyView> {
        let page = cx.try_global::<Self>().map(|h| h.page.clone())?;
        Some(page(window, cx))
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Page {
    Chats,
    Devices,
    Notifications,
    Settings,
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Chats => "Chats",
            Page::Devices => "Devices",
            Page::Notifications => "Notifications",
            Page::Settings => "Settings",
        }
    }
}

/// The parts of the window that belong to one sign-in.
struct SignedIn {
    library: Entity<Library>,
    list: Entity<ConversationList>,
    page: Entity<ConversationPage>,
    devices: Option<AnyView>,
    notifications: Option<AnyView>,
    settings: Option<AnyView>,
    _subscriptions: Vec<Subscription>,
}

pub struct Shell {
    page: Page,
    logo: Option<Arc<gpui::RenderImage>>,
    signed_in: Option<SignedIn>,
    sign_in: Option<Entity<SignInView>>,
    _session: Subscription,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = cx.observe_global_in::<Session>(window, |this, window, cx| this.session_changed(window, cx));
        let mut shell = Self { page: Page::Chats, logo: logo(), signed_in: None, sign_in: None, _session: session };
        shell.session_changed(window, cx);
        if cx.has_global::<super::PendingConversation>() {
            let pending = cx.remove_global::<super::PendingConversation>();
            shell.open_conversation(&pending.0, window, cx);
        }
        shell
    }

    /// Follows sign-in and sign-out: the chat parts belong to the signed-in person's library.
    fn session_changed(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let library = library::sync_with_session(cx);
        let same = matches!((&library, &self.signed_in), (Some(l), Some(s)) if l.entity_id() == s.library.entity_id());
        if !same {
            self.signed_in = library.map(|library| self.signed_in_parts(library, window, cx));
            self.page = Page::Chats;
        }
        if self.signed_in.is_none() && self.sign_in.is_none() {
            self.sign_in = Some(cx.new(|cx| SignInView::new(window, cx)));
        }
        if self.signed_in.is_some() {
            self.sign_in = None;
        }
        if let Some(parts) = &mut self.signed_in
            && parts.devices.is_none()
        {
            parts.devices = DevicesHooks::page(window, cx);
        }
        cx.notify();
    }

    fn signed_in_parts(&self, library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> SignedIn {
        let list = cx.new(|cx| ConversationList::new(library.clone(), window, cx));
        let page = cx.new(|cx| ConversationPage::new(library.clone(), window, cx));
        let subscriptions = vec![
            cx.subscribe_in(&list, window, |this, _, event: &ListEvent, window, cx| this.list_event(event, window, cx)),
            cx.observe(&page, |this, page, cx| {
                let active = match page.read(cx).opened() {
                    Opened::Conversation(c) => Some(c.id.clone()),
                    _ => None,
                };
                if let Some(parts) = &this.signed_in {
                    parts.list.update(cx, |list, cx| list.set_active(active, cx));
                }
            }),
        ];
        SignedIn { library, list, page, devices: None, notifications: None, settings: None, _subscriptions: subscriptions }
    }

    fn list_event(&mut self, event: &ListEvent, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parts) = &self.signed_in else { return };
        let page = parts.page.clone();
        match event {
            ListEvent::Open(conversation) => page.update(cx, |page, cx| page.open(conversation.clone(), window, cx)),
            ListEvent::OpenById(id) => page.update(cx, |page, cx| page.open_by_id(id, window, cx)),
            ListEvent::New { project } => page.update(cx, |page, cx| page.start_new(project.clone(), window, cx)),
        }
        self.page = Page::Chats;
        cx.notify();
    }

    /// Shows `page`, as a click on its sidebar entry does; for the end-to-end tour.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn show_page(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.show(page, window, cx);
    }

    /// The chat parts of a signed-in window, for the end-to-end tour.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn chat_parts(&self) -> Option<(Entity<Library>, Entity<ConversationList>, Entity<ConversationPage>)> {
        self.signed_in.as_ref().map(|s| (s.library.clone(), s.list.clone(), s.page.clone()))
    }

    /// The id of the conversation on screen: the Chats page is shown and has one open.
    #[cfg(debug_assertions)]
    pub fn shown_conversation(&self, cx: &App) -> Option<String> {
        let parts = self.signed_in.as_ref().filter(|_| self.page == Page::Chats)?;
        parts.page.read(cx).open_id().map(str::to_owned)
    }

    /// Shows the Chats page on the conversation with this id.
    pub fn open_conversation(&mut self, id: &str, window: &mut Window, cx: &mut Context<Self>) {
        let Some(parts) = &self.signed_in else { return };
        parts.page.clone().update(cx, |page, cx| page.open_by_id(id, window, cx));
        self.page = Page::Chats;
        cx.notify();
    }

    fn show(&mut self, page: Page, window: &mut Window, cx: &mut Context<Self>) {
        self.page = page;
        if let Some(parts) = &mut self.signed_in {
            match page {
                Page::Notifications if parts.notifications.is_none() => {
                    parts.notifications = Some(cx.new(|cx| NotificationsPage::new(window, cx)).into());
                }
                Page::Settings if parts.settings.is_none() => {
                    parts.settings = Some(cx.new(|cx| SettingsPage::new(window, cx)).into());
                }
                _ => {}
            }
        }
        cx.notify();
    }

    fn nav(&self, page: Page, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let active = self.page == page;
        let label: SharedString = match page {
            Page::Notifications => match Session::unread(cx) {
                0 => page.label().into(),
                n => format!("{} · {n}", page.label()).into(),
            },
            _ => page.label().into(),
        };
        div()
            .id(SharedString::from(page.label()))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(8.))
            .text_size(px(13.5))
            .cursor_pointer()
            .text_color(if active { t.text } else { t.text_2 })
            .when(active, |d| d.bg(t.accent_soft))
            .hover(|s| s.bg(t.panel_2))
            .on_click(cx.listener(move |this, _, window, cx| this.show(page, window, cx)))
            .child(label)
    }

    fn house_link(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        if !crate::shell::house::is_offered(cx) {
            return None;
        }
        let t = theme(cx);
        Some(
            div()
                .id("house")
                .px(px(12.))
                .py(px(7.))
                .rounded(px(8.))
                .text_size(px(13.5))
                .text_color(t.text_2)
                .cursor_pointer()
                .hover(|s| s.bg(t.panel_2))
                .on_click(|_, _, cx| crate::shell::house::open(cx))
                .child("House ↗"),
        )
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let has_devices = self.signed_in.as_ref().is_some_and(|s| s.devices.is_some());
        div()
            .w(px(SIDEBAR_WIDTH))
            .flex_none()
            .h_full()
            .bg(t.bg_2)
            .border_r_1()
            .border_color(t.border)
            .flex()
            .flex_col()
            .gap(px(4.))
            .px(px(12.))
            .pb(px(12.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(6.))
                    .pt(px(18.))
                    .pb(px(12.))
                    .child(match self.logo.clone() {
                        Some(logo) => gpui::img(gpui::ImageSource::Render(logo)).size(px(LOGO_SIZE)).into_any_element(),
                        None => div().size(px(LOGO_SIZE)).rounded(px(8.)).bg(t.accent).into_any_element(),
                    })
                    .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(t.text).child("AgentHub")),
            )
            .when_some(self.signed_in.as_ref().map(|s| s.list.clone()), |d, list| d.child(list))
            .child(div().flex_none().h(px(1.)).bg(t.border).my(px(6.)))
            .child(self.nav(Page::Chats, cx))
            .when(has_devices, |d| d.child(self.nav(Page::Devices, cx)))
            .child(self.nav(Page::Notifications, cx))
            .child(self.nav(Page::Settings, cx))
            .children(self.house_link(cx))
    }

    fn main(&self) -> AnyElement {
        let Some(parts) = &self.signed_in else {
            return match &self.sign_in {
                Some(view) => view.clone().into_any_element(),
                None => div().into_any_element(),
            };
        };
        let view = match self.page {
            Page::Chats => Some(parts.page.clone().into()),
            Page::Devices => parts.devices.clone(),
            Page::Notifications => parts.notifications.clone(),
            Page::Settings => parts.settings.clone(),
        };
        view.map_or_else(|| parts.page.clone().into_any_element(), |v: AnyView| v.into_any_element())
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (bg, text, font) = (t.bg, t.text, t.font.clone());
        let signed_in = self.signed_in.is_some();
        div()
            .size_full()
            .flex()
            .bg(bg)
            .text_color(text)
            .font_family(font)
            .when(signed_in, |d| d.child(self.sidebar(cx)))
            .child(div().flex_1().min_w_0().h_full().child(self.main()))
    }
}
