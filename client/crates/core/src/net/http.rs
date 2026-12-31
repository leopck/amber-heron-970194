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
const ACCESS_HOST_SUFFIX: &str = ".cloudflareaccess.com";
/// Carries the app key, which a Cloudflare rule of the server's owner lets skip Cloudflare's browser check.
pub const APP_KEY_HEADER: &str = "X-AgentHub-App-Key";

#[derive(Clone)]
pub(crate) struct Http {
    client: reqwest::Client,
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

impl Http {
    pub(crate) fn new(
        server: Url,
        credentials: Arc<Credentials>,
        events: EventSink,
    ) -> Result<Self> {
        let redirects = reqwest::redirect::Policy::custom(|attempt| {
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
        });
        let client = reqwest::Client::builder()
            .tls_backend_preconfigured(tls::http_config())
            .redirect(redirects)
            .connect_timeout(CONNECT_TIMEOUT)
            .tcp_nodelay(true)
            .user_agent(concat!("AgentHub-native/", env!("CARGO_PKG_VERSION")))
            .build()?;
        Ok(Self {
            client,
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
            .map_err(|e| Error::Protocol(format!("bad address {path:?}: {e}")))
    }

    fn is_same_origin(&self, url: &Url) -> bool {
        url.origin() == self.server.origin()
    }

    /// The login and the app key go only to the server's own origin (redirects elsewhere are never followed).
    pub(crate) fn request(&self, method: Method, url: &Url) -> RequestBuilder {
        let mut builder = self.client.request(method, url.clone());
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

    /// Sends a request and turns redirects to Access, a lost login and error answers into errors.
    pub(crate) async fn send(&self, builder: RequestBuilder) -> Result<reqwest::Response> {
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
            return Err(Error::Protocol(format!("unexpected redirect to {target}")));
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
        let mut builder = self.request(method, &url);
        if let Some(body) = body {
            builder = builder.json(body);
        }
        let bytes = self.send(builder).await?.bytes().await?;
        serde_json::from_slice(&bytes).map_err(|e| Error::Protocol(format!("{path}: {e}")))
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

/// The `error` of a JSON answer, or its text.
async fn error_message(response: reqwest::Response) -> String {
    let status = response.status();
    let text = response.text().await.unwrap_or_default();
    let from_json = serde_json::from_str::<serde_json::Value>(&text)
        .ok()
        .and_then(|v| v.get("error").and_then(|e| e.as_str()).map(str::to_string));
    match from_json {
        Some(message) => message,
        None if text.trim().is_empty() => status.to_string(),
        None => text.chars().take(300).collect(),
    }
}

#[cfg(test)]
mod tests {
    use super::stays_with;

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
