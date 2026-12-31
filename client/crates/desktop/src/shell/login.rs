//! Signing in, the forced change of a temporary password, restoring a saved login and signing out, on a core
//! [`Client`]. No UI here: the sign-in page and the tests drive the same functions.

use agenthub_core::{Client, Error, api::User};
use url::Url;

/// HTTP status of a refused login (`/api/auth/login` answers 401 for a wrong name or password).
const UNAUTHORIZED: u16 = 401;

/// Where a successful sign-in leaves the person.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum SignedIn {
    Ready(User),
    /// Signed in with a temporary password: nothing else works until it is changed.
    MustChangePassword(User),
}

impl SignedIn {
    fn of(user: User) -> Self {
        if user.must_change_password { Self::MustChangePassword(user) } else { Self::Ready(user) }
    }
}

/// What a saved login turned out to be at start.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Restored {
    SignedIn(SignedIn),
    /// The saved login could not be checked because the server is out of reach; the app works from its local copy
    /// and checks again when the connection is back.
    Unchecked,
    SignedOut,
}

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum LoginError {
    #[error("Wrong user name or password.")]
    WrongPassword,
    #[error("The two new passwords are not the same.")]
    PasswordsDiffer,
    #[error("Enter your user name and password.")]
    Missing,
    /// Cloudflare Access stands in front of the server; log in there first.
    #[error("This server is behind Cloudflare Access; log in there first.")]
    NeedsAccessLogin(Url),
    /// Cloudflare's browser check stops the app; `app_key_sent`: although an app key was sent.
    #[error("{}", challenge_message(*app_key_sent))]
    CloudflareChallenge { app_key_sent: bool },
    #[error("The server cannot be reached: {0}")]
    Unreachable(String),
    #[error("{0}")]
    Refused(String),
}

fn challenge_message(app_key_sent: bool) -> &'static str {
    if app_key_sent {
        "Cloudflare is still stopping the app before it reaches your server, although the app key was sent: the key \
         is not the one in the server's Cloudflare rule, or the rule cannot skip this check."
    } else {
        "Cloudflare is stopping the app before it reaches your server. Enter the server's app key: the server's \
         Cloudflare rule lets requests with it through."
    }
}

impl From<Error> for LoginError {
    fn from(e: Error) -> Self {
        match e {
            Error::Server { status: UNAUTHORIZED, .. } => LoginError::WrongPassword,
            Error::Server { message, .. } => LoginError::Refused(message),
            Error::NeedsAccessLogin(url) => LoginError::NeedsAccessLogin(url),
            Error::CloudflareChallenge { app_key_sent } => LoginError::CloudflareChallenge { app_key_sent },
            Error::Network(message) => LoginError::Unreachable(message),
            e if e.is_no_answer() => LoginError::Unreachable(e.to_string()),
            other => LoginError::Refused(other.to_string()),
        }
    }
}

pub async fn sign_in(client: &Client, username: &str, password: &str) -> Result<SignedIn, LoginError> {
    let username = username.trim();
    if username.is_empty() || password.is_empty() {
        return Err(LoginError::Missing);
    }
    Ok(SignedIn::of(client.login(username, password).await?))
}

/// Replaces the temporary password; the server keeps this login and ends all others.
pub async fn replace_temporary_password(client: &Client, new: &str, repeated: &str) -> Result<User, LoginError> {
    if new.is_empty() {
        return Err(LoginError::Missing);
    }
    if new != repeated {
        return Err(LoginError::PasswordsDiffer);
    }
    Ok(client.change_password(None, new).await?)
}

/// Checks the login the client restored from its secret store.
pub async fn restore(client: &Client) -> Result<Restored, LoginError> {
    if !client.is_signed_in() {
        return Ok(Restored::SignedOut);
    }
    match client.me().await {
        Ok(user) => Ok(Restored::SignedIn(SignedIn::of(user))),
        Err(Error::SignedOut | Error::Server { status: UNAUTHORIZED, .. }) => Ok(Restored::SignedOut),
        Err(e) if e.is_no_answer() => Ok(Restored::Unchecked),
        Err(e) => Err(e.into()),
    }
}

/// Keeps `key` as the server's app key (`None` or blank forgets it), for Cloudflare's browser check.
pub async fn set_app_key(client: &Client, key: Option<&str>) -> Result<(), LoginError> {
    Ok(client.set_app_key(key).await?)
}

/// Signs out here and on the server, and forgets the local copy and the saved login.
pub async fn sign_out(client: &Client) -> Result<(), LoginError> {
    Ok(client.logout().await?)
}

#[cfg(test)]
mod tests {
    use std::sync::Arc;

    use agenthub_core::{ClientConfig, SecretStore};
    #[cfg(unix)]
    use agenthub_testkit::{ADMIN, PASSWORD, Server, TEMP_PASSWORD};

    use super::*;
    use crate::shell::secrets::MemorySecretStore;

    fn test_device() -> agenthub_core::DeviceInfo {
        crate::shell::session::device_info(&crate::shell::preferences::DevicePreferences {
            id: "desktop-shell-test".into(),
            name: "Test".into(),
            allow_control: false,
            allow_agents: false,
        })
    }

    #[cfg(unix)]
    fn client(server: &Server, secrets: &Arc<MemorySecretStore>) -> Client {
        let mut config = ClientConfig::new(server.url(), server.dir.join("desktop"), test_device());
        config.secrets = Some(secrets.clone() as Arc<dyn SecretStore>);
        Client::new(config, |_| {}).unwrap()
    }

    /// Whether the login cookie is saved (core keeps other entries there too).
    #[cfg(unix)]
    fn has_login(secrets: &MemorySecretStore) -> bool {
        secrets.get("session").unwrap().is_some()
    }

    /// A server behind Cloudflare's browser check: every request gets 403 with `cf-mitigated: challenge`. Returns
    /// its address; the thread ends with the test process.
    fn challenging_server() -> Url {
        use std::io::{Read, Write};
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let address = Url::parse(&format!("http://{}/", listener.local_addr().unwrap())).unwrap();
        std::thread::spawn(move || {
            for mut stream in listener.incoming().flatten() {
                let mut request = [0u8; 8192];
                let _ = stream.read(&mut request);
                let body = "<html>Just a moment...</html>";
                let _ = write!(
                    stream,
                    "HTTP/1.1 403 Forbidden\r\ncf-mitigated: challenge\r\ncontent-type: text/html\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                    body.len()
                );
            }
        });
        address
    }

    #[test]
    fn the_browser_check_asks_for_the_app_key_and_says_when_a_sent_key_was_not_enough() {
        let dir = std::env::temp_dir().join(format!("agenthub-login-challenge-{}", std::process::id()));
        let secrets = Arc::new(MemorySecretStore::default());
        let mut config = ClientConfig::new(challenging_server(), dir.clone(), test_device());
        config.secrets = Some(secrets.clone() as Arc<dyn SecretStore>);
        let client = Client::new(config, |_| {}).unwrap();
        pollster::block_on(async {
            let first = sign_in(&client, "admin", "pw").await;
            assert_eq!(first, Err(LoginError::CloudflareChallenge { app_key_sent: false }));
            assert!(!first.unwrap_err().to_string().contains("password"), "never told as a wrong password");
            set_app_key(&client, Some("a-long-random-app-key")).await.unwrap();
            assert!(client.has_app_key());
            assert_eq!(sign_in(&client, "admin", "pw").await, Err(LoginError::CloudflareChallenge { app_key_sent: true }));
            set_app_key(&client, None).await.unwrap();
            assert!(!client.has_app_key());
        });
        drop(client);
        std::fs::remove_dir_all(dir).ok();
    }

    /// A client of a server address where nothing listens, with its own data directory.
    fn offline_client(name: &str, secrets: &Arc<MemorySecretStore>) -> (Client, std::path::PathBuf) {
        let dir = std::env::temp_dir().join(format!("agenthub-login-{name}-{}", std::process::id()));
        let port = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let server = Url::parse(&format!("http://127.0.0.1:{port}/")).unwrap();
        let mut config = ClientConfig::new(server, dir.clone(), test_device());
        config.secrets = Some(secrets.clone() as Arc<dyn SecretStore>);
        (Client::new(config, |_| {}).unwrap(), dir)
    }

    #[test]
    fn refuses_empty_fields_and_differing_passwords_before_asking_the_server() {
        let (client, dir) = offline_client("empty", &Arc::new(MemorySecretStore::default()));
        assert_eq!(pollster::block_on(sign_in(&client, "  ", "x")), Err(LoginError::Missing));
        assert_eq!(pollster::block_on(sign_in(&client, "admin", "")), Err(LoginError::Missing));
        assert_eq!(pollster::block_on(replace_temporary_password(&client, "a", "b")), Err(LoginError::PasswordsDiffer));
        drop(client);
        std::fs::remove_dir_all(dir).ok();
    }

    #[test]
    #[cfg(unix)]
    #[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
    fn signs_in_with_a_temporary_password_restarts_signed_in_and_signs_out() {
        let server = Server::start();
        let secrets = Arc::new(MemorySecretStore::default());
        pollster::block_on(async {
            let first = client(&server, &secrets);
            assert_eq!(restore(&first).await, Ok(Restored::SignedOut));
            assert_eq!(sign_in(&first, ADMIN, "not-the-password").await, Err(LoginError::WrongPassword));
            assert!(!has_login(&secrets), "a refused login saves nothing");

            let SignedIn::MustChangePassword(user) = sign_in(&first, &format!(" {ADMIN} "), TEMP_PASSWORD).await.unwrap() else {
                panic!("the seeded admin has a temporary password");
            };
            assert_eq!(user.username, ADMIN);
            assert!(first.projects().await.is_err(), "nothing else works before the password is changed");
            assert_eq!(replace_temporary_password(&first, PASSWORD, "typo").await, Err(LoginError::PasswordsDiffer));
            let user = replace_temporary_password(&first, PASSWORD, PASSWORD).await.unwrap();
            assert!(!user.must_change_password);
            assert!(has_login(&secrets));
            drop(first);

            let restarted = client(&server, &secrets);
            let Ok(Restored::SignedIn(SignedIn::Ready(user))) = restore(&restarted).await else {
                panic!("the saved login comes back after a restart");
            };
            assert_eq!(user.username, ADMIN);
            assert!(restarted.projects().await.is_ok());

            sign_out(&restarted).await.unwrap();
            assert!(!has_login(&secrets), "signing out forgets the saved login");
            assert_eq!(restore(&restarted).await, Ok(Restored::SignedOut));
            assert!(matches!(sign_in(&restarted, ADMIN, TEMP_PASSWORD).await, Err(LoginError::WrongPassword)));
            assert_eq!(sign_in(&restarted, ADMIN, PASSWORD).await.map(|s| matches!(s, SignedIn::Ready(_))), Ok(true));
        });
    }

    #[test]
    #[cfg(unix)]
    #[cfg_attr(not(feature = "repository-tests"), ignore = "needs the AgentHub repository around client/ (feature repository-tests)")]
    fn a_login_the_server_no_longer_accepts_restores_as_signed_out() {
        let server = Server::start();
        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("session", "forged.cookie.value").unwrap();
        pollster::block_on(async {
            let client = client(&server, &secrets);
            assert_eq!(restore(&client).await, Ok(Restored::SignedOut));
        });
    }

    #[test]
    #[cfg(unix)]
    fn an_unreachable_server_leaves_the_saved_login_unchecked() {
        let secrets = Arc::new(MemorySecretStore::default());
        secrets.set("session", "saved.cookie.value").unwrap();
        let (client, dir) = offline_client("offline", &secrets);
        assert_eq!(pollster::block_on(restore(&client)), Ok(Restored::Unchecked));
        assert!(has_login(&secrets), "an unreachable server does not cost the login");
        drop(client);
        std::fs::remove_dir_all(dir).ok();
    }
}
