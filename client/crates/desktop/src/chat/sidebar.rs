//! The conversations in the sidebar, after web/src/components/Sidebar.jsx: search, a new conversation, and the
//! projects with their conversations.

use agenthub_core::api::{Conversation, Project, SearchHit};
use gpui::{
    AnyElement, AppContext, Context, Entity, EventEmitter, FontWeight, InteractiveElement, IntoElement, ParentElement,
    Render, SharedString, StatefulInteractiveElement, Styled, Subscription, Window, div, prelude::FluentBuilder, px,
};
use gpui_component::input::{Input, InputEvent, InputState};

use super::library::{Library, Loadable};
use crate::theme::{Theme, size, theme};

/// What the person picked in the list.
#[derive(Clone, Debug)]
pub enum ListEvent {
    Open(Conversation),
    /// A search result: only the conversation's id and project are known.
    OpenById(String),
    New { project: String },
}

pub struct ConversationList {
    library: Entity<Library>,
    search: Entity<InputState>,
    /// The open conversation, highlighted.
    active: Option<String>,
    _subscriptions: Vec<Subscription>,
}

impl EventEmitter<ListEvent> for ConversationList {}

impl ConversationList {
    pub fn new(library: Entity<Library>, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let search = cx.new(|cx| InputState::new(window, cx).placeholder("Search conversations"));
        let subscriptions = vec![
            cx.subscribe_in(&search, window, |this, search, event: &InputEvent, _, cx| {
                if let InputEvent::Change = event {
                    let query = search.read(cx).value();
                    this.library.update(cx, |library, cx| library.set_search(query, cx));
                }
            }),
            cx.observe(&library, |_, _, cx| cx.notify()),
        ];
        Self { library, search, active: None, _subscriptions: subscriptions }
    }

    /// Types `query` into the search field, as the person would.
    #[cfg(all(debug_assertions, feature = "window-pictures"))]
    pub fn search_for(&mut self, query: &str, window: &mut Window, cx: &mut Context<Self>) {
        self.search.update(cx, |input, cx| input.set_value(query, window, cx));
        self.library.update(cx, |library, cx| library.set_search(query.to_owned().into(), cx));
    }

    pub fn set_active(&mut self, conversation: Option<String>, cx: &mut Context<Self>) {
        if self.active != conversation {
            self.active = conversation;
            cx.notify();
        }
    }

    /// The project a new conversation goes into: the open conversation's, else the first.
    fn project_for_new(&self, cx: &gpui::App) -> Option<String> {
        let library = self.library.read(cx);
        let active = self.active.as_ref().and_then(|id| library.find_conversation(id)).map(|c| c.project_id.clone());
        active.or_else(|| match library.projects() {
            Loadable::Ready(projects) => projects.first().map(|p| p.id.clone()),
            _ => None,
        })
    }

    fn new_button(&self, t: &Theme, cx: &mut Context<Self>) -> impl IntoElement {
        let project = self.project_for_new(cx);
        div()
            .id("new-conversation")
            .px(px(10.))
            .py(px(7.))
            .rounded(px(8.))
            .bg(t.accent)
            .text_color(gpui::white())
            .text_size(px(13.))
            .font_weight(FontWeight::SEMIBOLD)
            .when(project.is_none(), |d| d.opacity(0.5))
            .when_some(project, |d, project| {
                d.cursor_pointer().on_click(cx.listener(move |_, _, _, cx| cx.emit(ListEvent::New { project: project.clone() })))
            })
            .child("+ New conversation")
    }

    fn message(text: impl Into<SharedString>, t: &Theme) -> AnyElement {
        div().px(px(8.)).py(px(6.)).text_size(px(size::SMALL)).text_color(t.muted).child(text.into()).into_any_element()
    }

    fn retry(id: &'static str, t: &Theme) -> gpui::Stateful<gpui::Div> {
        div().id(id).px(px(8.)).text_size(px(size::SMALL)).text_color(t.accent).cursor_pointer().child("Retry")
    }

    fn search_results(&self, hits: &Loadable<Vec<SearchHit>>, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        match hits {
            Loadable::Loading => vec![Self::message("Searching…", t)],
            Loadable::Failed(e) => vec![Self::message(format!("Search failed: {e}"), t)],
            Loadable::Ready(hits) if hits.is_empty() => vec![Self::message("Nothing found.", t)],
            Loadable::Ready(hits) => hits
                .iter()
                .enumerate()
                .map(|(i, hit)| {
                    let id = hit.conversation_id.clone();
                    let active = self.active.as_deref() == Some(id.as_str());
                    div()
                        .id(("search-hit", i))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .cursor_pointer()
                        .when(active, |d| d.bg(t.accent_soft))
                        .hover(|s| s.bg(t.panel_2))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ListEvent::OpenById(id.clone()))))
                        .child(div().text_size(px(13.)).text_color(t.text).truncate().child(hit.title.clone()))
                        .child(div().text_size(px(11.)).text_color(t.muted).truncate().child(hit.project_name.clone()))
                        .into_any_element()
                })
                .collect(),
        }
    }

    fn project_rows(&self, projects: &[Project], t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let mut rows = Vec::new();
        for (i, project) in projects.iter().enumerate() {
            let expanded = self.library.read(cx).is_expanded(&project.id);
            let (toggle_id, new_id) = (project.id.clone(), project.id.clone());
            rows.push(
                div()
                    .id(("project", i))
                    .flex()
                    .items_center()
                    .gap(px(6.))
                    .px(px(6.))
                    .py(px(5.))
                    .rounded(px(6.))
                    .cursor_pointer()
                    .hover(|s| s.bg(t.panel_2))
                    .on_click(cx.listener(move |this, _, _, cx| this.library.update(cx, |l, cx| l.toggle_project(&toggle_id, cx))))
                    .child(div().text_size(px(11.)).text_color(t.muted).child(if expanded { "▾" } else { "▸" }))
                    .child(div().flex_1().min_w_0().truncate().text_size(px(13.)).text_color(t.text_2).child(project.name.clone()))
                    .child(
                        div()
                            .id(("new-in-project", i))
                            .px(px(4.))
                            .text_color(t.muted)
                            .hover(|s| s.text_color(t.text))
                            .on_click(cx.listener(move |_, _, _, cx| {
                                cx.stop_propagation();
                                cx.emit(ListEvent::New { project: new_id.clone() });
                            }))
                            .child("+"),
                    )
                    .into_any_element(),
            );
            if expanded {
                rows.extend(self.conversation_rows(project, t, cx));
            }
        }
        rows
    }

    fn conversation_rows(&self, project: &Project, t: &Theme, cx: &mut Context<Self>) -> Vec<AnyElement> {
        let list = self.library.read(cx).conversations(&project.id).cloned();
        match list {
            None | Some(Loadable::Loading) => vec![Self::message("Loading…", t)],
            Some(Loadable::Failed(e)) => {
                let id = project.id.clone();
                vec![div()
                    .child(Self::message(format!("Couldn't load: {e}"), t))
                    .child(Self::retry("retry-conversations", t).on_click(cx.listener(move |this, _, _, cx| {
                        this.library.update(cx, |l, cx| l.refresh_conversations(&id, cx))
                    })))
                    .into_any_element()]
            }
            Some(Loadable::Ready(list)) if list.is_empty() => vec![Self::message("No conversations yet.", t)],
            Some(Loadable::Ready(list)) => list
                .into_iter()
                .map(|conversation| {
                    let active = self.active.as_deref() == Some(conversation.id.as_str());
                    let title = if conversation.title.is_empty() { "New conversation".to_owned() } else { conversation.title.clone() };
                    let element_id = SharedString::from(format!("conversation-{}", conversation.id));
                    div()
                        .id(element_id)
                        .ml(px(16.))
                        .px(px(8.))
                        .py(px(5.))
                        .rounded(px(6.))
                        .truncate()
                        .text_size(px(13.))
                        .cursor_pointer()
                        .text_color(if active { t.text } else { t.text_2 })
                        .when(active, |d| d.bg(t.accent_soft))
                        .hover(|s| s.bg(t.panel_2))
                        .on_click(cx.listener(move |_, _, _, cx| cx.emit(ListEvent::Open(conversation.clone()))))
                        .child(title)
                        .into_any_element()
                })
                .collect(),
        }
    }
}

impl Render for ConversationList {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let search = self.library.read(cx).search().cloned();
        let projects = self.library.read(cx).projects().clone();
        let rows: Vec<AnyElement> = match (&search, &projects) {
            (Some((_, hits)), _) => self.search_results(hits, &t, cx),
            (None, Loadable::Loading) => vec![Self::message("Loading projects…", &t)],
            (None, Loadable::Failed(e)) => vec![div()
                .child(Self::message(format!("Couldn't load projects: {e}"), &t))
                .child(Self::retry("retry-projects", &t).on_click(cx.listener(|this, _, _, cx| this.library.update(cx, |l, cx| l.refresh_projects(cx)))))
                .into_any_element()],
            (None, Loadable::Ready(projects)) if projects.is_empty() => vec![Self::message("No projects yet. Create one on the website.", &t)],
            (None, Loadable::Ready(projects)) => self.project_rows(projects, &t, cx),
        };
        div()
            .flex()
            .flex_col()
            .gap(px(6.))
            .flex_1()
            .min_h_0()
            .child(self.new_button(&t, cx))
            .child(Input::new(&self.search).cleanable(true))
            .child(div().id("conversation-list").flex_1().min_h_0().overflow_y_scroll().flex().flex_col().gap(px(1.)).children(rows))
    }
}
