//! The main window's frame, after `.app`, `.sidebar` and `.main` in web/src/styles.css: a sidebar with the brand and
//! the pages, and the page itself. The devices page and the live assistant come from `crate::devices`, which
//! registers them with [`DevicesHooks::register`] at start.

use gpui::{
    AnyView, App, Context, FontWeight, Global, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Window, div, prelude::FluentBuilder, px,
};

use std::rc::Rc;

use crate::theme::{size, theme};

const SIDEBAR_WIDTH: f32 = 272.0;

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
    #[expect(dead_code, reason = "called by crate::devices::init, which DesktopDevices is writing")]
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
}

impl Page {
    fn label(self) -> &'static str {
        match self {
            Page::Chats => "Chats",
            Page::Devices => "Devices",
        }
    }
}

pub struct Shell {
    page: Page,
    devices: Option<AnyView>,
}

impl Shell {
    pub fn new(window: &mut Window, cx: &mut Context<Self>) -> Self {
        Self { page: Page::Chats, devices: DevicesHooks::page(window, cx) }
    }

    fn nav(&self, page: Page, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let active = self.page == page;
        div()
            .id(SharedString::from(page.label()))
            .px(px(12.))
            .py(px(7.))
            .rounded(px(8.))
            .text_size(px(13.5))
            .cursor_pointer()
            .text_color(if active { t.text } else { t.text_2 })
            .when(active, |d| d.bg(t.panel_3))
            .hover(|s| s.bg(t.panel_2))
            .on_click(cx.listener(move |this, _, _, cx| {
                this.page = page;
                cx.notify();
            }))
            .child(page.label())
    }

    fn sidebar(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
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
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap(px(10.))
                    .px(px(6.))
                    .pt(px(18.))
                    .pb(px(12.))
                    .child(div().size(px(28.)).rounded(px(8.)).bg(t.accent))
                    .child(div().text_size(px(16.)).font_weight(FontWeight::BOLD).text_color(t.text).child("AgentHub")),
            )
            .child(self.nav(Page::Chats, cx))
            .when(self.devices.is_some(), |d| d.child(self.nav(Page::Devices, cx)))
    }

    fn main(&self, cx: &mut Context<Self>) -> gpui::AnyElement {
        let t = theme(cx);
        match (self.page, &self.devices) {
            (Page::Devices, Some(view)) => view.clone().into_any_element(),
            _ => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .text_size(px(size::BODY))
                .text_color(t.muted)
                .child("Sign in to see your conversations.")
                .into_any_element(),
        }
    }
}

impl Render for Shell {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        let (bg, text, font) = (t.bg, t.text, t.font.clone());
        div()
            .size_full()
            .flex()
            .bg(bg)
            .text_color(text)
            .font_family(font)
            .child(self.sidebar(cx))
            .child(div().flex_1().min_w_0().h_full().child(self.main(cx)))
    }
}
