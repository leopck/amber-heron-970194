//! The Cloudflare Access login, when the server sits behind Access: its login page in a web view of its own (its
//! cookies are not the House's). Access sends people on to their identity provider (Google, Okta, …), so the view
//! shows any https page, and plain http only on private networks; it opens no pop-ups, downloads or other schemes,
//! and its title names the site it shows. Once the view is back on the server's own origin with a
//! `CF_Authorization` cookie there, the cookie goes to the client and the window closes.

use std::sync::Arc;

use agenthub_core::Client;
use gpui::{AnyWindowHandle, App, AsyncApp, Global, Task, WindowHandle, px, size};
use url::Url;

use super::{
    address::{is_private_url, same_origin},
    webview::{self, Outside, Profile, WebEvent, WebWindow, WebWindowSpec},
};

/// The cookie Cloudflare Access sets on the protected site.
const ACCESS_COOKIE: &str = "CF_Authorization";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("The Cloudflare Access login was closed before it finished.")]
    Cancelled,
    #[error("The Cloudflare Access login window cannot be opened.")]
    NoWindow,
    #[error("Keeping the Cloudflare Access login: {0}")]
    Keep(String),
}

/// Whether the login web view may show `url`: the server, any https page, or plain http on a private network.
pub fn may_show(url: &Url, server: &Url) -> bool {
    same_origin(url, server) || url.scheme() == "https" || (url.scheme() == "http" && is_private_url(url))
}

/// The window's title while it shows `url`, so the person sees where they type their password.
pub fn title_for(url: &Url) -> String {
    format!("Sign in · {}", url.host_str().unwrap_or("…"))
}

/// The login in progress and everyone waiting for it to finish.
struct AccessLogin {
    /// `None` while the window is still opening.
    window: Option<AnyWindowHandle>,
    waiting: Vec<async_channel::Sender<Result<(), AccessError>>>,
    /// The cookie arrived; closing the window no longer means the login was abandoned.
    cookie_received: bool,
}

impl Global for AccessLogin {}

/// Logs in at `login_url` and gives the cookie to `client`. A second call while the login is open brings its
/// window to the front and waits for the same login.
pub fn log_in(client: Client, login_url: Url, cx: &mut App) -> Task<Result<(), AccessError>> {
    let (sender, receiver) = async_channel::bounded(1);
    if let Some(login) = cx.try_global::<AccessLogin>() {
        let window = login.window;
        cx.global_mut::<AccessLogin>().waiting.push(sender);
        if let Some(window) = window {
            window.update(cx, |_, window, _| window.activate_window()).ok();
        }
    } else {
        cx.set_global(AccessLogin { window: None, waiting: vec![sender], cookie_received: false });
        let opening = open_window(client, login_url, cx);
        cx.spawn(async move |cx: &mut AsyncApp| {
            let window = opening.await;
            cx.update(|cx| match window {
                Some(window) => {
                    if cx.has_global::<AccessLogin>() {
                        cx.global_mut::<AccessLogin>().window = Some(window.into());
                    }
                }
                None => finish(Err(AccessError::NoWindow), cx),
            });
        })
        .detach();
    }
    cx.spawn(async move |_: &mut AsyncApp| receiver.recv().await.unwrap_or(Err(AccessError::Cancelled)))
}

fn open_window(client: Client, login_url: Url, cx: &mut App) -> Task<Option<WindowHandle<WebWindow>>> {
    let server = client.server();
    let allowed_server = server.clone();
    let spec = WebWindowSpec {
        title: title_for(&login_url).into(),
        size: size(px(520.), px(720.)),
        url: login_url,
        cookies: Vec::new(),
        allowed: Arc::new(move |url| may_show(url, &allowed_server)),
        outside: Outside::Blocked,
        profile: Profile::AccessLogin,
    };
    let on_loaded = move |this: &mut WebWindow, event: WebEvent, window: &mut gpui::Window, cx: &mut gpui::Context<WebWindow>| {
        let url = match event {
            WebEvent::Opening(url) => return window.set_window_title(&title_for(&url)),
            WebEvent::Loaded(url) => url,
        };
        window.set_window_title(&title_for(&url));
        if !same_origin(&url, &server) {
            return;
        }
        let (found, cookie) = async_channel::bounded::<Option<String>>(1);
        this.read_cookie(&server, ACCESS_COOKIE, move |value| {
            let _ = found.try_send(value);
        });
        let client = client.clone();
        let handle = window.window_handle();
        cx.spawn(async move |_, cx: &mut AsyncApp| {
            let Ok(Some(cookie)) = cookie.recv().await else { return };
            cx.update(|cx| {
                if cx.has_global::<AccessLogin>() {
                    cx.global_mut::<AccessLogin>().cookie_received = true;
                }
                handle.update(cx, |_, window, _| window.remove_window()).ok();
            });
            let kept = client.set_access_cookie(&cookie).await.map_err(|e| AccessError::Keep(e.to_string()));
            cx.update(|cx| finish(kept, cx));
        })
        .detach();
    };
    let on_closed = |cx: &mut App| {
        if cx.try_global::<AccessLogin>().is_some_and(|login| !login.cookie_received) {
            finish(Err(AccessError::Cancelled), cx);
        }
    };
    webview::open(spec, on_loaded, on_closed, cx)
}

/// Tells everyone waiting how it ended, and closes the window if it is still open.
fn finish(result: Result<(), AccessError>, cx: &mut App) {
    let Some(login) = cx.try_global::<AccessLogin>() else { return };
    let window = login.window;
    let waiting = std::mem::take(&mut cx.global_mut::<AccessLogin>().waiting);
    cx.remove_global::<AccessLogin>();
    for sender in waiting {
        let _ = sender.try_send(result.clone());
    }
    if let Some(window) = window {
        window.update(cx, |_, window, _| window.remove_window()).ok();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_https_pages_the_server_and_private_http_only() {
        let server = Url::parse("https://hub.example.invalid/").unwrap();
        let show = |s: &str| may_show(&Url::parse(s).unwrap(), &server);
        assert!(show("https://hub.example.invalid/cdn-cgi/access/authorized?token=x"));
        assert!(show("https://team.cloudflareaccess.com/cdn-cgi/access/login/hub.example.invalid"));
        assert!(show("https://accounts.example.invalid/o/oauth2/auth"), "identity providers are https pages anywhere");
        assert!(show("http://192.168.77.20:8080/login"), "plain http on a private network");
        assert!(!show("http://idp.example.invalid/login"), "plain http on the internet");
        assert!(!show("ftp://hub.example.invalid/"));
        assert!(!show("file:///etc/hosts"));
        assert!(!show("javascript:alert(1)"));
    }

    #[test]
    fn the_title_names_the_site_shown() {
        assert_eq!(title_for(&Url::parse("https://accounts.example.invalid/x").unwrap()), "Sign in · accounts.example.invalid");
    }
}
