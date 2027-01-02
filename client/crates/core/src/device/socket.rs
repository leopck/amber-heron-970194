//! The device socket (`GET /device/ws`): connects while signed in and enabled, says `hello`, routes frames, and
//! reconnects with backoff except after the close codes that need a change first.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;

use futures_util::{SinkExt, StreamExt};
use rand::Rng;
use serde_json::json;
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;
use tokio::runtime::Handle;
use tokio::sync::{mpsc, oneshot, watch};
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{COOKIE, LOCATION};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;
use tokio_tungstenite::tungstenite::{self, Message};
use url::Url;

use super::hosting::Hosting;
use super::outbox::Outbox;
use super::protocol::{self, Incoming};
use super::stop::{AGENTS_STOP, PendingStop};
use super::viewing::{RemoteScreen, Viewing};
use crate::api::Device;
use crate::config::{DeviceInfo, PushRegistration};
use crate::error::{Error, Result};
use crate::event::{AssistEvent, ConnectionState, Event};
use crate::host::{DeviceHost, ScreenSize};
use crate::net::credentials::Credentials;
use crate::net::http::EventSink;
use crate::net::tls;
use crate::sync::lock;

/// Silence for this long means the connection is dead (the server pings every 10 s).
const SILENCE_LIMIT: Duration = Duration::from_secs(35);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(15);
const FIRST_RETRY: Duration = Duration::from_millis(500);
const MAX_RETRY: Duration = Duration::from_secs(30);
/// How long a viewer waits for the other device to accept.
const OPEN_TIMEOUT: Duration = Duration::from_secs(30);
const ASSIST_START_TIMEOUT: Duration = Duration::from_secs(60);
const MAX_FRAME_BYTES: usize = 16 << 20;
/// After the server refused the upgrade itself (not the network): the next try, unless something changes first.
const UNAVAILABLE_RETRY: Duration = Duration::from_secs(5 * 60);

/// Why a connection ended.
#[derive(Debug)]
enum Ended {
    /// Try again after a pause.
    Lost(String),
    /// Cloudflare Access wants a login: try again with the next Access cookie.
    NeedsAccess,
    /// Cloudflare's browser check: try again with another app key, or rarely.
    Challenged,
    /// The server closed the connection instead of answering the upgrade.
    HungUp(String),
    /// The server answered the upgrade with plain HTTP (an older server without the device link, a page, a
    /// refusal): try again only rarely.
    Unavailable(String),
    /// A close code after which the client waits for a change (docs/DEVICES.md "Connection").
    Closed { code: u16, reason: String },
}

/// An `open` waiting for its answer: the device asked for, and where the screen goes.
type PendingOpen = (String, oneshot::Sender<Result<RemoteScreen>>);

#[derive(Clone)]
pub(crate) struct DeviceSocket {
    shared: Arc<Shared>,
}

pub(crate) type NotificationsChanged = Arc<dyn Fn() + Send + Sync>;
/// Asks the server something over plain HTTP; true when the server itself answers.
pub(crate) type ServerAnswers =
    Arc<dyn Fn() -> futures_util::future::BoxFuture<'static, bool> + Send + Sync>;

struct Shared {
    server: Url,
    credentials: Arc<Credentials>,
    events: EventSink,
    device: Arc<Mutex<DeviceInfo>>,
    enabled: watch::Sender<bool>,
    outbox: Outbox,
    /// A Stop of the agents the server has not heard yet.
    stop: Arc<PendingStop>,
    hosting: Hosting,
    viewing: Viewing,
    opens: Mutex<HashMap<u32, PendingOpen>>,
    assists: Mutex<HashMap<u32, oneshot::Sender<Result<String>>>>,
    devices: Mutex<Vec<Device>>,
    /// The server's master switch, from the last `welcome`.
    device_control: std::sync::atomic::AtomicBool,
    /// Told when notifications changed status elsewhere (`notification.status`).
    notifications_changed: OnceLock<NotificationsChanged>,
    /// Tells a server without the device link from one that is down, when a proxy in between answers for both.
    server_answers: OnceLock<ServerAnswers>,
    next_req: AtomicU32,
}

impl DeviceSocket {
    /// Starts the connection loop on `runtime`.
    pub(crate) fn start(
        server: Url,
        device: DeviceInfo,
        credentials: Arc<Credentials>,
        events: EventSink,
        runtime: Handle,
    ) -> Self {
        let outbox = Outbox::default();
        let device = Arc::new(Mutex::new(device));
        let stop = Arc::new(PendingStop::load(credentials.clone()));
        let shared = Arc::new(Shared {
            hosting: Hosting::new(
                outbox.clone(),
                events.clone(),
                runtime.clone(),
                device.clone(),
                stop.clone(),
            ),
            stop,
            viewing: Viewing::new(outbox.clone(), events.clone(), runtime.clone()),
            server,
            credentials,
            events,
            device,
            enabled: watch::Sender::new(true),
            outbox,
            opens: Mutex::default(),
            assists: Mutex::default(),
            devices: Mutex::default(),
            device_control: std::sync::atomic::AtomicBool::new(false),
            notifications_changed: OnceLock::new(),
            server_answers: OnceLock::new(),
            next_req: AtomicU32::new(1),
        });
        runtime.spawn(run(shared.clone()));
        Self { shared }
    }

    /// Set once: what reads the notifications again when their status changed on another device.
    pub(crate) fn on_notifications_changed(&self, changed: NotificationsChanged) {
        let _ = self.shared.notifications_changed.set(changed);
    }

    /// Set once. Without it a proxy's "bad gateway" always counts as a server that is down.
    pub(crate) fn on_bad_gateway_ask(&self, server_answers: ServerAnswers) {
        let _ = self.shared.server_answers.set(server_answers);
    }

    pub(crate) fn set_host(&self, host: Option<Arc<dyn DeviceHost>>) {
        self.shared.hosting.set_host(host);
    }

    /// Changes this device's settings and says `hello` again.
    pub(crate) fn update_device(&self, change: impl FnOnce(&mut DeviceInfo)) {
        let hello = {
            let mut device = lock(&self.shared.device);
            change(&mut device);
            let allow_control = device.allow_control;
            if !device.allow_agents {
                self.shared.hosting.end_agent_calls();
            }
            let hello = protocol::hello(&device);
            // The registration was said; later hellos keep it.
            device.push = PushRegistration::Keep;
            if !allow_control {
                drop(device);
                self.end_hosted_sessions();
            }
            hello
        };
        let _ = self.shared.outbox.send_json(&hello);
    }

    fn end_hosted_sessions(&self) {
        self.shared.end_viewer_sessions();
    }

    pub(crate) fn set_hosting_blocked(&self, reason: Option<String>) {
        self.shared.hosting.set_blocked(reason);
    }

    pub(crate) fn hosted_sessions(&self) -> Vec<crate::host::SessionInfo> {
        self.shared.hosting.sessions()
    }

    /// The person stopped the agents: calls under way end here, and the server refuses every run approved or
    /// waiting here and stops the live assistant (`agents.stop`). Later runs ask anew.
    pub(crate) fn stop_agents(&self) {
        self.shared.stop_agents();
    }

    /// A handle a [`crate::DeviceHost`] can keep to stop the agents itself (Esc twice, real input), without keeping
    /// the client alive.
    pub(crate) fn agent_stopper(&self) -> AgentStopper {
        AgentStopper {
            shared: Arc::downgrade(&self.shared),
        }
    }

    /// Ends a session on this device (the indicator's "Stop").
    pub(crate) fn end_session(&self, session: u32) -> Result<()> {
        self.shared.hosting.end_session(session)
    }

    /// `false`: disconnect and stay away until `true` (another process owns this device id).
    pub(crate) fn set_enabled(&self, enabled: bool) {
        self.shared.enabled.send_replace(enabled);
    }

    pub(crate) fn server_allows_device_control(&self) -> bool {
        self.shared.device_control.load(Ordering::SeqCst)
    }

    pub(crate) fn devices(&self) -> Vec<Device> {
        lock(&self.shared.devices).clone()
    }

    fn next_req(&self) -> u32 {
        self.shared.next_req.fetch_add(1, Ordering::SeqCst)
    }

    pub(crate) async fn open(&self, device: &str, control: bool) -> Result<RemoteScreen> {
        let req = self.next_req();
        let (sender, answer) = oneshot::channel();
        lock(&self.shared.opens).insert(req, (device.to_string(), sender));
        let sent = self
            .shared
            .outbox
            .send_json(&json!({"t": "open", "req": req, "device": device, "control": control}));
        let result = match sent {
            Ok(()) => wait_answer(answer, OPEN_TIMEOUT).await,
            Err(e) => Err(e),
        };
        lock(&self.shared.opens).remove(&req);
        result
    }

    pub(crate) async fn assist_start(
        &self,
        device: &str,
        account: Option<&str>,
        model: Option<&str>,
        text: &str,
    ) -> Result<String> {
        let req = self.next_req();
        let (sender, answer) = oneshot::channel();
        lock(&self.shared.assists).insert(req, sender);
        let frame = json!({"t": "assist.start", "req": req, "device": device, "account": account, "model": model, "text": text});
        let result = match self.shared.outbox.send_json(&frame) {
            Ok(()) => wait_answer(answer, ASSIST_START_TIMEOUT).await,
            Err(e) => Err(e),
        };
        lock(&self.shared.assists).remove(&req);
        result
    }

    pub(crate) fn assist_say(&self, assist: &str, text: &str) -> Result<()> {
        self.shared
            .outbox
            .send_json(&json!({"t": "assist.say", "assist": assist, "text": text}))
    }

    pub(crate) fn assist_stop(&self, assist: &str) -> Result<()> {
        self.shared
            .outbox
            .send_json(&json!({"t": "assist.stop", "assist": assist}))
    }
}

impl Shared {
    fn end_viewer_sessions(&self) {
        for session in self
            .hosting
            .sessions()
            .iter()
            .filter(|s| s.kind != crate::host::SessionKind::Agent)
        {
            if let Err(e) = self.hosting.end_session(session.id) {
                log::info!("session {} ended here only ({e})", session.id);
            }
        }
    }

    fn stop_agents(&self) {
        self.stop.remember();
        self.hosting.end_agent_calls();
        if let Err(e) = self.outbox.send_text(AGENTS_STOP) {
            log::info!("agents.stop waits for the connection ({e})");
        }
    }
}

/// Stops the agents on this device, as [`crate::Client::stop_agents`] does. Cheap to clone; does nothing once the
/// client is gone.
#[derive(Clone)]
pub struct AgentStopper {
    shared: std::sync::Weak<Shared>,
}

impl AgentStopper {
    pub fn stop(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.stop_agents();
        }
    }

    /// Ends every viewer's session on this device (watching and control), as [`crate::Client::end_hosted_session`].
    pub fn end_viewer_sessions(&self) {
        if let Some(shared) = self.shared.upgrade() {
            shared.end_viewer_sessions();
        }
    }

    /// Esc twice: the agents stop and every viewer's session ends, from any thread.
    pub fn stop_everything(&self) {
        self.stop();
        self.end_viewer_sessions();
    }
}

impl std::fmt::Debug for AgentStopper {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("AgentStopper")
    }
}

async fn wait_answer<T>(answer: oneshot::Receiver<Result<T>>, limit: Duration) -> Result<T> {
    match tokio::time::timeout(limit, answer).await {
        Ok(Ok(result)) => result,
        Ok(Err(_)) => Err(Error::NotConnected),
        Err(_) => Err(Error::Device("The device did not answer in time".into())),
    }
}

// ------------------------------------------------------------------------------------------------ connection loop

async fn run(shared: Arc<Shared>) {
    let mut signed_in = shared.credentials.watch_signed_in();
    let mut enabled = shared.enabled.subscribe();
    let mut access = shared.credentials.watch_changes();
    let mut failures = 0u32;
    let mut hang_ups = 0u32;
    loop {
        if *enabled.borrow() && !forget_old_push(&shared).await {
            tokio::select! {
                _ = tokio::time::sleep(backoff(failures)) => {}
                _ = enabled.changed() => {}
            }
            failures = failures.saturating_add(1);
            continue;
        }
        if !*enabled.borrow_and_update() || !*signed_in.borrow_and_update() {
            emit(&shared, ConnectionState::Disabled);
            tokio::select! {
                _ = enabled.changed() => {}
                _ = signed_in.changed() => {}
            }
            failures = 0;
            continue;
        }
        emit(&shared, ConnectionState::Connecting);
        access.mark_unchanged();
        let ended = tokio::select! {
            ended = connect_and_serve(&shared, &mut failures) => ended,
            _ = enabled.changed() => Ended::Lost("disabled".into()),
            _ = signed_in.changed() => Ended::Lost("signed out".into()),
        };
        disconnected(&shared);
        hang_ups = if matches!(ended, Ended::HungUp(_)) {
            hang_ups + 1
        } else {
            0
        };
        let ended = match ended {
            Ended::HungUp(reason) if hang_ups >= HANG_UPS_TO_GIVE_UP => Ended::Unavailable(reason),
            other => other,
        };
        match ended {
            Ended::Closed { code, reason } => {
                if stay_away(&shared, code, reason) {
                    continue;
                }
            }
            // A cookie handed over since the attempt started counts: `changed` then returns at once.
            Ended::NeedsAccess => {
                tokio::select! {
                    _ = access.changed() => {}
                    _ = enabled.changed() => {}
                    _ = signed_in.changed() => {}
                }
                continue;
            }
            Ended::Challenged => {
                tokio::select! {
                    _ = tokio::time::sleep(UNAVAILABLE_RETRY) => {}
                    _ = access.changed() => {}
                    _ = enabled.changed() => {}
                    _ = signed_in.changed() => {}
                }
                continue;
            }
            Ended::Unavailable(reason) => {
                emit(&shared, ConnectionState::Unavailable { reason });
                tokio::select! {
                    _ = tokio::time::sleep(UNAVAILABLE_RETRY) => {}
                    _ = access.changed() => {}
                    _ = enabled.changed() => {}
                    _ = signed_in.changed() => {}
                }
                continue;
            }
            // A single hang-up can be a restart: tried again like a lost connection.
            Ended::Lost(reason) | Ended::HungUp(reason) => {
                if !*enabled.borrow() || !*signed_in.borrow() {
                    continue;
                }
                emit(&shared, ConnectionState::Offline { reason });
            }
        }
        let pause = backoff(failures);
        failures = failures.saturating_add(1);
        tokio::select! {
            _ = tokio::time::sleep(pause) => {}
            _ = enabled.changed() => {}
            _ = signed_in.changed() => {}
        }
    }
}

/// A login signed out here may still have this device's push registration on the server (the logout happened
/// offline, or the app quit first): connects once with that login and says `hello` with `push: null`. Returns false
/// when it has to be tried again later.
async fn forget_old_push(shared: &Shared) -> bool {
    let cookie = match shared.credentials.pending_push_clear() {
        Ok(Some(cookie)) => cookie,
        Ok(None) => return true,
        Err(e) => {
            log::warn!("whether a push registration must be forgotten could not be read: {e}");
            return true;
        }
    };
    let forgotten = tokio::time::timeout(CONNECT_TIMEOUT, say_push_null(shared, cookie)).await;
    let done = match forgotten {
        Ok(Ok(())) => true,
        // That login ended on the server: it cannot speak for the device any more. The server forgets its
        // registration when the person's password changes; nothing more can be done from here.
        // The same for a server that refuses the device link itself: it keeps no push registration to forget.
        Ok(Err(Error::SignedOut)) => true,
        Ok(Err(Error::Server { status, .. })) if !is_temporary(status) => true,
        Ok(Err(e)) => {
            log::info!("the old push registration is still to be forgotten: {e}");
            false
        }
        Err(_) => false,
    };
    if done && let Err(e) = shared.credentials.set_pending_push_clear(None) {
        log::warn!("the forgotten push registration could not be noted: {e}");
    }
    done
}

/// `hello` with `push: null` on a connection of its own, done once the server answered with `welcome`.
async fn say_push_null(shared: &Shared, cookie: String) -> Result<()> {
    let mut socket = handshake(shared, Some(cookie)).await?;
    let hello = {
        let mut device = lock(&shared.device).clone();
        device.push = PushRegistration::Clear;
        protocol::hello(&device)
    };
    socket
        .send(Message::text(hello.to_string()))
        .await
        .map_err(|e| Error::Network(e.to_string()))?;
    while let Some(message) = socket.next().await {
        match message.map_err(|e| Error::Network(e.to_string()))? {
            Message::Text(text)
                if matches!(protocol::parse_incoming(&text), Incoming::Welcome { .. }) =>
            {
                let _ = socket.close(None).await;
                return Ok(());
            }
            Message::Close(frame) => return Err(Error::Refused(format!("closed: {frame:?}"))),
            _ => {}
        }
    }
    Err(Error::Network(
        "the connection closed before welcome".into(),
    ))
}

/// Handles a close code after which the client does not reconnect by itself. Returns whether it was one.
fn stay_away(shared: &Shared, code: u16, reason: String) -> bool {
    match code {
        4401 => {
            if shared.credentials.set_session(None).unwrap_or(false) {
                shared.events.as_ref()(Event::SignedOut);
            }
        }
        4409 => {
            shared.enabled.send_replace(false);
            emit(shared, ConnectionState::Replaced);
        }
        4400 | 4403 | 4404 => {
            shared.enabled.send_replace(false);
            emit(shared, ConnectionState::Refused { reason });
        }
        _ => return false,
    }
    true
}

fn backoff(failures: u32) -> Duration {
    let base = FIRST_RETRY
        .saturating_mul(1u32 << failures.min(8))
        .min(MAX_RETRY);
    base.mul_f64(rand::rng().random_range(0.8..1.2))
}

fn emit(shared: &Shared, state: ConnectionState) {
    shared.events.as_ref()(Event::Connection(state));
}

fn disconnected(shared: &Shared) {
    shared.outbox.disconnect();
    shared.hosting.end_everything();
    shared.viewing.close_all("The connection was lost");
    for (_, (_, sender)) in lock(&shared.opens).drain() {
        let _ = sender.send(Err(Error::NotConnected));
    }
    for (_, sender) in lock(&shared.assists).drain() {
        let _ = sender.send(Err(Error::NotConnected));
    }
}

trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}

async fn open_stream(url: &Url) -> Result<Box<dyn Io>> {
    let host = url
        .host_str()
        .ok_or_else(|| Error::Protocol("the server address has no host".into()))?
        .to_string();
    let port = url.port_or_known_default().unwrap_or(443);
    let tcp = TcpStream::connect((host.as_str(), port)).await?;
    tcp.set_nodelay(true)?;
    if url.scheme() != "wss" {
        return Ok(Box::new(tcp));
    }
    let name =
        rustls::pki_types::ServerName::try_from(host).map_err(|e| Error::Network(e.to_string()))?;
    let tls = tokio_rustls::TlsConnector::from(tls::websocket_config())
        .connect(name, tcp)
        .await?;
    Ok(Box::new(tls))
}

fn socket_url(server: &Url) -> Result<Url> {
    let mut url = server
        .join("/device/ws")
        .map_err(|e| Error::Protocol(e.to_string()))?;
    let scheme = if server.scheme() == "https" {
        "wss"
    } else {
        "ws"
    };
    url.set_scheme(scheme)
        .map_err(|()| Error::Protocol("cannot make a WebSocket address".into()))?;
    Ok(url)
}

async fn handshake(
    shared: &Shared,
    cookie: Option<String>,
) -> Result<tokio_tungstenite::WebSocketStream<Box<dyn Io>>> {
    let url = socket_url(&shared.server)?;
    let stream = open_stream(&url).await?;
    let mut request = url
        .as_str()
        .into_client_request()
        .map_err(|e| Error::Protocol(e.to_string()))?;
    if let Some(cookie) = cookie {
        request.headers_mut().insert(
            COOKIE,
            cookie
                .parse()
                .map_err(|_| Error::Protocol("bad cookie".into()))?,
        );
    }
    if let Some(key) = shared.credentials.app_key_for(&url) {
        let value = key.parse().map_err(|_| {
            Error::Protocol("the app key has characters a header cannot carry".into())
        })?;
        request
            .headers_mut()
            .insert(crate::net::http::APP_KEY_HEADER, value);
    }
    let config =
        tungstenite::protocol::WebSocketConfig::default().max_message_size(Some(MAX_FRAME_BYTES));
    match tokio_tungstenite::client_async_with_config(request, stream, Some(config)).await {
        Ok((socket, _)) => Ok(socket),
        Err(tungstenite::Error::Http(response)) => Err(refused_upgrade(shared, &url, &response)),
        Err(e) if is_hang_up(&e) => Err(Error::Refused(HUNG_UP.into())),
        Err(e) => Err(Error::Network(e.to_string())),
    }
}

/// The server took the connection and closed it instead of answering the upgrade (an older AgentHub does that
/// for every WebSocket path it does not know).
fn is_hang_up(error: &tungstenite::Error) -> bool {
    use std::io::ErrorKind;
    match error {
        tungstenite::Error::ConnectionClosed | tungstenite::Error::AlreadyClosed => true,
        tungstenite::Error::Protocol(tungstenite::error::ProtocolError::HandshakeIncomplete) => {
            true
        }
        tungstenite::Error::Io(e) => matches!(
            e.kind(),
            ErrorKind::UnexpectedEof | ErrorKind::ConnectionReset | ErrorKind::BrokenPipe
        ),
        _ => false,
    }
}

const HUNG_UP: &str = "This server has no device link (it closes the connection)";
/// Hang-ups in a row before the server counts as one without the device link (one can be a restart).
const HANG_UPS_TO_GIVE_UP: u32 = 2;

/// A proxy or a restarting server answers with 5xx for a moment; anything else is the server's answer.
fn is_temporary(status: u16) -> bool {
    (500..600).contains(&status)
}

/// What a proxy such as Cloudflare answers when the server behind it closed the connection without a word.
fn is_bad_gateway(status: u16) -> bool {
    matches!(status, 502 | 520)
}

async fn server_answers(shared: &Shared) -> bool {
    match shared.server_answers.get() {
        Some(ask) => ask().await,
        None => false,
    }
}

fn unavailable_reason(status: u16, message: &str) -> String {
    let message = message.trim();
    match status {
        404 | 200 => format!("This server has no device link (it answered {status})"),
        _ if message.is_empty() => {
            format!("The server refused the device link ({status})")
        }
        _ => format!("The server refused the device link ({status}): {message}"),
    }
}

fn refused_upgrade(
    shared: &Shared,
    url: &Url,
    response: &tungstenite::http::Response<Option<Vec<u8>>>,
) -> Error {
    let status = response.status();
    if crate::net::http::is_challenge(response.headers()) {
        let app_key_sent = shared.credentials.app_key_for(url).is_some();
        emit(
            shared,
            ConnectionState::CloudflareChallenge { app_key_sent },
        );
        return Error::CloudflareChallenge { app_key_sent };
    }
    let location = response
        .headers()
        .get(LOCATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|l| url.join(l).ok());
    if let Some(target) = location.filter(|l| {
        l.host_str()
            .is_some_and(|h| h.ends_with(".cloudflareaccess.com"))
    }) {
        emit(
            shared,
            ConnectionState::NeedsAccessLogin {
                url: target.clone(),
            },
        );
        return Error::NeedsAccessLogin(target);
    }
    if status.as_u16() == 401 {
        // Not proof the login ended: a person still on a temporary password is refused too. The REST API (and
        // close code 4401 on an open socket) tells for certain; until then the main connection retries.
        return Error::SignedOut;
    }
    let message = response
        .body()
        .as_deref()
        .and_then(crate::net::http::server_message)
        .unwrap_or_default();
    Error::Server {
        status: status.as_u16(),
        message,
    }
}

async fn connect_and_serve(shared: &Arc<Shared>, failures: &mut u32) -> Ended {
    let socket = match tokio::time::timeout(
        CONNECT_TIMEOUT,
        handshake(shared, shared.credentials.header()),
    )
    .await
    {
        Err(_) => return Ended::Lost("the server did not answer".into()),
        Ok(Err(Error::NeedsAccessLogin(_))) => return Ended::NeedsAccess,
        Ok(Err(Error::CloudflareChallenge { .. })) => return Ended::Challenged,
        Ok(Err(Error::Refused(reason))) => return Ended::HungUp(reason),
        Ok(Err(Error::Server { status, .. }))
            if is_bad_gateway(status) && server_answers(shared).await =>
        {
            return Ended::HungUp(HUNG_UP.into());
        }
        Ok(Err(Error::Server { status, message })) if !is_temporary(status) => {
            return Ended::Unavailable(unavailable_reason(status, &message));
        }
        Ok(Err(e)) => return Ended::Lost(e.to_string()),
        Ok(Ok(socket)) => socket,
    };
    let (mut sink, mut stream) = socket.split();
    let (sender, mut outgoing) = mpsc::unbounded_channel::<Message>();
    let hello = protocol::hello(&lock(&shared.device));
    lock(&shared.device).push = PushRegistration::Keep;
    if sender.send(Message::text(hello.to_string())).is_err() {
        return Ended::Lost("closed".into());
    }
    // A Stop from while the device was offline goes out right after hello, before any call can be answered.
    if shared.stop.is_pending() && sender.send(Message::text(AGENTS_STOP)).is_err() {
        return Ended::Lost("closed".into());
    }
    shared.outbox.connect(sender);
    let writer = async {
        while let Some(message) = outgoing.recv().await {
            let is_stop = matches!(&message, Message::Text(text) if text.as_str() == AGENTS_STOP);
            if sink.send(message).await.is_err() {
                break;
            }
            if is_stop {
                shared.stop.sent();
            }
        }
    };
    let reader = async {
        loop {
            let next = match tokio::time::timeout(SILENCE_LIMIT, stream.next()).await {
                Err(_) => return Ended::Lost("the server went silent".into()),
                Ok(None) => return Ended::Lost("the connection closed".into()),
                Ok(Some(Err(e))) => return Ended::Lost(e.to_string()),
                Ok(Some(Ok(message))) => message,
            };
            match next {
                Message::Text(text) => {
                    if on_text(shared, &text) {
                        *failures = 0;
                    }
                }
                Message::Binary(data) => on_binary(shared, data.to_vec()),
                Message::Close(frame) => return closed(frame),
                Message::Ping(_) | Message::Pong(_) | Message::Frame(_) => {}
            }
        }
    };
    tokio::select! {
        ended = reader => ended,
        () = writer => Ended::Lost("the connection closed".into()),
    }
}

fn closed(frame: Option<CloseFrame>) -> Ended {
    match frame {
        Some(frame) => match frame.code {
            CloseCode::Library(code) => Ended::Closed {
                code,
                reason: frame.reason.to_string(),
            },
            other => Ended::Lost(format!("closed ({})", u16::from(other))),
        },
        None => Ended::Lost("closed".into()),
    }
}

/// Returns true for `welcome`.
fn on_text(shared: &Shared, text: &str) -> bool {
    let events = &shared.events;
    match protocol::parse_incoming(text) {
        Incoming::Welcome {
            devices,
            device_control,
        } => {
            shared
                .device_control
                .store(device_control, Ordering::SeqCst);
            emit(shared, ConnectionState::Online);
            set_devices(shared, devices);
            return true;
        }
        Incoming::Devices(devices) => set_devices(shared, devices),
        Incoming::Notification(notification) => events.as_ref()(Event::Notification(notification)),
        Incoming::NotificationsChanged => {
            if let Some(changed) = shared.notifications_changed.get() {
                changed();
            }
        }
        Incoming::SessionRequest {
            session,
            from,
            control,
        } => shared.hosting.on_request(session, from, control),
        Incoming::SessionOpened {
            req,
            session,
            control,
            screen,
        } => on_opened(shared, req, session, control, screen),
        Incoming::SessionRefused { req, reason } => {
            if let Some((_, sender)) = lock(&shared.opens).remove(&req) {
                let _ = sender.send(Err(Error::Refused(reason)));
            }
        }
        Incoming::SessionScreen { session, screen } => shared.viewing.on_resized(session, screen),
        Incoming::SessionClosed { session, reason } => {
            if !shared.viewing.on_closed(session, reason) {
                shared.hosting.on_closed(session);
            }
        }
        Incoming::Input { session, events } => shared.hosting.on_input(session, events),
        Incoming::Ack { session, seq, lost } => shared.hosting.on_ack(session, seq, lost),
        Incoming::Call { id, call } => shared.hosting.on_call(id, call),
        Incoming::CallCancel { id } => shared.hosting.on_call_cancel(id),
        Incoming::Assist { req, assist, event } => on_assist(shared, req, assist, event),
        Incoming::Ignored => {}
    }
    false
}

fn set_devices(shared: &Shared, devices: Vec<Device>) {
    *lock(&shared.devices) = devices.clone();
    shared.events.as_ref()(Event::Devices(devices));
}

fn on_opened(shared: &Shared, req: u32, session: u32, control: bool, screen: ScreenSize) {
    let Some((device, sender)) = lock(&shared.opens).remove(&req) else {
        // Nobody waits any more (timed out): end it.
        let _ = shared
            .outbox
            .send_json(&json!({"t": "session.close", "session": session}));
        return;
    };
    let opened = shared.viewing.open(device, session, control, screen);
    if opened.is_err() {
        let _ = shared
            .outbox
            .send_json(&json!({"t": "session.close", "session": session}));
    }
    if let Err(Ok(remote)) = sender.send(opened) {
        remote.close();
    }
}

fn on_assist(shared: &Shared, req: Option<u32>, assist: Option<String>, event: AssistEvent) {
    let waiting = req.and_then(|req| lock(&shared.assists).remove(&req));
    if let Some(sender) = waiting {
        let answer = match (&assist, &event) {
            (Some(id), AssistEvent::Started { .. }) => Ok(id.clone()),
            (_, AssistEvent::Stopped { reason }) => Err(Error::Refused(
                reason
                    .clone()
                    .unwrap_or_else(|| "The assistant could not start".into()),
            )),
            (_, AssistEvent::Error { message }) => Err(Error::Refused(message.clone())),
            _ => Err(Error::Protocol("unexpected first assistant event".into())),
        };
        let _ = sender.send(answer);
    }
    if let Some(assist) = assist {
        shared.events.as_ref()(Event::Assist { assist, event });
    }
}

fn on_binary(shared: &Shared, data: Vec<u8>) {
    if let Some(session) = protocol::picture_session(&data) {
        shared.viewing.on_picture(session, data);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn derives_the_socket_address_from_the_server() {
        assert_eq!(
            socket_url(&"https://hub.example/".parse().unwrap())
                .unwrap()
                .as_str(),
            "wss://hub.example/device/ws"
        );
        assert_eq!(
            socket_url(&"http://127.0.0.1:3000".parse().unwrap())
                .unwrap()
                .as_str(),
            "ws://127.0.0.1:3000/device/ws"
        );
    }

    #[test]
    fn backs_off_up_to_half_a_minute() {
        assert!(backoff(0) < Duration::from_secs(1));
        assert!(backoff(30) <= MAX_RETRY.mul_f64(1.2));
    }
}
