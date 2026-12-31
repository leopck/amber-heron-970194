//! The Cloudflare Access login, when the server sits behind Access: its login page in a web view that may show
//! only the Access pages and the server. Once the browser view is back on the server with a `CF_Authorization`
//! cookie, the cookie goes to the client and the window closes.

use std::sync::Arc;

use agenthub_core::Client;
use gpui::{App, AppContext, AsyncApp, Global, Task, WindowHandle, px, size};
use url::Url;

use super::{
    address::same_origin,
    webview::{self, WebEvent, WebWindow, WebWindowSpec},
};

/// The cookie Cloudflare Access sets on the protected site.
const ACCESS_COOKIE: &str = "CF_Authorization";
/// Cloudflare Access team login pages live below this domain.
const ACCESS_DOMAIN: &str = "cloudflareaccess.com";

#[derive(Clone, Debug, PartialEq, Eq, thiserror::Error)]
pub enum AccessError {
    #[error("The Cloudflare Access login was closed before it finished.")]
    Cancelled,
    #[error("The Cloudflare Access login window cannot be opened.")]
    NoWindow,
    #[error("Keeping the Cloudflare Access login: {0}")]
    Keep(String),
}

/// Whether the login web view may show `url`: the server, or an https page of Cloudflare Access.
pub fn may_show(url: &Url, server: &Url) -> bool {
    if same_origin(url, server) {
        return true;
    }
    let host = url.host_str().unwrap_or_default().to_ascii_lowercase();
    url.scheme() == "https" && (host == ACCESS_DOMAIN || host.ends_with(&format!(".{ACCESS_DOMAIN}")))
}

/// The open login window and everyone waiting for it to finish.
struct AccessLogin {
    window: WindowHandle<WebWindow>,
    waiting: Vec<async_channel::Sender<Result<(), AccessError>>>,
}

impl Global for AccessLogin {}

/// Logs in at `login_url` and gives the cookie to `client`. A second call while the window is open brings it to the
/// front and waits for the same login.
pub fn log_in(client: Client, login_url: Url, cx: &mut App) -> Task<Result<(), AccessError>> {
    let (sender, receiver) = async_channel::bounded(1);
    if let Some(login) = cx.try_global::<AccessLogin>() {
        let window = login.window;
        cx.global_mut::<AccessLogin>().waiting.push(sender);
        window.update(cx, |_, window, _| window.activate_window()).ok();
    } else {
        let Some(window) = open_window(client, login_url, cx) else {
            return Task::ready(Err(AccessError::NoWindow));
        };
        cx.set_global(AccessLogin { window, waiting: vec![sender] });
    }
    cx.spawn(async move |_: &mut AsyncApp| receiver.recv().await.unwrap_or(Err(AccessError::Cancelled)))
}

fn open_window(client: Client, login_url: Url, cx: &mut App) -> Option<WindowHandle<WebWindow>> {
    let server = client.server();
    let allowed_server = server.clone();
    let spec = WebWindowSpec {
        title: "Cloudflare Access".into(),
        size: size(px(520.), px(720.)),
        url: login_url,
        cookies: Vec::new(),
        allowed: Arc::new(move |url| may_show(url, &allowed_server)),
    };
    let handle = webview::open(
        spec,
        move |this, event, cx| {
            let WebEvent::Loaded(url) = event;
            if !same_origin(&url, &server) {
                return;
            }
            let Some(cookie) = this.cookie(&server, ACCESS_COOKIE) else { return };
            let client = client.clone();
            cx.spawn(async move |_, cx: &mut AsyncApp| {
                let kept = client.set_access_cookie(&cookie).await.map_err(|e| AccessError::Keep(e.to_string()));
                cx.update(|cx| finish(kept, cx));
            })
            .detach();
        },
        cx,
    )?;
    let entity = handle.root(cx).ok()?;
    cx.observe_release(&entity, |_, cx| finish(Err(AccessError::Cancelled), cx)).detach();
    Some(handle)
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
    window.update(cx, |_, window, _| window.remove_window()).ok();
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn shows_only_the_server_and_access_pages() {
        let server = Url::parse("https://hub.example.invalid/").unwrap();
        let show = |s: &str| may_show(&Url::parse(s).unwrap(), &server);
        assert!(show("https://hub.example.invalid/cdn-cgi/access/authorized?token=x"));
        assert!(show("https://team.cloudflareaccess.com/cdn-cgi/access/login/hub.example.invalid"));
        assert!(!show("http://team.cloudflareaccess.com/"), "Access pages only over https");
        assert!(!show("https://cloudflareaccess.com.example.invalid/"), "a look-alike host is not Access");
        assert!(!show("https://accounts.example.invalid/o/oauth2/auth"));
        assert!(!show("https://hub.example.invalid:8443/"), "another port is another site");
    }
}
