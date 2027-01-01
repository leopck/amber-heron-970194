//! Who is signed in, to which server, and the core [`Client`] that belongs to it. [`Session`] is a gpui global;
//! observe it to hear about sign-in, sign-out and the server ending the login.

use agenthub_core::{Capability, Client, ClientConfig, ConnectionState, DeviceInfo, Event, Platform, PushRegistration, api::{Meta, User}};
use gpui::{App, AsyncApp, Global, Task};
use url::Url;

use super::{
    AppData,
    login::{self, LoginError, Restored, SignedIn},
    preferences::DevicePreferences,
    secrets,
};

/// Why nobody is signed in.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SignedOutReason {
    /// Never signed in on this computer, or signed out here.
    NotSignedIn,
    /// The server ended the login (password changed elsewhere, signed out everywhere, or it ran out).
    EndedByServer,
}

#[derive(Clone)]
pub enum Phase {
    SignedOut(SignedOutReason),
    /// Checking the saved login with the server at start.
    Restoring,
    /// Signed in with a temporary password that must be replaced first.
    MustChangePassword { client: Client, user: User },
    /// `user` and `meta` are `None` until the server answered (it may be out of reach for a while).
    SignedIn { client: Client, user: Option<User>, meta: Option<Meta> },
    /// The saved login could not be checked because Cloudflare's browser check stops the app: it needs the server's
    /// app key first. `app_key_sent`: a key was sent and still not accepted.
    NeedsAppKey { client: Client, app_key_sent: bool },
}

/// Tells one client's events apart from those of the client before it.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ClientId(u64);

pub struct Session {
    phase: Phase,
    client_id: ClientId,
    unread: u32,
    /// While signed in, Cloudflare's browser check stops the connection; `true`: although the app key was sent.
    cloudflare_challenge: Option<bool>,
    /// The live connection as the client last reported it.
    connection: Option<ConnectionState>,
}

impl Global for Session {}

impl Session {
    pub(super) fn install(cx: &mut App) {
        cx.set_global(Session {
            phase: Phase::SignedOut(SignedOutReason::NotSignedIn),
            client_id: ClientId(0),
            unread: 0,
            cloudflare_challenge: None,
            connection: None,
        });
    }

    pub fn phase(cx: &App) -> &Phase {
        &cx.global::<Session>().phase
    }

    /// The client of the signed-in person; `None` while signed out or before a temporary password is replaced.
    pub fn client(cx: &App) -> Option<Client> {
        match &cx.try_global::<Session>()?.phase {
            Phase::SignedIn { client, .. } => Some(client.clone()),
            _ => None,
        }
    }

    /// Tells the signed-in client apart from earlier ones; `None` unless signed in.
    pub fn client_id(cx: &App) -> Option<ClientId> {
        let session = cx.try_global::<Session>()?;
        matches!(session.phase, Phase::SignedIn { .. }).then_some(session.client_id)
    }

    pub fn user(cx: &App) -> Option<User> {
        match &cx.try_global::<Session>()?.phase {
            Phase::SignedIn { user, .. } => user.clone(),
            Phase::MustChangePassword { user, .. } => Some(user.clone()),
            _ => None,
        }
    }

    pub fn meta(cx: &App) -> Option<Meta> {
        match &cx.try_global::<Session>()?.phase {
            Phase::SignedIn { meta, .. } => meta.clone(),
            _ => None,
        }
    }

    /// Whether Cloudflare's browser check stops the signed-in connection: `Some(true)` although the app key was sent.
    pub fn cloudflare_challenge(cx: &App) -> Option<bool> {
        cx.try_global::<Session>()?.cloudflare_challenge
    }

    /// The live connection (device link) as the client last reported it; `None` before the first report.
    pub fn connection(cx: &App) -> Option<ConnectionState> {
        cx.try_global::<Session>()?.connection.clone()
    }

    pub(super) fn set_connection(state: Option<ConnectionState>, cx: &mut App) {
        if Session::connection(cx) != state {
            cx.global_mut::<Session>().connection = state;
        }
    }

    pub(super) fn set_cloudflare_challenge(challenge: Option<bool>, cx: &mut App) {
        if Session::cloudflare_challenge(cx) != challenge {
            cx.global_mut::<Session>().cloudflare_challenge = challenge;
        }
    }

    pub fn unread(cx: &App) -> u32 {
        cx.try_global::<Session>().map_or(0, |s| s.unread)
    }

    /// Shows `phase` without a server, for `--shell-pictures`.
    #[cfg(feature = "window-pictures")]
    pub(super) fn show_for_pictures(phase: Phase, unread: u32, cx: &mut App) {
        let session = cx.global_mut::<Session>();
        session.phase = phase;
        session.unread = unread;
    }

    pub(super) fn set_unread(unread: u32, cx: &mut App) {
        if Session::unread(cx) != unread {
            cx.global_mut::<Session>().unread = unread;
        }
    }

    pub(super) fn is_current(id: ClientId, cx: &App) -> bool {
        cx.global::<Session>().client_id == id
    }

    fn set_phase(phase: Phase, cx: &mut App) {
        cx.global_mut::<Session>().phase = phase;
    }

    fn next_client_id(cx: &mut App) -> ClientId {
        let session = cx.global_mut::<Session>();
        session.client_id.0 += 1;
        session.client_id
    }
}

#[derive(Debug, thiserror::Error)]
#[error("starting the connection to {server}: {source}")]
pub struct ClientStartError {
    server: Url,
    source: agenthub_core::Error,
}

/// Receives each client's events on the UI thread.
pub type EventHandler = fn(ClientId, Event, &mut App);

/// Creates a client for `server` off the UI thread (it opens its store and reads the Keychain) and delivers its
/// events to `on_event` on the UI thread, one by one, as they come.
pub(super) fn start_client(server: Url, on_event: EventHandler, cx: &mut App) -> Task<Result<(ClientId, Client), ClientStartError>> {
    let id = Session::next_client_id(cx);
    let data = cx.global::<AppData>();
    let config = client_config(&server, data, &data.preferences.device);
    let (sender, receiver) = async_channel::unbounded::<Event>();
    let created = cx.background_executor().spawn(async move {
        Client::new(config, move |event| {
            // Only fails once the UI side is gone, when nobody needs the event any more.
            let _ = sender.try_send(event);
        })
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let client = created.await.map_err(|source| ClientStartError { server, source })?;
        cx.spawn(async move |cx: &mut AsyncApp| {
            while let Ok(event) = receiver.recv().await {
                cx.update(|cx| on_event(id, event, cx));
            }
        })
        .detach();
        Ok((id, client))
    })
}

fn client_config(server: &Url, data: &AppData, device: &DevicePreferences) -> ClientConfig {
    let mut config = ClientConfig::new(
        server.clone(),
        data.dir.join("servers").join(secrets::origin_slug(server)),
        device_info(device),
    );
    config.secrets = Some(secrets::store_for(server, data.secret_files_dir().as_deref()));
    config
}

pub fn device_info(device: &DevicePreferences) -> DeviceInfo {
    DeviceInfo {
        id: device.id.clone(),
        name: device.name.clone(),
        platform: if cfg!(target_os = "macos") { Platform::Mac } else { Platform::Windows },
        caps: vec![Capability::Screen, Capability::Input, Capability::Elements],
        allow_control: device.allow_control,
        allow_agents: device.allow_agents,
        push: PushRegistration::Keep,
    }
}

/// Restores the login saved for the last server, if any.
pub(super) fn restore_saved(on_event: EventHandler, cx: &mut App) {
    let Some(server) = cx.global::<AppData>().preferences.server.clone() else { return };
    Session::set_phase(Phase::Restoring, cx);
    let started = start_client(server, on_event, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (id, client) = match started.await {
            Ok(started) => started,
            Err(e) => {
                log::error!("{e}");
                cx.update(|cx| Session::set_phase(Phase::SignedOut(SignedOutReason::NotSignedIn), cx));
                return;
            }
        };
        let restored = login::restore(&client).await;
        cx.update(|cx| {
            if !Session::is_current(id, cx) {
                return;
            }
            let phase = match restored {
                Ok(Restored::SignedIn(SignedIn::Ready(user))) => Phase::SignedIn { client: client.clone(), user: Some(user), meta: None },
                Ok(Restored::SignedIn(SignedIn::MustChangePassword(user))) => Phase::MustChangePassword { client, user },
                Ok(Restored::Unchecked) => Phase::SignedIn { client: client.clone(), user: None, meta: None },
                Ok(Restored::SignedOut) => Phase::SignedOut(SignedOutReason::NotSignedIn),
                Err(LoginError::CloudflareChallenge { app_key_sent }) => Phase::NeedsAppKey { client, app_key_sent },
                Err(e) => {
                    log::error!("checking the saved login: {e}");
                    Phase::SignedOut(SignedOutReason::NotSignedIn)
                }
            };
            enter(phase, cx);
        });
    })
    .detach();
}

/// Keeps the app key the person entered for the saved login of [`Phase::NeedsAppKey`] and checks the login again.
pub fn provide_app_key(key: String, cx: &mut App) -> Task<Result<(), LoginError>> {
    let Phase::NeedsAppKey { client, .. } = Session::phase(cx).clone() else {
        return Task::ready(Err(LoginError::Refused("No app key is asked for.".into())));
    };
    let id = cx.global::<Session>().client_id;
    cx.spawn(async move |cx: &mut AsyncApp| {
        login::set_app_key(&client, Some(&key)).await?;
        let restored = login::restore(&client).await;
        cx.update(|cx| {
            if !Session::is_current(id, cx) {
                return Ok(());
            }
            let phase = match restored? {
                Restored::SignedIn(SignedIn::Ready(user)) => Phase::SignedIn { client, user: Some(user), meta: None },
                Restored::SignedIn(SignedIn::MustChangePassword(user)) => Phase::MustChangePassword { client, user },
                Restored::Unchecked => Phase::SignedIn { client, user: None, meta: None },
                Restored::SignedOut => Phase::SignedOut(SignedOutReason::NotSignedIn),
            };
            enter(phase, cx);
            Ok(())
        })
    })
}

/// Leaves the saved login that waits for an app key, for signing in to another server.
pub fn skip_app_key(cx: &mut App) {
    if matches!(Session::phase(cx), Phase::NeedsAppKey { .. }) {
        Session::next_client_id(cx);
        Session::set_phase(Phase::SignedOut(SignedOutReason::NotSignedIn), cx);
    }
}

/// What the sign-in page asks for.
#[derive(Clone, Debug)]
pub struct SignInAttempt {
    pub server: Url,
    pub username: String,
    pub password: String,
    /// The server's app key for Cloudflare's browser check, if one was entered; kept with the login.
    pub app_key: Option<String>,
}

/// A sign-in that did not work, with the client it tried, if one started (the Access login needs it).
pub struct SignInFailure {
    pub client: Option<Client>,
    pub error: LoginError,
}

/// Signs in to `server`; on success the session holds the new client (or asks for a new password first).
pub(super) fn sign_in(attempt: SignInAttempt, on_event: EventHandler, cx: &mut App) -> Task<Result<(), SignInFailure>> {
    let SignInAttempt { server, username, password, app_key } = attempt;
    let started = start_client(server.clone(), on_event, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let (id, client) = started.await.map_err(|e| SignInFailure { client: None, error: LoginError::Refused(e.to_string()) })?;
        if let Some(key) = app_key.as_deref()
            && let Err(error) = login::set_app_key(&client, Some(key)).await
        {
            return Err(SignInFailure { client: Some(client), error });
        }
        let signed_in = match login::sign_in(&client, &username, &password).await {
            Ok(signed_in) => signed_in,
            Err(error) => return Err(SignInFailure { client: Some(client), error }),
        };
        cx.update(|cx| {
            if !Session::is_current(id, cx) {
                return;
            }
            super::remember_server(server, cx);
            enter(
                match signed_in {
                    SignedIn::Ready(user) => Phase::SignedIn { client, user: Some(user), meta: None },
                    SignedIn::MustChangePassword(user) => Phase::MustChangePassword { client, user },
                },
                cx,
            );
        });
        Ok(())
    })
}

/// Replaces the temporary password of the person in [`Phase::MustChangePassword`].
pub fn replace_temporary_password(new: String, repeated: String, cx: &mut App) -> Task<Result<(), LoginError>> {
    let Phase::MustChangePassword { client, .. } = Session::phase(cx).clone() else {
        return Task::ready(Err(LoginError::Refused("Not waiting for a new password.".into())));
    };
    let id = cx.global::<Session>().client_id;
    cx.spawn(async move |cx: &mut AsyncApp| {
        let user = login::replace_temporary_password(&client, &new, &repeated).await?;
        cx.update(|cx| {
            if Session::is_current(id, cx) {
                enter(Phase::SignedIn { client, user: Some(user), meta: None }, cx);
            }
        });
        Ok(())
    })
}

/// Signs out here and on the server. The local copy and the saved login are gone afterwards, even when the server
/// cannot be told.
pub fn sign_out(cx: &mut App) -> Task<()> {
    let client = match Session::phase(cx) {
        Phase::SignedIn { client, .. } | Phase::MustChangePassword { client, .. } => client.clone(),
        Phase::SignedOut(_) | Phase::Restoring | Phase::NeedsAppKey { .. } => return Task::ready(()),
    };
    leave(SignedOutReason::NotSignedIn, cx);
    cx.spawn(async move |_: &mut AsyncApp| {
        if let Err(e) = login::sign_out(&client).await {
            log::error!("signing out: {e}");
        }
    })
}

/// The server said the login is over (`Event::SignedOut`).
pub(super) fn ended_by_server(cx: &mut App) {
    if matches!(Session::phase(cx), Phase::SignedIn { .. } | Phase::MustChangePassword { .. }) {
        leave(SignedOutReason::EndedByServer, cx);
    }
}

/// Whether a meta request is out, and whether another one is due when it returns.
#[derive(Default)]
struct MetaRefresh {
    running: bool,
    again: bool,
}

impl Global for MetaRefresh {}

/// Fetches who is signed in and what the server offers (House, unread notifications), e.g. once back online or
/// when a notification changed. Calls while a request is out make one more request afterwards, not one each.
pub(super) fn refresh_meta(cx: &mut App) {
    let Some(client) = Session::client(cx) else { return };
    let refresh = cx.default_global::<MetaRefresh>();
    if refresh.running {
        refresh.again = true;
        return;
    }
    refresh.running = true;
    let id = cx.global::<Session>().client_id;
    cx.spawn(async move |cx: &mut AsyncApp| {
        let answer = client.meta().await;
        cx.update(|cx| {
            let again = std::mem::take(cx.global_mut::<MetaRefresh>());
            match answer {
                Ok(meta) if Session::is_current(id, cx) => apply_meta(meta, cx),
                Ok(_) => {}
                Err(e) => log::info!("reading the server's meta: {e}"),
            }
            if again.again {
                refresh_meta(cx);
            }
        });
    })
    .detach();
}

fn apply_meta(meta: Meta, cx: &mut App) {
    Session::set_unread(meta.unread_notifications, cx);
    if let Phase::SignedIn { client, .. } = Session::phase(cx).clone() {
        let user = meta.user.clone();
        Session::set_phase(Phase::SignedIn { client, user, meta: Some(meta) }, cx);
    }
}

fn enter(phase: Phase, cx: &mut App) {
    let signed_in = matches!(phase, Phase::SignedIn { .. });
    Session::set_phase(phase, cx);
    if signed_in {
        super::signed_in(cx);
        refresh_meta(cx);
    }
}

fn leave(reason: SignedOutReason, cx: &mut App) {
    super::signing_out(cx);
    Session::next_client_id(cx);
    Session::set_unread(0, cx);
    Session::set_cloudflare_challenge(None, cx);
    Session::set_connection(None, cx);
    Session::set_phase(Phase::SignedOut(reason), cx);
}
