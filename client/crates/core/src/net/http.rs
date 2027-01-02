//! Requests to the server's REST API with the login cookie, and how its errors turn into [`Error`]s.
use std::sync::Arc;
use std::time::Duration;

use reqwest::header::{COOKIE, LOCATION, SET_COOKIE};
use reqwest::{Method, RequestBuilder, StatusCode};
use serde::Serialize;
use serde::de::DeserializeOwned;
use url::Url;

use super::credentials::Credentials;
use super::tls;
use crate::error::{Error, Result};
use crate::event::{ConnectionState, Event};

pub(crate) type EventSink = Arc<dyn Fn(Event) + Send + Sync>;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(10);
/// The whole answer of an ordinary request (headers and body). The server answers these in well under a second
/// (sign-in's password hash is the slowest, about 100 ms) and a page is at most a few hundred KB, so 20 s leaves room
/// for a slow phone link and a busy server, while a dead connection still shows within a person's patience.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(20);
/// A transfer (upload, download, picture) has no overall limit, only this long without a byte moving.
pub(crate) const TRANSFER_STALL: Duration = Duration::from_secs(30);
/// HTTP/2 pings find a connection that died while the laptop slept or the phone changed networks, before a request
/// waits on it.
const H2_PING_INTERVAL: Duration = Duration::from_secs(15);
const H2_PING_TIMEOUT: Duration = Duration::from_secs(10);
/// An idle connection is closed after this: after a minute of quiet on a phone it is as likely dead as alive.
const POOL_IDLE: Duration = Duration::from_secs(60);
const ACCESS_HOST_SUFFIX: &str = ".cloudflareaccess.com";
/// Carries the app key, which a Cloudflare rule of the server's owner lets skip Cloudflare's browser check.
pub const APP_KEY_HEADER: &str = "X-AgentHub-App-Key";

#[derive(Clone)]
pub(crate) struct Http {
    client: reqwest::Client,
    /// Keeps no connection: a GET whose answer was lost is asked again once here, on a new connection.
    fresh: reqwest::Client,
    server: Url,
    credentials: Arc<Credentials>,
    events: EventSink,
}

const MAX_REDIRECTS: usize = 5;

/// A redirect to another address was not followed: the request (with a password, perhaps) stays with its server.
#[derive(Debug)]
struct LeftTheServer(String);

impl std::fmt::Display for LeftTheServer {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the server sent the request on to {}; it was not followed",
            self.0
        )
    }
}

impl std::error::Error for LeftTheServer {}

/// A redirect stays with the server the request went to: the same scheme, host and port, or from http to https on
/// the same host.
fn stays_with(started: &Url, target: &Url) -> bool {
    let upgraded = started.scheme() == "http"
        && target.scheme() == "https"
        && started.host_str() == target.host_str();
    started.origin() == target.origin() || upgraded
}

fn sent_elsewhere_or_network(error: reqwest::Error) -> Error {
    let mut source: Option<&(dyn std::error::Error + 'static)> = Some(&error);
    while let Some(cause) = source {
        if let Some(left) = cause.downcast_ref::<LeftTheServer>() {
            return Error::Refused(left.to_string());
        }
        source = cause.source();
    }
    error.into()
}

/// A redirect to Cloudflare Access is not followed: it means a login in a web view is needed.
/// Cloudflare's browser check ("Just a moment..."), which marks its answer with `cf-mitigated: challenge`.
pub(crate) fn is_challenge(headers: &reqwest::header::HeaderMap) -> bool {
    headers
        .get("cf-mitigated")
        .and_then(|v| v.to_str().ok())
        .is_some_and(|v| v.eq_ignore_ascii_case("challenge"))
}

fn is_access_login(url: &Url) -> bool {
    url.host_str()
        .is_some_and(|host| host.ends_with(ACCESS_HOST_SUFFIX))
}

/// Redirects stay with the server; a redirect to Access is not followed but reported.
fn redirect_policy() -> reqwest::redirect::Policy {
    reqwest::redirect::Policy::custom(|attempt| {
        let started = attempt.previous().first().cloned();
        if is_access_login(attempt.url()) {
            return attempt.stop();
        }
        let target = attempt.url().origin().ascii_serialization();
        if attempt.previous().len() >= MAX_REDIRECTS {
            return attempt.error(LeftTheServer(format!("{target} (too many redirects)")));
        }
        match started {
            Some(started) if stays_with(&started, attempt.url()) => attempt.follow(),
            _ => attempt.error(LeftTheServer(target)),
        }
    })
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Pool {
    Keep,
    None,
}

fn build_client(pool: Pool) -> Result<reqwest::Client> {
    let builder = reqwest::Client::builder()
        .tls_backend_preconfigured(tls::http_config())
        .redirect(redirect_policy())
        .connect_timeout(CONNECT_TIMEOUT)
        .tcp_nodelay(true)
        .http2_keep_alive_interval(H2_PING_INTERVAL)
        .http2_keep_alive_timeout(H2_PING_TIMEOUT)
        .http2_keep_alive_while_idle(true)
        .pool_idle_timeout(POOL_IDLE)
        .user_agent(concat!("AgentHub-native/", env!("CARGO_PKG_VERSION")));
    let builder = match pool {
        Pool::Keep => builder,
        Pool::None => builder.pool_max_idle_per_host(0),
    };
    Ok(builder.build()?)
}

/// The next piece of an answer's body, or a [`Error::TimedOut`] when none came for `stall`.
pub(crate) async fn next_chunk<S>(body: &mut S, stall: Duration) -> Result<Option<bytes::Bytes>>
where
    S: futures_util::Stream<Item = reqwest::Result<bytes::Bytes>> + Unpin,
{
    use futures_util::StreamExt;
    match tokio::time::timeout(stall, body.next()).await {
        Err(_) => Err(Error::TimedOut),
        Ok(chunk) => Ok(chunk.transpose()?),
    }
}

/// When a transfer last moved a byte; [`unless_stalled`] gives up on it after [`TRANSFER_STALL`] without one.
pub(crate) struct Progress {
    started: tokio::time::Instant,
    last_ms: std::sync::atomic::AtomicU64,
}

impl Progress {
    pub(crate) fn new() -> Self {
        Self {
            started: tokio::time::Instant::now(),
            last_ms: std::sync::atomic::AtomicU64::new(0),
        }
    }

    pub(crate) fn moved(&self) {
        let ms = self.started.elapsed().as_millis() as u64;
        self.last_ms
            .fetch_max(ms, std::sync::atomic::Ordering::Relaxed);
    }

    fn quiet_for(&self) -> Duration {
        let last = Duration::from_millis(self.last_ms.load(std::sync::atomic::Ordering::Relaxed));
        self.started.elapsed().saturating_sub(last)
    }
}

/// Runs `work` while it makes progress: [`Error::TimedOut`] once nothing moved for [`TRANSFER_STALL`].
pub(crate) async fn unless_stalled<T>(
    work: impl Future<Output = Result<T>>,
    progress: &Progress,
) -> Result<T> {
    tokio::pin!(work);
    loop {
        let left = TRANSFER_STALL.saturating_sub(progress.quiet_for());
        if left.is_zero() {
            return Err(Error::TimedOut);
        }
        tokio::select! {
            done = &mut work => return done,
            () = tokio::time::sleep(left) => {}
        }
    }
}

impl Http {
    pub(crate) fn new(
        server: Url,
        credentials: Arc<Credentials>,
        events: EventSink,
    ) -> Result<Self> {
        Ok(Self {
            client: build_client(Pool::Keep)?,
            fresh: build_client(Pool::None)?,
            server,
            credentials,
            events,
        })
    }

    pub(crate) fn server(&self) -> &Url {
        &self.server
    }

    pub(crate) fn credentials(&self) -> &Arc<Credentials> {
        &self.credentials
    }

    /// `path` relative to the server, or an absolute address.
    pub(crate) fn url(&self, path: &str) -> Result<Url> {
        self.server
            .join(path)
            .map_err(|e| Error::Protocol(format!("bad address {:?}: {e}", without_query(path))))
    }

    fn is_same_origin(&self, url: &Url) -> bool {
        url.origin() == self.server.origin()
    }

    pub(crate) fn request(&self, method: Method, url: &Url) -> RequestBuilder {
        self.request_on(&self.client, method, url)
    }

    /// The login and the app key go only to the server's own origin (redirects elsewhere are never followed).
    fn request_on(&self, client: &reqwest::Client, method: Method, url: &Url) -> RequestBuilder {
        let mut builder = client.request(method, url.clone());
        if !self.is_same_origin(url) {
            return builder;
        }
        if let Some(cookie) = self.credentials.header() {
            builder = builder.header(COOKIE, cookie);
        }
        if let Some(key) = self.credentials.app_key_for(url) {
            builder = builder.header(APP_KEY_HEADER, key);
        }
        builder
    }

    /// An ordinary request: the whole answer, body included, within [`REQUEST_TIMEOUT`].
    pub(crate) async fn send(&self, builder: RequestBuilder) -> Result<reqwest::Response> {
        self.send_unlimited(builder.timeout(REQUEST_TIMEOUT)).await
    }

    /// A stream or a download: its headers within [`REQUEST_TIMEOUT`]; the caller bounds the body with
    /// [`next_chunk`].
    pub(crate) async fn open(&self, builder: RequestBuilder) -> Result<reqwest::Response> {
        tokio::time::timeout(REQUEST_TIMEOUT, self.send_unlimited(builder))
            .await
            .map_err(|_| Error::TimedOut)?
    }

    /// Sends a request and turns redirects to Access, a lost login and error answers into errors. Without a time
    /// limit: the caller sets one (see [`unless_stalled`]).
    pub(crate) async fn send_unlimited(
        &self,
        builder: RequestBuilder,
    ) -> Result<reqwest::Response> {
        let response = builder.send().await.map_err(sent_elsewhere_or_network)?;
        self.check(response).await
    }

    async fn check(&self, response: reqwest::Response) -> Result<reqwest::Response> {
        if is_challenge(response.headers()) {
            let app_key_sent = self.credentials.app_key_for(response.url()).is_some();
            self.events.as_ref()(Event::Connection(ConnectionState::CloudflareChallenge {
                app_key_sent,
            }));
            return Err(Error::CloudflareChallenge { app_key_sent });
        }
        let status = response.status();
        if status.is_redirection() {
            let location = response
                .headers()
                .get(LOCATION)
                .and_then(|v| v.to_str().ok())
                .unwrap_or_default();
            let target = response
                .url()
                .join(location)
                .map_err(|e| Error::Protocol(e.to_string()))?;
            if is_access_login(&target) {
                self.events.as_ref()(Event::Connection(ConnectionState::NeedsAccessLogin {
                    url: target.clone(),
                }));
                return Err(Error::NeedsAccessLogin(target));
            }
            return Err(Error::Protocol(format!(
                "unexpected redirect to {}{}",
                target.origin().ascii_serialization(),
                target.path()
            )));
        }
        if self.is_same_origin(response.url()) {
            let cookies = response
                .headers()
                .get_all(SET_COOKIE)
                .iter()
                .filter_map(|v| v.to_str().ok());
            self.credentials.absorb_set_cookie(cookies)?;
        }
        if status.is_success() {
            return Ok(response);
        }
        let is_auth_route = response.url().path().starts_with("/api/auth/");
        let message = error_message(response).await;
        if status == StatusCode::UNAUTHORIZED && !is_auth_route {
            self.sign_out_locally()?;
            return Err(Error::SignedOut);
        }
        Err(Error::Server {
            status: status.as_u16(),
            message,
        })
    }

    /// Forgets the login; tells the app once.
    pub(crate) fn sign_out_locally(&self) -> Result<()> {
        if self.credentials.set_session(None)? {
            self.events.as_ref()(Event::SignedOut);
        }
        Ok(())
    }

    pub(crate) async fn json<T: DeserializeOwned>(
        &self,
        method: Method,
        path: &str,
        body: Option<&impl Serialize>,
    ) -> Result<T> {
        let url = self.url(path)?;
        let bytes = match self.json_on(&self.client, method.clone(), &url, body).await {
            // Reading changes nothing, so a lost answer is asked for once more at once, on a new connection (the
            // pooled one may have died while the computer slept or the phone changed networks).
            Err(e) if method == Method::GET && e.is_no_answer() => {
                log::info!(
                    "{}: {e}; asking again on a new connection",
                    without_query(path)
                );
                self.json_on(&self.fresh, method, &url, body).await?
            }
            answer => answer?,
        };
        serde_json::from_slice(&bytes)
            .map_err(|e| Error::Protocol(format!("{}: {}", without_query(path), Error::from(e))))
    }

    async fn json_on(
        &self,
        client: &reqwest::Client,
        method: Method,
        url: &Url,
        body: Option<&impl Serialize>,
    ) -> Result<bytes::Bytes> {
        let mut builder = self.request_on(client, method, url);
        if let Some(body) = body {
            builder = builder.json(body);
        }
        Ok(self.send(builder).await?.bytes().await?)
    }

    pub(crate) async fn get<T: DeserializeOwned>(&self, path: &str) -> Result<T> {
        self.json(Method::GET, path, None::<&()>).await
    }

    pub(crate) async fn post<T: DeserializeOwned>(
        &self,
        path: &str,
        body: &impl Serialize,
    ) -> Result<T> {
        self.json(Method::POST, path, Some(body)).await
    }
}

/// The `error` of a JSON answer, or the status ("502 Bad Gateway").
async fn error_message(response: reqwest::Response) -> String {
    let status = response.status();
    let body = response.bytes().await.unwrap_or_default();
    server_message(&body).unwrap_or_else(|| status.to_string())
}

/// The message AgentHub wrote into an error answer (`{"error": …}`). Any other body (a proxy's page, an echo of
/// the request) is never quoted: it may hold what must not be shown or logged.
pub(crate) fn server_message(body: &[u8]) -> Option<String> {
    let value = serde_json::from_slice::<serde_json::Value>(body).ok()?;
    let message = value.get("error")?.as_str()?;
    Some(message.chars().take(MAX_MESSAGE_CHARS).collect())
}

const MAX_MESSAGE_CHARS: usize = 300;

/// A path without its query, which can carry what the person typed (a search).
fn without_query(path: &str) -> &str {
    path.split_once('?').map_or(path, |(path, _)| path)
}

#[cfg(test)]
mod tests {
    use super::{server_message, stays_with, without_query};
    use crate::error::Error;

    #[test]
    fn error_texts_never_quote_a_body_or_a_query() {
        let wrong: serde_json::Error =
            serde_json::from_str::<u32>(r#""my secret answer""#).unwrap_err();
        let text = Error::from(wrong).to_string();
        assert!(!text.contains("secret"), "{text}");
        assert!(text.contains("line 1"), "{text}");
        assert_eq!(
            server_message(br#"{"error":"Project not found"}"#).as_deref(),
            Some("Project not found")
        );
        assert_eq!(server_message(b"<html>my secret answer</html>"), None);
        assert_eq!(server_message(br#"{"echo":"my secret answer"}"#), None);
        assert_eq!(without_query("/api/search?q=my+secret"), "/api/search");
    }

    #[test]
    fn redirects_stay_with_the_server() {
        let server: url::Url = "http://hub.example:3000/api/auth/login".parse().unwrap();
        assert!(stays_with(
            &server,
            &"http://hub.example:3000/elsewhere".parse().unwrap()
        ));
        assert!(stays_with(
            &server,
            &"https://hub.example/api/auth/login".parse().unwrap()
        ));
        assert!(!stays_with(
            &server,
            &"http://evil.example:3000/".parse().unwrap()
        ));
        assert!(!stays_with(
            &server,
            &"http://hub.example:4000/".parse().unwrap()
        ));
        let secure: url::Url = "https://hub.example/".parse().unwrap();
        assert!(
            !stays_with(&secure, &"http://hub.example/".parse().unwrap()),
            "never down to http"
        );
    }
}
