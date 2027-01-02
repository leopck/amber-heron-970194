//! The login cookie (`ah_session`) and the Cloudflare Access cookie (`CF_Authorization`), kept in a
//! [`SecretStore`] and sent with every request to the server.
use std::sync::{Arc, Mutex, PoisonError};

use tokio::sync::watch;
use url::Url;

use crate::error::Result;
use crate::secret::SecretStore;

pub(crate) const SESSION_COOKIE: &str = "ah_session";
pub(crate) const ACCESS_COOKIE: &str = "CF_Authorization";
/// Carries the app key for the server's pages in a web view, whose requests cannot carry the app key's header. The
/// Cloudflare rule of the server's owner accepts either.
const APP_KEY_COOKIE: &str = "ah_app_key";
const SESSION_KEY: &str = "session";
const ACCESS_KEY: &str = "cf-access";
const AGENTS_STOP_KEY: &str = "agents-stop";
const APP_KEY_KEY: &str = "app-key";
const PUSH_CLEAR_KEY: &str = "push-clear";
/// An old login kept to forget the push registration is deleted unused after this long: it stays valid on the
/// server, so it must not lie around.
pub(crate) const PUSH_CLEAR_KEEP: std::time::Duration =
    std::time::Duration::from_secs(7 * 24 * 3600);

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
    /// The app key the person entered for this server (see [`crate::Client::set_app_key`]). Never logged.
    app_key: Mutex<Option<String>>,
    /// Bumped whenever the Access cookie or the app key changes, so whatever waits for a new one goes on.
    changes: watch::Sender<u64>,
}

impl Credentials {
    pub(crate) fn load(secrets: Arc<dyn SecretStore>) -> Result<Self> {
        let session = secrets.get(SESSION_KEY)?;
        let access = secrets.get(ACCESS_KEY)?;
        let app_key = secrets.get(APP_KEY_KEY)?;
        let signed_in = watch::Sender::new(session.is_some());
        Ok(Self {
            secrets,
            session: Mutex::new(session),
            access: Mutex::new(access),
            signed_in,
            app_key: Mutex::new(app_key),
            changes: watch::Sender::new(0),
        })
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
        let pairs: Vec<String> = [
            (SESSION_COOKIE, lock(&self.session).clone()),
            (ACCESS_COOKIE, lock(&self.access).clone()),
        ]
        .into_iter()
        .filter_map(|(name, value)| value.map(|v| format!("{name}={v}")))
        .collect();
        (!pairs.is_empty()).then(|| pairs.join("; "))
    }

    /// Returns whether a login was present before.
    /// Only a real change is written and wakes what waits for the login (a repeated cookie does neither).
    pub(crate) fn set_session(&self, value: Option<&str>) -> Result<bool> {
        let previous = lock(&self.session).clone();
        if previous.as_deref() == value {
            return Ok(previous.is_some());
        }
        store(&*self.secrets, SESSION_KEY, value)?;
        *lock(&self.session) = value.map(str::to_string);
        self.signed_in.send_if_modified(|signed_in| {
            std::mem::replace(signed_in, value.is_some()) != value.is_some()
        });
        Ok(previous.is_some())
    }

    pub(crate) fn set_access(&self, value: Option<&str>) -> Result<()> {
        store(&*self.secrets, ACCESS_KEY, value)?;
        *lock(&self.access) = value.map(str::to_string);
        self.changes.send_modify(|n| *n += 1);
        Ok(())
    }

    /// The app key for requests to `server`: only over https, or to this computer itself (tests, a local server),
    /// never in the clear over a network.
    pub(crate) fn app_key_for(&self, server: &Url) -> Option<String> {
        let protected = matches!(server.scheme(), "https" | "wss") || is_loopback(server);
        lock(&self.app_key).clone().filter(|_| protected)
    }

    pub(crate) fn has_app_key(&self) -> bool {
        lock(&self.app_key).is_some()
    }

    pub(crate) fn set_app_key(&self, key: Option<&str>) -> Result<()> {
        store(&*self.secrets, APP_KEY_KEY, key)?;
        *lock(&self.app_key) = key.map(str::to_string);
        self.changes.send_modify(|n| *n += 1);
        Ok(())
    }

    /// Follows changes of the Access cookie and the app key.
    pub(crate) fn watch_changes(&self) -> watch::Receiver<u64> {
        self.changes.subscribe()
    }

    /// Takes the session cookie out of a response's `Set-Cookie` headers: a new login, or a logout (empty value).
    pub(crate) fn absorb_set_cookie<'a>(
        &self,
        headers: impl Iterator<Item = &'a str>,
    ) -> Result<()> {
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
    /// Kept at most [`PUSH_CLEAR_KEEP`]; an older one is deleted and `None` returned.
    pub(crate) fn pending_push_clear(&self) -> Result<Option<String>> {
        self.pending_push_clear_at(std::time::SystemTime::now())
    }

    fn pending_push_clear_at(&self, now: std::time::SystemTime) -> Result<Option<String>> {
        let Some(stored) = self.secrets.get(PUSH_CLEAR_KEY)? else {
            return Ok(None);
        };
        let saved = stored
            .split_once(' ')
            .and_then(|(at, session)| Some((at.parse::<u64>().ok()?, session.to_string())));
        let fresh = saved.filter(|(at, _)| {
            let age = now
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap_or_default()
                .as_secs()
                .saturating_sub(*at);
            age <= PUSH_CLEAR_KEEP.as_secs()
        });
        let Some((_, session)) = fresh else {
            self.secrets.delete(PUSH_CLEAR_KEY)?;
            return Ok(None);
        };
        let access = lock(&self.access).clone();
        Ok(Some(match access {
            Some(access) => format!("{SESSION_COOKIE}={session}; {ACCESS_COOKIE}={access}"),
            None => format!("{SESSION_COOKIE}={session}"),
        }))
    }

    /// Keeps (with the time it was signed out) or forgets the old login.
    pub(crate) fn set_pending_push_clear(&self, session: Option<&str>) -> Result<()> {
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap_or_default()
            .as_secs();
        let value = session.map(|session| format!("{now} {session}"));
        store(&*self.secrets, PUSH_CLEAR_KEY, value.as_deref())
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
        [
            (SESSION_COOKIE, lock(&self.session).clone(), true),
            (ACCESS_COOKIE, lock(&self.access).clone(), false),
            (APP_KEY_COOKIE, self.app_key_for(server), true),
        ]
        .into_iter()
        .filter_map(|(name, value, http_only)| {
            value.map(|value| WebCookie {
                name: name.into(),
                value,
                domain: domain.clone(),
                path: "/".into(),
                secure,
                http_only,
            })
        })
        .collect()
    }
}

fn is_loopback(url: &Url) -> bool {
    match url.host() {
        Some(url::Host::Ipv4(ip)) => ip.is_loopback(),
        Some(url::Host::Ipv6(ip)) => ip.is_loopback(),
        Some(url::Host::Domain(name)) => name == "localhost",
        None => false,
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
    fn an_old_login_kept_for_the_push_registration_runs_out() {
        let dir = std::env::temp_dir().join(format!("agenthub-push-clear-{}", std::process::id()));
        let credentials = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        credentials.set_pending_push_clear(Some("old.sig")).unwrap();
        let soon = std::time::SystemTime::now() + PUSH_CLEAR_KEEP / 2;
        assert_eq!(
            credentials.pending_push_clear_at(soon).unwrap().as_deref(),
            Some("ah_session=old.sig")
        );
        let later =
            std::time::SystemTime::now() + PUSH_CLEAR_KEEP + std::time::Duration::from_secs(60);
        assert_eq!(credentials.pending_push_clear_at(later).unwrap(), None);
        assert!(
            !dir.join("push-clear").exists(),
            "it is deleted, not only ignored"
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn the_app_key_goes_only_over_https_or_to_this_computer() {
        let dir = std::env::temp_dir().join(format!("agenthub-app-key-{}", std::process::id()));
        let credentials = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        credentials.set_app_key(Some("secret")).unwrap();
        let key_for = |url: &str| credentials.app_key_for(&url.parse().unwrap());
        for protected in [
            "https://hub.example.com/",
            "wss://hub.example.com/",
            "http://127.0.0.1:3000/",
            "http://[::1]/",
            "http://localhost/",
        ] {
            assert_eq!(key_for(protected).as_deref(), Some("secret"), "{protected}");
        }
        for clear in [
            "http://hub.example.com/",
            "ws://hub.example.com/",
            "http://192.168.77.20/",
        ] {
            assert_eq!(key_for(clear), None, "{clear}");
        }
        let page_cookie = |url: &str| {
            credentials
                .web_cookies(&url.parse().unwrap())
                .into_iter()
                .find(|c| c.name == APP_KEY_COOKIE)
        };
        let cookie = page_cookie("https://hub.example.com/").expect("web views get the key too");
        assert_eq!(cookie.value, "secret");
        assert_eq!(cookie.domain, "hub.example.com");
        assert!(cookie.secure && cookie.http_only);
        assert_eq!(page_cookie("http://192.168.77.20/"), None);
        let reloaded = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        assert!(reloaded.has_app_key(), "kept with the login");
        reloaded.set_app_key(None).unwrap();
        assert!(
            !Credentials::load(Arc::new(FileSecretStore::new(&dir)))
                .unwrap()
                .has_app_key()
        );
        std::fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn keeps_a_login_from_set_cookie_and_forgets_it_on_logout() {
        let dir = std::env::temp_dir().join(format!("agenthub-cred-{}", std::process::id()));
        let credentials = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        assert_eq!(credentials.header(), None);
        credentials
            .absorb_set_cookie(["ah_session=abc.def; HttpOnly; Path=/"].into_iter())
            .unwrap();
        credentials.set_access(Some("jwt")).unwrap();
        assert_eq!(
            credentials.header().as_deref(),
            Some("ah_session=abc.def; CF_Authorization=jwt")
        );

        let again = Credentials::load(Arc::new(FileSecretStore::new(&dir))).unwrap();
        assert!(again.is_signed_in());
        again
            .absorb_set_cookie(["other=1", "ah_session=; Max-Age=0"].into_iter())
            .unwrap();
        assert!(!again.is_signed_in());
        std::fs::remove_dir_all(dir).unwrap();
    }
}
