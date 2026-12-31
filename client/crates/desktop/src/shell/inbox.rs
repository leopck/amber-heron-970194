//! The notification list inside the app: the server's notifications, newest first, unread ones marked. A click
//! opens what the notification is about, as a click on the system alert does.

use agenthub_core::api::{Notification, NotificationFilter};
use gpui::{
    AsyncApp, Context, FontWeight, InteractiveElement, IntoElement, ParentElement, Render, SharedString,
    StatefulInteractiveElement, Styled, Subscription, Task, WeakEntity, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::button::Button;

use super::{Session, notifications, notify};
use crate::{
    devices::widgets::{dot, muted},
    theme::{size, theme},
};

const PAGE_WIDTH: f32 = 720.0;
const BODY_EXCERPT: usize = 200;

enum List {
    Loading,
    Loaded(Vec<Notification>),
    Failed(SharedString),
}

pub struct NotificationsPage {
    list: List,
    shown_unread: u32,
    loading: Option<Task<()>>,
    _session: Subscription,
}

impl NotificationsPage {
    pub fn new(_: &mut Window, cx: &mut Context<Self>) -> Self {
        let session = cx.observe_global::<Session>(|this: &mut Self, cx| {
            // A new notification raises the unread count; reading one lowers it.
            if Session::unread(cx) != this.shown_unread {
                this.reload(cx);
            }
        });
        let mut page = Self { list: List::Loading, shown_unread: Session::unread(cx), loading: None, _session: session };
        page.reload(cx);
        page
    }

    /// A list of made-up notifications that never reloads, for `--shell-pictures`.
    #[cfg(feature = "window-pictures")]
    pub fn with_items(items: Vec<Notification>, cx: &mut Context<Self>) -> Self {
        let session = cx.observe_global::<Session>(|_, _| {});
        Self { list: List::Loaded(items), shown_unread: Session::unread(cx), loading: None, _session: session }
    }

    fn reload(&mut self, cx: &mut Context<Self>) {
        self.shown_unread = Session::unread(cx);
        let Some(client) = Session::client(cx) else { return };
        self.loading = Some(cx.spawn(async move |this: WeakEntity<Self>, cx: &mut AsyncApp| {
            let list = match client.notifications(NotificationFilter::All).await {
                Ok(list) => List::Loaded(list.items),
                Err(e) => List::Failed(format!("The notifications cannot be loaded: {e}").into()),
            };
            this.update(cx, |this, cx| {
                this.list = list;
                this.loading = None;
                cx.notify();
            })
            .ok();
        }));
    }

    fn mark_all_read(&mut self, cx: &mut Context<Self>) {
        let Some(client) = Session::client(cx) else { return };
        cx.spawn(async move |_, cx: &mut AsyncApp| match client.read_all_notifications().await {
            Ok(()) => cx.update(super::session::refresh_meta),
            Err(e) => log::error!("marking all notifications read: {e}"),
        })
        .detach();
    }

    fn row(&self, index: usize, notification: &Notification, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let target = notifications::target_of(notification);
        let unread = notification.status.is_unread();
        div()
            .id(("notification", index))
            .flex()
            .gap(px(10.))
            .p(px(12.))
            .rounded(px(10.))
            .border_1()
            .border_color(t.border)
            .bg(if unread { t.bg_2 } else { t.bg })
            .child(div().pt(px(6.)).w(px(8.)).when(unread, |d| d.child(dot(t.accent))))
            .child(
                div()
                    .flex()
                    .flex_col()
                    .gap(px(3.))
                    .min_w_0()
                    .child(
                        div()
                            .text_size(px(size::BODY))
                            .font_weight(if unread { FontWeight::SEMIBOLD } else { FontWeight::NORMAL })
                            .text_color(t.text)
                            .child(notification.title.clone()),
                    )
                    .child(muted(notify::excerpt(&notification.body, BODY_EXCERPT), &t)),
            )
            .when_some(target, |d, target| {
                d.cursor_pointer().hover(move |s| s.bg(t.panel_2)).on_click(move |_, _, cx| notifications::open(target.clone(), cx))
            })
    }
}

impl Render for NotificationsPage {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let body = match &self.list {
            List::Loading => muted("Loading…", &t).into_any_element(),
            List::Failed(problem) => div().text_color(t.err).child(problem.clone()).into_any_element(),
            List::Loaded(items) if items.is_empty() => muted("No notifications.", &t).into_any_element(),
            List::Loaded(items) => {
                let rows: Vec<_> = items.iter().enumerate().map(|(i, n)| self.row(i, n, cx).into_any_element()).collect();
                div().flex().flex_col().gap(px(8.)).children(rows).into_any_element()
            }
        };
        div().id("notifications").size_full().overflow_y_scroll().bg(t.bg).flex().justify_center().pt(px(32.)).child(
            div()
                .w(px(PAGE_WIDTH))
                .flex()
                .flex_col()
                .gap(px(16.))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .justify_between()
                        .child(div().text_size(px(size::H1)).font_weight(FontWeight::BOLD).text_color(t.text).child("Notifications"))
                        .when(Session::unread(cx) > 0, |d| {
                            d.child(Button::new("read-all").label("Mark all read").on_click(cx.listener(|this, _, _, cx| this.mark_all_read(cx))))
                        }),
                )
                .child(body),
        )
    }
}
