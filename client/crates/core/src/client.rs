//! [`Client`]: one person's connection to one AgentHub server. Every async method runs on the client's own
//! runtime, so it can be awaited from any executor (gpui's, Swift's, Kotlin's).
use std::path::Path;
use std::sync::Arc;

use reqwest::Method;
use serde_json::{Value, json};
use url::Url;

use crate::api::{
    Account, AccountChoice, Attachment, Conversation, Device, Download, Image, Meta, Notification,
    NotificationFilter, NotificationList, Part, PixelFormat, Project, SearchHit, Turn, TurnIndex,
    TurnPage, TurnSummary, User,
};
use crate::config::{ClientConfig, PushRegistration};
use crate::device::protocol::{device, notification};
use crate::device::socket::DeviceSocket;
use crate::device::{AgentStopper, RemoteScreen};
use crate::error::{Error, Result};
use crate::event::{ConversationChange, Event};
use crate::host::{DeviceHost, SessionInfo};
use crate::images::Images;
use crate::live::{self, Following, LiveContext};
use crate::net::credentials::{Credentials, WebCookie};
use crate::net::http::{EventSink, Http};
use crate::notifications::Poller;
use crate::revision;
use crate::secret::{FileSecretStore, SecretStore};
use crate::store::Store;
use crate::turns::{self, LiveTurn, turns_from_json};
use crate::wire;
use crate::{download, notifications, upload};

/// Turns per page, as the web reads them.
const PAGE: usize = 30;
const WORKER_THREADS: usize = 2;

/// Cheap to clone; every clone is the same client. Dropping the last one stops its threads.
#[derive(Clone)]
pub struct Client {
    inner: Arc<Inner>,
}

struct Inner {
    runtime: Option<tokio::runtime::Runtime>,
    shared: Arc<Shared>,
}

impl Drop for Inner {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_background();
        }
    }
}

struct Shared {
    live: Arc<LiveContext>,
    socket: DeviceSocket,
    images: Images,
    poller: Arc<Poller>,
}

impl Shared {
    fn http(&self) -> &Http {
        &self.live.http
    }

    fn store(&self) -> &Store {
        &self.live.store
    }

    /// Follows the turns that are still running.
    fn follow_running(&self, turns: &[Arc<Turn>]) {
        for turn in turns.iter().filter(|t| !t.status.is_finished()) {
            live::follow(
                self.live.clone(),
                turn.conversation_id.clone(),
                turn.id.clone(),
            );
        }
    }

    async fn on_blocking<T: Send + 'static>(
        &self,
        work: impl FnOnce(Store) -> Result<T> + Send + 'static,
    ) -> Result<T> {
        let store = self.store().clone();
        tokio::task::spawn_blocking(move || work(store))
            .await
            .map_err(|e| Error::Store(e.to_string()))?
    }
}

/// Uses the server's answer, or the local copy while the server is out of reach.
fn offline_fallback<T>(answer: Result<T>, local: impl FnOnce() -> Result<T>) -> Result<T> {
    match answer {
        Err(e) if e.is_out_of_reach() => local(),
        other => other,
    }
}

/// Clocks of phone and server may differ this much when telling a turn started just now from an older one.
const CLOCK_SLACK_MS: i64 = 120_000;
/// Newest turns looked at for a turn whose start answer was lost.
const RECENT_TURNS: usize = 5;

/// The turn a start request would have created.
struct ExpectedTurn {
    conversation: String,
    /// As the server stores it (trimmed); `None` matches any prompt (a "Continue", or a message of files only).
    prompt: Option<String>,
    not_before_ms: i64,
}

impl ExpectedTurn {
    fn new(conversation: &str, prompt: Option<&str>) -> Self {
        let now_ms = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_millis() as i64);
        Self {
            conversation: conversation.to_string(),
            prompt: prompt
                .map(str::trim)
                .filter(|p| !p.is_empty())
                .map(str::to_string),
            not_before_ms: now_ms - CLOCK_SLACK_MS,
        }
    }

    fn matches(&self, turn: &Value) -> bool {
        let new_enough = turn["created_at"]
            .as_i64()
            .is_some_and(|at| at >= self.not_before_ms);
        let same_prompt = self
            .prompt
            .as_deref()
            .is_none_or(|p| turn["prompt"].as_str() == Some(p));
        new_enough && same_prompt
    }
}

/// The newest turn of the conversation that fits `expected` and was not known here before; `None` when there is
/// none, or the server cannot be asked either.
async fn find_started_turn(shared: &Shared, expected: &ExpectedTurn) -> Option<Value> {
    let path = format!(
        "/api/conversations/{}/turns?limit={RECENT_TURNS}",
        expected.conversation
    );
    let page: Value = shared.http().get(&path).await.ok()?;
    let candidates: Vec<Value> = array(&page, "turns")
        .into_iter()
        .rev()
        .filter(|t| expected.matches(t))
        .collect();
    shared
        .on_blocking(move |store| {
            for turn in candidates {
                if !store.has_turn(turn["id"].as_str().unwrap_or_default())? {
                    return Ok(Some(turn));
                }
            }
            Ok(None)
        })
        .await
        .ok()
        .flatten()
}

/// `accounts`, `mode` and `options` of a new turn, as the web's AccountPicker sends them.
fn account_fields(accounts: &[AccountChoice]) -> Value {
    let ids: Vec<&str> = accounts.iter().map(|a| a.account.as_str()).collect();
    let options: serde_json::Map<String, Value> = accounts
        .iter()
        .filter(|a| a.model.is_some() || a.effort.is_some())
        .map(|a| {
            (
                a.account.clone(),
                json!({"model": a.model, "effort": a.effort}),
            )
        })
        .collect();
    let mode = if accounts.len() > 1 {
        "compare"
    } else {
        "single"
    };
    json!({"accounts": ids, "mode": mode, "options": options})
}

fn array(value: &Value, key: &str) -> Vec<Value> {
    value
        .get(key)
        .and_then(Value::as_array)
        .cloned()
        .unwrap_or_default()
}

impl Client {
    /// Restores the saved login and connects. Sync. `events` is called on the client's threads.
    pub fn new(
        config: ClientConfig,
        events: impl Fn(Event) + Send + Sync + 'static,
    ) -> Result<Self> {
        std::fs::create_dir_all(&config.data_dir)?;
        let secrets: Arc<dyn SecretStore> = config
            .secrets
            .clone()
            .unwrap_or_else(|| Arc::new(FileSecretStore::new(config.data_dir.join("secrets"))));
        let credentials = Arc::new(Credentials::load(secrets)?);
        let app_events: EventSink = Arc::new(events);
        let poller_slot = Arc::new(std::sync::OnceLock::new());
        let events = notifications::filtered(app_events.clone(), poller_slot.clone());
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .worker_threads(WORKER_THREADS)
            .thread_name("agenthub")
            .enable_all()
            .build()?;
        let http = Http::new(config.server.clone(), credentials.clone(), events.clone())?;
        let store = Store::open(&config.data_dir.join("store.sqlite"))?;
        let socket = DeviceSocket::start(
            config.server,
            config.device,
            credentials,
            events.clone(),
            runtime.handle().clone(),
        );
        let images = Images::new(http.clone(), config.data_dir.join("images"));
        let poller = Poller::new(
            http.clone(),
            store.clone(),
            app_events.clone(),
            config.notification_poll,
        );
        let _ = poller_slot.set(poller.clone());
        let reader = poller.clone();
        socket.on_notifications_changed(Arc::new(move || reader.catch_up_now()));
        let asked = http.clone();
        socket.on_bad_gateway_ask(Arc::new(move || {
            let http = asked.clone();
            Box::pin(async move { http.get::<Value>("/api/meta").await.is_ok() })
        }));
        runtime.spawn(poller.clone().run());
        let live = Arc::new(LiveContext {
            http,
            store,
            events: app_events,
            following: Following::default(),
        });
        let shared = Arc::new(Shared {
            live,
            socket,
            images,
            poller,
        });
        Ok(Self {
            inner: Arc::new(Inner {
                runtime: Some(runtime),
                shared,
            }),
        })
    }

    async fn spawn<T: Send + 'static>(
        &self,
        work: impl Future<Output = Result<T>> + Send + 'static,
    ) -> Result<T> {
        let runtime = self.inner.runtime.as_ref().ok_or(Error::Closed)?;
        runtime.spawn(work).await.map_err(|_| Error::Closed)?
    }

    fn shared(&self) -> Arc<Shared> {
        self.inner.shared.clone()
    }

    // ------------------------------------------------------------------------------------------ login

    /// Sync.
    pub fn is_signed_in(&self) -> bool {
        self.inner.shared.http().credentials().is_signed_in()
    }

    /// Sync. The server's address.
    pub fn server(&self) -> Url {
        self.inner.shared.http().server().clone()
    }

    /// Sync. An address on the server, such as an attachment's `url`, for a browser or web view.
    pub fn download_url(&self, path: &str) -> Result<Url> {
        self.inner.shared.http().url(path)
    }

    /// Sync. Where the House is.
    pub fn house_url(&self) -> Result<Url> {
        self.download_url("/house/")
    }

    /// Sync. The cookies a web view needs to open the server's pages signed in.
    pub fn web_cookies(&self) -> Vec<WebCookie> {
        let http = self.inner.shared.http();
        http.credentials().web_cookies(http.server())
    }

    pub async fn login(&self, username: &str, password: &str) -> Result<User> {
        let body = json!({"username": username, "password": password});
        let shared = self.shared();
        self.spawn(async move {
            let answer: Value = shared.http().post("/api/auth/login", &body).await?;
            let user = wire::user(&answer)?;
            let id = user.id.clone();
            if shared
                .on_blocking(move |store| store.belongs_to(&id))
                .await?
            {
                shared.images.clear().await?;
            }
            Ok(user)
        })
        .await
    }

    /// `current` may be `None` while the password is a temporary one.
    pub async fn change_password(&self, current: Option<&str>, new: &str) -> Result<User> {
        let body = json!({"currentPassword": current, "newPassword": new});
        let shared = self.shared();
        self.spawn(async move {
            wire::user(
                &shared
                    .http()
                    .json(Method::PATCH, "/api/me", Some(&body))
                    .await?,
            )
        })
        .await
    }

    /// Tells the server to send no more pushes here, signs out, and forgets everything of this login kept here:
    /// conversations, turns and pictures.
    pub async fn logout(&self) -> Result<()> {
        let shared = self.shared();
        self.spawn(async move {
            // The device connects once more with this login to say `push: null`, now or as soon as it can.
            if let Some(session) = shared.http().credentials().session_value() {
                shared
                    .http()
                    .credentials()
                    .set_pending_push_clear(Some(&session))?;
            }
            if let Err(e) = shared
                .http()
                .post::<Value>("/api/auth/logout", &json!({}))
                .await
            {
                log::info!("the server did not hear the logout: {e}");
            }
            shared.http().sign_out_locally()?;
            shared.on_blocking(|store| store.clear()).await?;
            shared.images.clear().await
        })
        .await
    }

    /// The app key for this server (`None` forgets it): a long random value its owner set up in a Cloudflare rule so
    /// the app skips Cloudflare's browser check. Kept with the login, sent as `X-AgentHub-App-Key` only to the
    /// server's own origin and only over https (or to this computer). AgentHub's own login is still needed.
    /// Ask for it when [`Error::CloudflareChallenge`] or [`crate::ConnectionState::CloudflareChallenge`] arrives.
    pub async fn set_app_key(&self, key: Option<&str>) -> Result<()> {
        let key = key
            .map(str::trim)
            .filter(|k| !k.is_empty())
            .map(str::to_string);
        let shared = self.shared();
        self.spawn(async move { shared.http().credentials().set_app_key(key.as_deref()) })
            .await
    }

    /// Sync. Whether an app key is kept for this server (the key itself is never handed out).
    pub fn has_app_key(&self) -> bool {
        self.inner.shared.http().credentials().has_app_key()
    }

    /// The `CF_Authorization` cookie from the Cloudflare Access login in a web view.
    pub async fn set_access_cookie(&self, value: &str) -> Result<()> {
        let value = value.to_string();
        let shared = self.shared();
        self.spawn(async move { shared.http().credentials().set_access(Some(&value)) })
            .await
    }

    pub async fn me(&self) -> Result<User> {
        let shared = self.shared();
        self.spawn(async move { wire::user(&shared.http().get::<Value>("/api/me").await?) })
            .await
    }

    pub async fn meta(&self) -> Result<Meta> {
        let shared = self.shared();
        self.spawn(async move { wire::meta(&shared.http().get::<Value>("/api/meta").await?) })
            .await
    }

    pub async fn accounts(&self) -> Result<Vec<Account>> {
        Ok(self.meta().await?.accounts)
    }

    // ------------------------------------------------------------------------------------------ projects

    pub async fn projects(&self) -> Result<Vec<Project>> {
        let shared = self.shared();
        self.spawn(async move {
            let answer = shared.http().get::<Value>("/api/projects").await;
            let list = match answer {
                Ok(list) => {
                    let rows = list.as_array().cloned().unwrap_or_default();
                    shared
                        .on_blocking(move |store| store.save_projects(&rows))
                        .await?;
                    list
                }
                Err(e) => {
                    offline_fallback(Err(e), || Ok(Value::Array(shared.store().projects()?)))?
                }
            };
            wire::projects(&list)
        })
        .await
    }

    pub async fn create_project(&self, name: &str) -> Result<Project> {
        let body = json!({"name": name});
        let shared = self.shared();
        self.spawn(async move {
            wire::project(&shared.http().post::<Value>("/api/projects", &body).await?)
        })
        .await
    }

    pub async fn conversations(&self, project: &str) -> Result<Vec<Conversation>> {
        let project = project.to_string();
        let shared = self.shared();
        self.spawn(async move {
            let answer = shared
                .http()
                .get::<Value>(&format!("/api/projects/{project}/conversations"))
                .await;
            let list = match answer {
                Ok(list) => {
                    let rows = list.as_array().cloned().unwrap_or_default();
                    let id = project.clone();
                    shared
                        .on_blocking(move |store| store.save_conversations(&id, &rows))
                        .await?;
                    list
                }
                Err(e) => offline_fallback(Err(e), || {
                    Ok(Value::Array(shared.store().conversations(&project)?))
                })?,
            };
            wire::conversations(&list)
        })
        .await
    }

    pub async fn create_conversation(
        &self,
        project: &str,
        title: Option<&str>,
    ) -> Result<Conversation> {
        let path = format!("/api/projects/{project}/conversations");
        let body = json!({"title": title});
        let shared = self.shared();
        self.spawn(async move {
            let answer: Value = shared.http().post(&path, &body).await?;
            let row = answer.clone();
            shared
                .on_blocking(move |store| store.save_conversation(&row))
                .await?;
            wire::conversation(&answer)
        })
        .await
    }

    pub async fn rename_conversation(&self, id: &str, title: &str) -> Result<Conversation> {
        let path = format!("/api/conversations/{id}");
        let body = json!({"title": title});
        let shared = self.shared();
        self.spawn(async move {
            let answer: Value = shared
                .http()
                .json(Method::PATCH, &path, Some(&body))
                .await?;
            let row = answer.clone();
            shared
                .on_blocking(move |store| store.save_conversation(&row))
                .await?;
            wire::conversation(&answer)
        })
        .await
    }

    /// Deletes the conversation on the server and here. The server refuses while a turn of it runs.
    pub async fn delete_conversation(&self, id: &str) -> Result<()> {
        let id = id.to_string();
        let shared = self.shared();
        self.spawn(async move {
            shared
                .http()
                .json::<Value>(
                    Method::DELETE,
                    &format!("/api/conversations/{id}"),
                    None::<&()>,
                )
                .await?;
            shared
                .on_blocking(move |store| store.delete_conversation(&id))
                .await
        })
        .await
    }

    /// Files uploaded for the next message and not sent yet.
    pub async fn draft_attachments(&self, conversation: &str) -> Result<Vec<Attachment>> {
        let path = format!("/api/conversations/{conversation}/attachments");
        let shared = self.shared();
        self.spawn(async move {
            let answer: Value = shared.http().get(&path).await?;
            let all = answer
                .as_array()
                .map(|list| list.iter().map(turns::attachment).collect::<Vec<_>>())
                .unwrap_or_default();
            Ok(all.into_iter().filter(|a| a.turn_id.is_none()).collect())
        })
        .await
    }

    /// Removes an attachment that was not sent yet.
    pub async fn delete_attachment(&self, id: &str) -> Result<()> {
        let path = format!("/api/attachments/{id}");
        let shared = self.shared();
        self.spawn(async move {
            shared
                .http()
                .json::<Value>(Method::DELETE, &path, None::<&()>)
                .await
                .map(drop)
        })
        .await
    }

    // ------------------------------------------------------------------------------------------ turns

    /// The newest turns from the local store at once; the server's arrive as [`ConversationChange::Newest`].
    /// Running turns are followed live.
    pub async fn open_conversation(&self, id: &str) -> Result<TurnPage> {
        let id = id.to_string();
        let shared = self.shared();
        self.spawn(async move {
            // Before the server is asked: its page, read later, always has a higher revision.
            let revision = revision::next();
            let local_id = id.clone();
            let stored = shared
                .on_blocking(move |store| store.turns(&local_id, None, PAGE))
                .await?;
            let turns = shared
                .live
                .following
                .newest(turns_from_json(&stored.turns, revision));
            let page = TurnPage {
                turns,
                has_more: stored.has_older,
                revision,
            };
            tokio::spawn(refresh_conversation(shared.clone(), id));
            Ok(page)
        })
        .await
    }

    /// The turns before turn `before`, oldest first.
    pub async fn earlier_turns(&self, conversation: &str, before: &str) -> Result<TurnPage> {
        let (conversation, before) = (conversation.to_string(), before.to_string());
        let shared = self.shared();
        self.spawn(async move {
            let revision = revision::next();
            let path =
                format!("/api/conversations/{conversation}/turns?before={before}&limit={PAGE}");
            match shared.http().get::<Value>(&path).await {
                Ok(answer) => {
                    let rows = array(&answer, "turns");
                    let saved = rows.clone();
                    shared
                        .on_blocking(move |store| store.save_turns(&saved))
                        .await?;
                    let turns = shared
                        .live
                        .following
                        .newest(turns_from_json(&rows, revision));
                    let page = TurnPage {
                        turns,
                        has_more: answer["hasMore"].as_bool().unwrap_or(false),
                        revision,
                    };
                    shared.follow_running(&page.turns);
                    Ok(page)
                }
                Err(e) if e.is_out_of_reach() => {
                    let stored = shared
                        .on_blocking(move |store| store.turns(&conversation, Some(&before), PAGE))
                        .await;
                    match stored {
                        Ok(stored) if !stored.turns.is_empty() => {
                            let turns = shared
                                .live
                                .following
                                .newest(turns_from_json(&stored.turns, revision));
                            Ok(TurnPage {
                                turns,
                                has_more: stored.has_older,
                                revision,
                            })
                        }
                        _ => Err(e),
                    }
                }
                Err(e) => Err(e),
            }
        })
        .await
    }

    /// Every stored turn of the conversation, oldest first, without content. Missing history is fetched in the
    /// background; [`ConversationChange::IndexGrew`] says when to ask again.
    pub async fn turn_index(&self, conversation: &str) -> Result<TurnIndex> {
        let conversation = conversation.to_string();
        let shared = self.shared();
        self.spawn(async move {
            let revision = revision::next();
            let id = conversation.clone();
            let rows = shared.on_blocking(move |store| store.index(&id)).await?;
            tokio::spawn(fetch_history(shared.clone(), conversation));
            let turns = rows
                .into_iter()
                .map(|r| TurnSummary {
                    id: r.id,
                    created_at: r.created_at,
                    weight: r.weight,
                    status: turns::status(&r.status),
                })
                .collect();
            Ok(TurnIndex { turns, revision })
        })
        .await
    }

    /// These turns, in the order asked: from the local store, and from the server for any it lacks.
    pub async fn turns(&self, ids: &[String]) -> Result<Vec<Arc<Turn>>> {
        let ids = ids.to_vec();
        let shared = self.shared();
        self.spawn(async move {
            let revision = revision::next();
            let wanted = ids.clone();
            let mut found = shared
                .on_blocking(move |store| store.turns_by_id(&wanted))
                .await?;
            let missing: Vec<&String> = ids
                .iter()
                .filter(|id| !found.iter().any(|t| t["id"].as_str() == Some(id.as_str())))
                .collect();
            let mut fetched = Vec::new();
            for id in missing {
                fetched.push(
                    shared
                        .http()
                        .get::<Value>(&format!("/api/turns/{id}"))
                        .await?,
                );
            }
            if !fetched.is_empty() {
                let saved = fetched.clone();
                shared
                    .on_blocking(move |store| store.save_turns(&saved))
                    .await?;
                found.extend(fetched);
            }
            let parsed = tokio::task::spawn_blocking(move || turns_from_json(&found, revision))
                .await
                .map_err(|e| Error::Store(e.to_string()))?;
            let ordered: Vec<Arc<Turn>> = ids
                .iter()
                .filter_map(|id| parsed.iter().find(|t| t.id == *id).cloned())
                .collect();
            let ordered = shared.live.following.newest(ordered);
            shared.follow_running(&ordered);
            Ok(ordered)
        })
        .await
    }

    /// Sends a message on `accounts` (none: the person's first account) with uploaded `attachments`. The new turn
    /// is followed live; while another turn runs it waits with [`crate::api::Status::Queued`].
    pub async fn send(
        &self,
        conversation: &str,
        prompt: &str,
        accounts: &[AccountChoice],
        attachments: &[String],
    ) -> Result<Arc<Turn>> {
        let mut body = account_fields(accounts);
        body["prompt"] = json!(prompt);
        body["attachmentIds"] = json!(attachments);
        let expected = ExpectedTurn::new(conversation, Some(prompt));
        self.start_turn(
            format!("/api/conversations/{conversation}/turns"),
            body,
            Some(expected),
        )
        .await
    }

    /// Finishes an interrupted turn in a new turn (as the web's "Continue"), on `accounts` or the original's.
    pub async fn continue_turn(&self, turn: &str, accounts: &[AccountChoice]) -> Result<Arc<Turn>> {
        let ids = vec![turn.to_string()];
        let stored = self
            .shared()
            .on_blocking(move |store| store.turns_by_id(&ids))
            .await?;
        let expected = stored
            .first()
            .and_then(|t| t["conversation_id"].as_str())
            .map(|conversation| ExpectedTurn::new(conversation, None));
        self.start_turn(
            format!("/api/turns/{turn}/continue"),
            account_fields(accounts),
            expected,
        )
        .await
    }

    /// Starting a turn is never sent twice: when its answer is lost, the server is asked whether the turn exists
    /// (`expected`), and only without one does the error reach the person, who may send again.
    async fn start_turn(
        &self,
        path: String,
        body: Value,
        expected: Option<ExpectedTurn>,
    ) -> Result<Arc<Turn>> {
        let shared = self.shared();
        self.spawn(async move {
            let answer = match shared.http().post::<Value>(&path, &body).await {
                Err(lost) if lost.is_no_answer() => match &expected {
                    Some(expected) => find_started_turn(&shared, expected).await.ok_or(lost)?,
                    None => return Err(lost),
                },
                answer => answer?,
            };
            let turn = LiveTurn::from_json(&answer)?.turn().clone();
            shared
                .on_blocking(move |store| store.save_turns(&[answer]))
                .await?;
            shared.follow_running(std::slice::from_ref(&turn));
            // A message answers the conversation's open questions: the app hears they changed.
            notifications::spawn_catch_up(
                shared.http().clone(),
                shared.store().clone(),
                shared.live.events.clone(),
            );
            Ok(turn)
        })
        .await
    }

    pub async fn cancel(&self, turn: &str) -> Result<()> {
        let path = format!("/api/turns/{turn}/cancel");
        let shared = self.shared();
        self.spawn(async move {
            shared
                .http()
                .post::<Value>(&path, &json!({}))
                .await
                .map(drop)
        })
        .await
    }

    /// The complete part behind a preview (a long tool output).
    pub async fn full_part(&self, turn: &str, part: &str) -> Result<Part> {
        let path = format!("/api/turns/{turn}/parts/{part}");
        let shared = self.shared();
        self.spawn(async move { Ok(turns::part(&shared.http().get::<Value>(&path).await?)) })
            .await
    }

    // ------------------------------------------------------------------------------------------ the rest of the API

    pub async fn notifications(&self, filter: NotificationFilter) -> Result<NotificationList> {
        let status = match filter {
            NotificationFilter::Unread => "unread",
            NotificationFilter::All => "all",
        };
        let shared = self.shared();
        self.spawn(async move {
            let revision = revision::next();
            let answer: Value = shared
                .http()
                .get(&format!("/api/notifications?status={status}"))
                .await?;
            let items = array(&answer, "items")
                .iter()
                .map(|n| Notification {
                    revision,
                    ..notification(n)
                })
                .collect();
            Ok(NotificationList {
                items,
                unread: answer["unread"].as_u64().unwrap_or(0) as u32,
                revision,
            })
        })
        .await
    }

    /// Sync. The app came to the front or the computer woke up: notifications are read now if the device link
    /// cannot bring them (nothing happens while it is up).
    pub fn refresh_notifications(&self) {
        self.inner.shared.poller.poll_now();
    }

    /// Sync. Power is short (low-power mode, battery saver): notifications are read less often while the device
    /// link is down.
    pub fn set_power_saving(&self, saving: bool) {
        self.inner.shared.poller.set_power_saving(saving);
    }

    pub async fn read_notification(&self, id: &str) -> Result<()> {
        self.post_empty(format!("/api/notifications/{id}/read"))
            .await
    }

    pub async fn dismiss_notification(&self, id: &str) -> Result<()> {
        self.post_empty(format!("/api/notifications/{id}/dismiss"))
            .await
    }

    pub async fn read_all_notifications(&self) -> Result<()> {
        self.post_empty("/api/notifications/read-all".into()).await
    }

    async fn post_empty(&self, path: String) -> Result<()> {
        let shared = self.shared();
        self.spawn(async move {
            shared
                .http()
                .post::<Value>(&path, &json!({}))
                .await
                .map(drop)
        })
        .await
    }

    pub async fn search(&self, query: &str) -> Result<Vec<SearchHit>> {
        let shared = self.shared();
        let url = {
            let mut url = shared.http().url("/api/search")?;
            url.query_pairs_mut().append_pair("q", query);
            url
        };
        self.spawn(async move {
            let path = format!("{}?{}", url.path(), url.query().unwrap_or_default());
            wire::search_hits(&shared.http().get::<Value>(&path).await?)
        })
        .await
    }

    /// Uploads a file for the next message; `progress` gets the bytes the server has.
    pub async fn upload(
        &self,
        conversation: &str,
        path: &Path,
        progress: impl Fn(u64) + Send + Sync + 'static,
    ) -> Result<Attachment> {
        let (conversation, path) = (conversation.to_string(), path.to_path_buf());
        let shared = self.shared();
        self.spawn(
            async move { upload::upload(shared.http(), &conversation, &path, &progress).await },
        )
        .await
    }

    /// Saves a server path (a project file, a turn's files.zip, an attachment's `url`) to `dest` with the login,
    /// streamed; `progress` gets the bytes written. Addresses elsewhere are refused. `dest` must not exist (nothing
    /// is overwritten). `mark` must mark the finished file as coming from the internet (quarantine / Zone.Identifier)
    /// before core gives it its final name; a failing mark fails the download and leaves nothing behind.
    pub async fn download(
        &self,
        path: &str,
        dest: &Path,
        progress: impl Fn(u64) + Send + Sync + 'static,
        mark: impl Fn(&Path, &Url) -> Result<()> + Send + Sync + 'static,
    ) -> Result<Download> {
        let (path, dest) = (path.to_string(), dest.to_path_buf());
        let shared = self.shared();
        self.spawn(async move {
            download::download(shared.http(), &path, &dest, &progress, &mark).await
        })
        .await
    }

    /// A picture (an address on the server or elsewhere), decoded and scaled so its longest side is at most `max_px`.
    pub async fn image(&self, url: &str, max_px: u32, format: PixelFormat) -> Result<Arc<Image>> {
        let url = url.to_string();
        let shared = self.shared();
        self.spawn(async move { shared.images.image(&url, max_px, format).await })
            .await
    }

    // ------------------------------------------------------------------------------------------ devices

    pub async fn devices(&self) -> Result<Vec<Device>> {
        let shared = self.shared();
        self.spawn(async move {
            let answer: Value = shared.http().get("/api/devices").await?;
            Ok(answer
                .as_array()
                .map(|list| list.iter().filter_map(device).collect())
                .unwrap_or_default())
        })
        .await
    }

    /// Sync. Whether the server allows sessions and agent calls at all (its `DEVICE_CONTROL` switch), as its last
    /// `welcome` said; false until the socket is [`crate::ConnectionState::Online`]. While false, offer no viewing.
    pub fn server_allows_device_control(&self) -> bool {
        self.inner.shared.socket.server_allows_device_control()
    }

    /// Sync. The person's devices as the device socket last heard of them (also sent as [`Event::Devices`]).
    pub fn known_devices(&self) -> Vec<Device> {
        self.inner.shared.socket.devices()
    }

    pub async fn remove_device(&self, id: &str) -> Result<()> {
        let path = format!("/api/devices/{id}");
        let shared = self.shared();
        self.spawn(async move {
            shared
                .http()
                .json::<Value>(Method::DELETE, &path, None::<&()>)
                .await
                .map(drop)
        })
        .await
    }

    /// Sync. This device's two switches; turning control off ends the sessions on it.
    pub fn set_device(&self, allow_control: bool, allow_agents: bool) {
        self.inner.shared.socket.update_device(|device| {
            device.allow_control = allow_control;
            device.allow_agents = allow_agents;
        });
    }

    /// Sync. This device's name as the person's other devices see it; says `hello` again.
    pub fn set_device_name(&self, name: &str) {
        self.inner
            .shared
            .socket
            .update_device(|device| device.name = name.to_string());
    }

    /// Sync. The person stopped the agents (Stop, Esc twice): calls under way end, every run approved or waiting
    /// on this device is refused for good, and the live assistant on it stops. Allow agents stays on; later runs ask
    /// again. Turning Allow agents off with [`Client::set_device`] does the same.
    pub fn stop_agents(&self) {
        self.inner.shared.socket.stop_agents();
    }

    /// Sync. A handle for a [`DeviceHost`] that notices the person taking over (it does not keep the client alive).
    pub fn agent_stopper(&self) -> AgentStopper {
        self.inner.shared.socket.agent_stopper()
    }

    /// Sync. Sends the push registration with the next `hello` (now, when connected).
    pub fn set_push(&self, push: PushRegistration) {
        self.inner
            .shared
            .socket
            .update_device(|device| device.push = push);
    }

    /// Sync. `false` disconnects the device socket until `true` (another process speaks for this device).
    pub fn set_device_connection(&self, enabled: bool) {
        self.inner.shared.socket.set_enabled(enabled);
    }

    /// Sync. What answers viewers and agents on this device; `None` refuses them.
    pub fn set_host(&self, host: Option<Arc<dyn DeviceHost>>) {
        self.inner.shared.socket.set_host(host);
    }

    /// Sync. `Some(reason)` while this device cannot be shown or used safely (another person at the screen, it is
    /// locked, the overlay is missing): viewers are refused with the reason, calls answer it as their error (an
    /// approval question as "not allowed"), input is dropped, and what runs ends now. Runs are not refused for good:
    /// `None` lifts it.
    pub fn set_hosting_blocked(&self, reason: Option<String>) {
        self.inner.shared.socket.set_hosting_blocked(reason);
    }

    /// Sync. Who uses this device now.
    pub fn hosted_sessions(&self) -> Vec<SessionInfo> {
        self.inner.shared.socket.hosted_sessions()
    }

    /// Sync. Ends a viewer's session on this device.
    pub fn end_hosted_session(&self, session: u32) -> Result<()> {
        self.inner.shared.socket.end_session(session)
    }

    /// Opens another of the person's devices; `control` asks to control it too.
    pub async fn open_device(&self, id: &str, control: bool) -> Result<RemoteScreen> {
        let id = id.to_string();
        let shared = self.shared();
        self.spawn(async move { shared.socket.open(&id, control).await })
            .await
    }

    /// Starts the live assistant on a device. Returns its id; its events arrive as [`Event::Assist`].
    pub async fn assist_start(
        &self,
        device: &str,
        account: Option<&str>,
        model: Option<&str>,
        text: &str,
    ) -> Result<String> {
        let (device, account, model, text) = (
            device.to_string(),
            account.map(str::to_string),
            model.map(str::to_string),
            text.to_string(),
        );
        let shared = self.shared();
        self.spawn(async move {
            shared
                .socket
                .assist_start(&device, account.as_deref(), model.as_deref(), &text)
                .await
        })
        .await
    }

    /// Sync.
    pub fn assist_say(&self, assist: &str, text: &str) -> Result<()> {
        self.inner.shared.socket.assist_say(assist, text)
    }

    /// Sync.
    pub fn assist_stop(&self, assist: &str) -> Result<()> {
        self.inner.shared.socket.assist_stop(assist)
    }
}

/// Pages of history the server sends at most.
const HISTORY_PAGE: usize = 200;

/// Brings the conversation's history into the store, newest first: until the pages reach turns already stored
/// (once the whole history was stored before), or the first turn.
async fn fetch_history(shared: Arc<Shared>, id: String) {
    if let Err(e) = fetch_history_pages(&shared, &id).await {
        log::info!("the history of conversation {id} could not be fetched: {e}");
    }
}

async fn fetch_history_pages(shared: &Arc<Shared>, id: &str) -> Result<()> {
    let complete_before = {
        let id = id.to_string();
        shared
            .on_blocking(move |store| store.is_history_complete(&id))
            .await?
    };
    let mut before: Option<String> = None;
    let mut grew = false;
    loop {
        let anchor = before
            .as_ref()
            .map(|b| format!("&before={b}"))
            .unwrap_or_default();
        let answer: Value = shared
            .http()
            .get(&format!(
                "/api/conversations/{id}/turns?limit={HISTORY_PAGE}{anchor}"
            ))
            .await?;
        let rows = array(&answer, "turns");
        let has_more = answer["hasMore"].as_bool().unwrap_or(false);
        let first = rows
            .first()
            .and_then(|t| t["id"].as_str())
            .map(str::to_string);
        let saved = rows.clone();
        let (new_rows, reached_stored) = shared
            .on_blocking(move |store| {
                let known: Vec<bool> = saved
                    .iter()
                    .map(|t| store.has_turn(t["id"].as_str().unwrap_or_default()))
                    .collect::<Result<_>>()?;
                store.save_turns(&saved)?;
                Ok((
                    known.iter().filter(|k| !**k).count(),
                    known.iter().any(|k| *k),
                ))
            })
            .await?;
        grew |= new_rows > 0;
        if !has_more {
            let id = id.to_string();
            shared
                .on_blocking(move |store| store.mark_history_complete(&id))
                .await?;
            break;
        }
        if (complete_before && reached_stored) || first.is_none() {
            break;
        }
        before = first;
    }
    if grew {
        shared.live.events.as_ref()(Event::Conversation {
            id: id.to_string(),
            change: ConversationChange::IndexGrew,
        });
    }
    Ok(())
}

/// Fetches a conversation's newest turns, keeps them, tells the app, and follows the running ones.
async fn refresh_conversation(shared: Arc<Shared>, id: String) {
    let answer = shared
        .http()
        .get::<Value>(&format!("/api/conversations/{id}?limit={PAGE}"))
        .await;
    let answer = match answer {
        Ok(answer) => answer,
        Err(e) => return log::info!("conversation {id} could not be refreshed: {e}"),
    };
    let revision = revision::next();
    let rows = array(&answer, "turns");
    let mut conversation = answer.clone();
    if let Some(object) = conversation.as_object_mut() {
        object.remove("turns");
    }
    let saved = rows.clone();
    let stored = shared.on_blocking(move |store| {
        store.save_conversation(&conversation)?;
        store.save_turns(&saved)
    });
    if let Err(e) = stored.await {
        log::warn!("conversation {id} could not be kept: {e}");
    }
    let turns = shared
        .live
        .following
        .newest(turns_from_json(&rows, revision));
    let page = TurnPage {
        turns,
        has_more: answer["hasMore"].as_bool().unwrap_or(false),
        revision,
    };
    shared.follow_running(&page.turns);
    shared.live.events.as_ref()(Event::Conversation {
        id,
        change: ConversationChange::Newest(page),
    });
}
