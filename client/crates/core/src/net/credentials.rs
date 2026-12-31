//! The login cookie (`ah_session`) and the Cloudflare Access cookie (`CF_Authorization`), kept in a
//! [`SecretStore`] and sent with every request to the server.
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;
use url::Url;

use crate::error::Result;
use crate::secret::SecretStore;

pub(crate) const SESSION_COOKIE: &str = "ah_session";
pub(crate) const ACCESS_COOKIE: &str = "CF_Authorization";
const SESSION_KEY: &str = "session";
const ACCESS_KEY: &str = "cf-access";
const AGENTS_STOP_KEY: &str = "agents-stop";
const PUSH_CLEAR_KEY: &str = "push-clear";

/// A cookie a web view needs to open the server's pages signed in.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WebCookie {
    pub name: String,
    pub value: String,
    pub domain: String,
    pub path: String,
    pub secure: bool,
    pub http_only: bool,
}

pub(crate) struct Credentials {
    secrets: Arc<dyn SecretStore>,
    /// Cookie values (without the name).
    session: Mutex<Option<String>>,
    access: Mutex<Option<String>>,
    signed_in: watch::Sender<bool>,
    /// Bumped whenever the Access cookie changes, so whatever waits for a new one goes on.
    access_changes: watch::Sender<u64>,
}

impl Credentials {
    pub(crate) fn load(secrets: Arc<dyn SecretStore>) -> Result<Self> {
        let session = secrets.get(SESSION_KEY)?;
        let access = secrets.get(ACCESS_KEY)?;
        let signed_in = watch::Sender::new(session.is_some());
        Ok(Self { secrets, session: Mutex::new(session), access: Mutex::new(access), signed_in, access_changes: watch::Sender::new(0) })
    }

    pub(crate) fn is_signed_in(&self) -> bool {
        lock(&self.session).is_some()
    }

    /// Follows whether a login cookie is present.
    pub(crate) fn watch_signed_in(&self) -> watch::Receiver<bool> {
        self.signed_in.subscribe()
    }

    /// The `Cookie` header, or `None` without any cookie.
    pub(crate) fn header(&self) -> Option<String> {
        let pairs: Vec<String> = [(SESSION_COOKIE, lock(&self.session).clone()), (ACCESS_COOKIE, lock(&self.access).clone())]
            .into_iter()
            .filter_map(|(name, value)| value.map(|v| format!("{name}={v}")))
            .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    /// Returns whether a login was present before.
    pub(crate) fn set_session(&self, value: Option<&str>) -> Result<bool> {
        store(&*self.secrets, SESSION_KEY, value)?;
        let previous = std::mem::replace(&mut *lock(&self.session), value.map(str::to_string));
        self.signed_in.send_replace(value.is_some());
        Ok(previous.is_some())
    }

    pub(crate) fn set_access(&self, value: Option<&str>) -> Result<()> {
        store(&*self.secrets, ACCESS_KEY, value)?;
        *lock(&self.access) = value.map(str::to_string);
        self.access_changes.send_modify(|n| *n += 1);
        Ok(())
    }

    /// Follows changes of the Access cookie.
    pub(crate) fn watch_access(&self) -> watch::Receiver<u64> {
        self.access_changes.subscribe()
    }

    /// Takes the session cookie out of a response's `Set-Cookie` headers: a new login, or a logout (empty value).
    pub(crate) fn absorb_set_cookie<'a>(&self, headers: impl Iterator<Item = &'a str>) -> Result<()> {
        for header in headers {
            if let Some(value) = cookie_value(header, SESSION_COOKIE) {
                self.set_session((!value.is_empty()).then_some(value))?;
            }
        }
        Ok(())
    }

    /// The session cookie value now, to keep for after signing out (see `pending_push_clear`).
    pub(crate) fn session_value(&self) -> Option<String> {
        lock(&self.session).clone()
    }

    /// The `Cookie` header for a login that was signed out here but whose push registration the server still has.
    pub(crate) fn pending_push_clear(&self) -> Result<Option<String>> {
        let session = self.secrets.get(PUSH_CLEAR_KEY)?;
        let access = lock(&self.access).clone();
        Ok(session.map(|session| match access {
            Some(access) => format!("{SESSION_COOKIE}={session}; {ACCESS_COOKIE}={access}"),
            None => format!("{SESSION_COOKIE}={session}"),
        }))
    }

    pub(crate) fn set_pending_push_clear(&self, session: Option<&str>) -> Result<()> {
        store(&*self.secrets, PUSH_CLEAR_KEY, session)
    }

    /// A Stop of the agents that the server has not heard yet (see `device::stop`).
    pub(crate) fn pending_agents_stop(&self) -> Result<bool> {
        Ok(self.secrets.get(AGENTS_STOP_KEY)?.is_some())
    }

    pub(crate) fn set_pending_agents_stop(&self, pending: bool) -> Result<()> {
        store(&*self.secrets, AGENTS_STOP_KEY, pending.then_some("1"))
    }

    pub(crate) fn web_cookies(&self, server: &Url) -> Vec<WebCookie> {
        let domain = server.host_str().unwrap_or_default().to_string();
        let secure = server.scheme() == "https";
        [(SESSION_COOKIE, lock(&self.session).clone(), true), (ACCESS_COOKIE, lock(&self.access).clone(), false)]
            .into_iter()
            .filter_map(|(name, value, http_only)| {
                value.map(|value| WebCookie { name: name.into(), value, domain: domain.clone(), path: "/".into(), secure, http_only })
            })
            .collect()
    }
}

fn store(secrets: &dyn SecretStore, key: &str, value: Option<&str>) -> Result<()> {
    match value {
        Some(value) => secrets.set(key, value),
        None => secrets.delete(key),
    }
}

fn lock<T>(mutex: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// The value of cookie `name` in one `Set-Cookie` header.
fn cookie_value<'a>(header: &'a str, name: &str) -> Option<&'a str> {
    let pair = header.split(';').next()?.trim();
    let (key, value) = pair.split_once('=')?;
    (key == name).then_some(value)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::secret::FileSecretStore;

    #[test]
    fn keeps_a_login_from_set_cookie_and_forgets_it_on_logout() {
        let dir = std::env::temp_dir().join(format!("agenthub-cred-{}", std::process::id()));
        let credentials = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        assert_eq!(credentials.header(), None);
        credentials.absorb_set_cookie(["ah_session=abc.def; HttpOnly; Path=/"].into_iter()).unwrap();
        credentials.set_access(Some("jwt")).unwrap();
        assert_eq!(credentials.header().as_deref(), Some("ah_session=abc.def; CF_Authorization=jwt"));

        let again = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        assert!(again.is_signed_in());
        again.absorb_set_cookie(["other=1", "ah_session=; Max-Age=0"].into_iter()).unwrap();
        assert!(!again.is_signed_in());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
