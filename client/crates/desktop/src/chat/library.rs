//! The signed-in person's projects and conversations, the state of the connection to the server, search, and
//! what the composer keeps between conversations. One [`Library`] per sign-in, kept as a gpui global so it outlives
//! the main window (closing the window keeps the app running).

use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

use agenthub_core::{
    Client, ConnectionState, ConversationChange, Event, TurnChange,
    api::{AccountChoice, Conversation, Project, SearchHit, Turn},
};
use gpui::{App, AppContext, Context, Entity, EventEmitter, Global, SharedString, Task};

use crate::{
    logging::CONNECTION_TARGET,
    shell::{Session, session::ClientId},
};

/// Waits this long after the last keystroke before searching.
const SEARCH_DELAY: Duration = Duration::from_millis(250);
/// How often the server is asked whether it can be reached while the device link is down.
const PROBE_INTERVAL: Duration = Duration::from_secs(10);

/// Something fetched from the server: still coming, there, or failed with a message for the person.
#[derive(Clone, Debug)]
pub enum Loadable<T> {
    Loading,
    Ready(T),
    Failed(SharedString),
}

impl<T> Loadable<T> {
    /// The answer to a refresh. What is shown stays when the request did not get to the server: the chat's notice
    /// says so, and the list comes back with the connection.
    fn refreshed(self, result: agenthub_core::Result<T>) -> Self {
        if matches!(self, Loadable::Ready(_)) && Reach::of(&result) != Reach::Reachable {
            return self;
        }
        Loadable::from_result(result)
    }

    fn from_result(result: agenthub_core::Result<T>) -> Self {
        match result {
            Ok(value) => Loadable::Ready(value),
            Err(e) => Loadable::Failed(e.to_string().into()),
        }
    }
}

/// Whether the chat's requests get to the server.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Reach {
    Reachable,
    /// No answer: the chat shows what this computer has kept.
    Unreachable,
    /// Cloudflare in front of the server answers with its browser check instead; `app_key_sent`: although the app key
    /// was sent (so it is the wrong one).
    CloudflareChallenge { app_key_sent: bool },
}

impl Reach {
    /// What the last request to find out says.
    fn of<T>(answer: &agenthub_core::Result<T>) -> Self {
        match answer {
            Err(e) if e.is_no_answer() => Reach::Unreachable,
            Err(agenthub_core::Error::CloudflareChallenge { app_key_sent }) => Reach::CloudflareChallenge { app_key_sent: *app_key_sent },
            _ => Reach::Reachable,
        }
    }
}

/// What the library tells the open conversation.
#[derive(Clone, Debug)]
pub enum LibraryEvent {
    Turn { conversation: String, turn: Arc<Turn> },
    Conversation { id: String, change: ConversationChange },
    /// The conversation was deleted (here or elsewhere).
    Removed { id: String },
}

pub struct Library {
    client: Client,
    projects: Loadable<Vec<Project>>,
    conversations: HashMap<String, Loadable<Vec<Conversation>>>,
    expanded: HashSet<String>,
    /// What the last request made to find out says; anything but reachable shows a notice and stops sending. The
    /// device link's state alone says nothing about the chat: servers before device support have no device link at
    /// all, and the chat works over plain requests either way.
    reach: Reach,
    /// The device link's last state, so the log shows only changes.
    link: Option<ConnectionState>,
    /// Asks the server now and then while the device link is down.
    probing: Option<Task<()>>,
    search: Option<(SharedString, Loadable<Vec<SearchHit>>)>,
    search_task: Option<Task<()>>,
    drafts: HashMap<String, SharedString>,
    /// The account, model and effort the composer answers with; the same for every conversation, as on the website.
    choice: Option<AccountChoice>,
}

impl EventEmitter<LibraryEvent> for Library {}

/// The library of the current sign-in, with the session client it belongs to.
struct CurrentLibrary {
    client: ClientId,
    library: Entity<Library>,
}

impl Global for CurrentLibrary {}

/// The library of the signed-in person, if someone is signed in.
pub fn current(cx: &App) -> Option<Entity<Library>> {
    cx.try_global::<CurrentLibrary>().map(|l| l.library.clone())
}

/// Makes the library follow the session: a new one for each new sign-in's client, none while signed out.
pub fn sync_with_session(cx: &mut App) -> Option<Entity<Library>> {
    let Some((id, client)) = Session::client_id(cx).zip(Session::client(cx)) else {
        if cx.has_global::<CurrentLibrary>() {
            cx.remove_global::<CurrentLibrary>();
        }
        return None;
    };
    if let Some(current) = cx.try_global::<CurrentLibrary>().filter(|c| c.client == id) {
        return Some(current.library.clone());
    }
    let library = cx.new(|cx| {
        let mut library = Library::new(client);
        library.refresh_projects(cx);
        library
    });
    cx.set_global(CurrentLibrary { client: id, library: library.clone() });
    Some(library)
}

/// A core event, on the UI thread.
pub fn on_event(event: &Event, cx: &mut App) {
    if let Some(library) = current(cx) {
        library.update(cx, |library, cx| library.on_event(event, cx));
    }
}

impl Library {
    fn new(client: Client) -> Self {
        Self {
            client,
            projects: Loadable::Loading,
            conversations: HashMap::new(),
            expanded: HashSet::new(),
            reach: Reach::Reachable,
            link: None,
            probing: None,
            search: None,
            search_task: None,
            drafts: HashMap::new(),
            choice: None,
        }
    }

    pub fn client(&self) -> &Client {
        &self.client
    }

    pub fn projects(&self) -> &Loadable<Vec<Project>> {
        &self.projects
    }

    pub fn conversations(&self, project: &str) -> Option<&Loadable<Vec<Conversation>>> {
        self.conversations.get(project)
    }

    pub fn is_expanded(&self, project: &str) -> bool {
        self.expanded.contains(project)
    }

    pub fn reach(&self) -> Reach {
        self.reach
    }

    /// The chat's requests do not get to the server: it shows what this computer has kept and sends nothing.
    pub fn is_offline(&self) -> bool {
        self.reach != Reach::Reachable
    }

    pub fn search(&self) -> Option<&(SharedString, Loadable<Vec<SearchHit>>)> {
        self.search.as_ref()
    }

    pub fn draft(&self, conversation: &str) -> Option<&SharedString> {
        self.drafts.get(conversation)
    }

    pub fn set_draft(&mut self, conversation: String, text: SharedString) {
        if text.trim().is_empty() {
            self.drafts.remove(&conversation);
        } else {
            self.drafts.insert(conversation, text);
        }
    }

    pub fn choice(&self) -> Option<&AccountChoice> {
        self.choice.as_ref()
    }

    pub fn set_choice(&mut self, choice: AccountChoice, cx: &mut Context<Self>) {
        self.choice = Some(choice);
        cx.notify();
    }

    pub fn project(&self, id: &str) -> Option<&Project> {
        match &self.projects {
            Loadable::Ready(projects) => projects.iter().find(|p| p.id == id),
            _ => None,
        }
    }

    /// The conversation with this id among the lists loaded so far.
    pub fn find_conversation(&self, id: &str) -> Option<&Conversation> {
        self.conversations.values().filter_map(|l| match l {
            Loadable::Ready(list) => Some(list),
            _ => None,
        })
        .flatten()
        .find(|c| c.id == id)
    }

    /// Finds a conversation by id: among the lists loaded, else by listing every project's conversations.
    pub fn locate(&mut self, id: &str, cx: &mut Context<Self>) -> Task<agenthub_core::Result<Option<Conversation>>> {
        if let Some(found) = self.find_conversation(id) {
            return Task::ready(Ok(Some(found.clone())));
        }
        let (client, id) = (self.client.clone(), id.to_owned());
        cx.spawn(async move |this, cx| {
            for project in client.projects().await? {
                let list = client.conversations(&project.id).await?;
                if let Some(found) = list.iter().find(|c| c.id == id).cloned() {
                    this.update(cx, |this, cx| {
                        this.conversations.insert(project.id.clone(), Loadable::Ready(list));
                        this.reveal_project(&project.id, cx);
                    })
                    .ok();
                    return Ok(Some(found));
                }
            }
            Ok(None)
        })
    }

    pub fn refresh_projects(&mut self, cx: &mut Context<Self>) {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            let result = client.projects().await;
            this.update(cx, |this, cx| {
                if let Ok(projects) = &result
                    && this.expanded.is_empty()
                    && let Some(first) = projects.first()
                {
                    this.expanded.insert(first.id.clone());
                }
                let expanded: Vec<String> = this.expanded.iter().cloned().collect();
                this.note_answer(&result, cx);
                this.projects = std::mem::replace(&mut this.projects, Loadable::Loading).refreshed(result);
                for project in expanded {
                    this.refresh_conversations(&project, cx);
                }
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn refresh_conversations(&mut self, project: &str, cx: &mut Context<Self>) {
        let (client, project) = (self.client.clone(), project.to_owned());
        self.conversations.entry(project.clone()).or_insert(Loadable::Loading);
        cx.spawn(async move |this, cx| {
            let result = client.conversations(&project).await;
            this.update(cx, |this, cx| {
                this.note_answer(&result, cx);
                let shown = this.conversations.remove(&project).unwrap_or(Loadable::Loading);
                this.conversations.insert(project, shown.refreshed(result));
                cx.notify();
            })
            .ok();
        })
        .detach();
    }

    pub fn toggle_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if !self.expanded.remove(project) {
            self.expanded.insert(project.to_owned());
            self.refresh_conversations(project, cx);
        }
        cx.notify();
    }

    /// Makes sure the conversations of `project` are listed and shown.
    pub fn reveal_project(&mut self, project: &str, cx: &mut Context<Self>) {
        if self.expanded.insert(project.to_owned()) || !self.conversations.contains_key(project) {
            self.refresh_conversations(project, cx);
        }
        cx.notify();
    }

    pub fn create_conversation(&mut self, project: &str, cx: &mut Context<Self>) -> Task<agenthub_core::Result<Conversation>> {
        let (client, project) = (self.client.clone(), project.to_owned());
        cx.spawn(async move |this, cx| {
            let conversation = client.create_conversation(&project, None).await?;
            this.update(cx, |this, cx| this.refresh_conversations(&project, cx)).ok();
            Ok(conversation)
        })
    }

    pub fn rename(&mut self, id: &str, title: &str, cx: &mut Context<Self>) -> Task<agenthub_core::Result<Conversation>> {
        let (client, id, title) = (self.client.clone(), id.to_owned(), title.to_owned());
        cx.spawn(async move |this, cx| {
            let renamed = client.rename_conversation(&id, &title).await?;
            let project = renamed.project_id.clone();
            this.update(cx, |this, cx| this.refresh_conversations(&project, cx)).ok();
            Ok(renamed)
        })
    }

    pub fn delete(&mut self, conversation: &Conversation, cx: &mut Context<Self>) -> Task<agenthub_core::Result<()>> {
        let (client, id, project) = (self.client.clone(), conversation.id.clone(), conversation.project_id.clone());
        cx.spawn(async move |this, cx| {
            client.delete_conversation(&id).await?;
            this.update(cx, |this, cx| {
                this.drafts.remove(&id);
                this.refresh_conversations(&project, cx);
                this.refresh_projects(cx);
                cx.emit(LibraryEvent::Removed { id });
            })
            .ok();
            Ok(())
        })
    }

    /// Searches the server for `query` once typing pauses; an empty query ends the search.
    pub fn set_search(&mut self, query: SharedString, cx: &mut Context<Self>) {
        if query.trim().is_empty() {
            self.search = None;
            self.search_task = None;
            cx.notify();
            return;
        }
        self.search = Some((query.clone(), Loadable::Loading));
        let client = self.client.clone();
        self.search_task = Some(cx.spawn(async move |this, cx| {
            cx.background_executor().timer(SEARCH_DELAY).await;
            let result = client.search(query.trim()).await;
            this.update(cx, |this, cx| {
                this.note_answer(&result, cx);
                if this.search.as_ref().is_some_and(|(q, _)| *q == query) {
                    this.search = Some((query, Loadable::from_result(result)));
                    cx.notify();
                }
            })
            .ok();
        }));
        cx.notify();
    }

    fn on_event(&mut self, event: &Event, cx: &mut Context<Self>) {
        match event {
            Event::Connection(state) => self.connection_changed(state.clone(), cx),
            Event::Conversation { id, change } => cx.emit(LibraryEvent::Conversation { id: id.clone(), change: change.clone() }),
            Event::Turn { conversation, turn, change } => {
                if matches!(change, TurnChange::Finished(_))
                    && let Some(project) = self.find_conversation(conversation).map(|c| c.project_id.clone())
                {
                    self.refresh_conversations(&project, cx);
                }
                cx.emit(LibraryEvent::Turn { conversation: conversation.clone(), turn: turn.clone() });
            }
            _ => {}
        }
    }

    fn connection_changed(&mut self, state: ConnectionState, cx: &mut Context<Self>) {
        if self.link.as_ref() != Some(&state) {
            log::info!(target: CONNECTION_TARGET, "device link: {state:?}");
            self.link = Some(state.clone());
        }
        match state {
            ConnectionState::Online => {
                self.probing = None;
                self.set_reach(Reach::Reachable, cx);
            }
            ConnectionState::CloudflareChallenge { app_key_sent } => self.set_reach(Reach::CloudflareChallenge { app_key_sent }, cx),
            _ => {}
        }
        if state != ConnectionState::Online && self.probing.is_none() {
            self.probing = Some(self.probe(cx));
        }
        cx.notify();
    }

    /// Asks the server for the signed-in person every [`PROBE_INTERVAL`] until the device link is back; whether it
    /// answers is whether the chat is online.
    fn probe(&self, cx: &mut Context<Self>) -> Task<()> {
        let client = self.client.clone();
        cx.spawn(async move |this, cx| {
            loop {
                let reach = Reach::of(&client.me().await);
                let Ok(()) = this.update(cx, |this, cx| this.set_reach(reach, cx)) else { return };
                cx.background_executor().timer(PROBE_INTERVAL).await;
            }
        })
    }

    /// A request of the library's own that did not get to the server shows it at once and starts asking now and then,
    /// also when no device link would tell (servers without one).
    fn note_answer<T>(&mut self, answer: &agenthub_core::Result<T>, cx: &mut Context<Self>) {
        let reach = Reach::of(answer);
        if reach == Reach::Reachable {
            return;
        }
        self.set_reach(reach, cx);
        if self.probing.is_none() {
            self.probing = Some(self.probe(cx));
        }
    }

    fn set_reach(&mut self, reach: Reach, cx: &mut Context<Self>) {
        if self.reach == reach {
            return;
        }
        self.reach = reach;
        log::info!(target: CONNECTION_TARGET, "chat requests: {reach:?}");
        if reach == Reach::Reachable {
            self.refresh_projects(cx);
        }
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use agenthub_core::Error;

    use super::{Loadable, Reach};

    #[test]
    fn a_refresh_that_cannot_reach_the_server_keeps_the_list_shown() {
        let blocked = Error::CloudflareChallenge { app_key_sent: true };
        assert!(matches!(Loadable::Ready(vec![1]).refreshed(Err(blocked.clone())), Loadable::Ready(list) if list == [1]));
        assert!(matches!(Loadable::<Vec<i32>>::Loading.refreshed(Err(blocked)), Loadable::Failed(_)), "nothing to keep");
        let refused = Error::Server { status: 500, message: "broken".into() };
        assert!(matches!(Loadable::Ready(vec![1]).refreshed(Err(refused)), Loadable::Failed(_)), "the server answered");
        assert!(matches!(Loadable::Ready(vec![1]).refreshed(Ok(vec![2])), Loadable::Ready(list) if list == [2]));
    }

    #[test]
    fn the_answer_to_a_probe_says_how_far_requests_get() {
        assert_eq!(Reach::of(&Ok(())), Reach::Reachable);
        assert_eq!(Reach::of::<()>(&Err(Error::Network("refused".into()))), Reach::Unreachable);
        assert_eq!(Reach::of::<()>(&Err(Error::TimedOut)), Reach::Unreachable, "a server that stalls reads as unreachable");
        assert_eq!(
            Reach::of::<()>(&Err(Error::CloudflareChallenge { app_key_sent: true })),
            Reach::CloudflareChallenge { app_key_sent: true }
        );
        let refused = Error::Server { status: 500, message: "broken".into() };
        assert_eq!(Reach::of::<()>(&Err(refused)), Reach::Reachable, "the server answered, so the chat is online");
    }
}
