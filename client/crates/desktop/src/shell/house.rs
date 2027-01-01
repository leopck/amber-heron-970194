//! The House (`<server>/house/`) in its own window with the login cookie, offered only when the server has one. The
//! web view exists only while the window is open and shows only pages below `/house/` of the server, plus what
//! Cloudflare's browser check needs if the server sits behind it (its `/cdn-cgi/` pages and challenges.cloudflare.com,
//! which macOS asks about even for frames); other links open in the browser.

use std::sync::Arc;

use gpui::{AnyWindowHandle, App, AsyncApp, Global, px, size};

use super::{
    Session,
    address::same_origin,
    webview::{self, Outside, Profile, WebWindowSpec},
};

/// The open House window; absent while closed or opening.
struct HouseWindow {
    window: Option<AnyWindowHandle>,
}

impl Global for HouseWindow {}

/// The House path on the server.
const HOUSE_PATH: &str = "/house/";
/// Cloudflare's own paths on every site it fronts (browser check, Access).
const CLOUDFLARE_PATH: &str = "/cdn-cgi/";
/// Where Cloudflare's browser check loads its frame from.
const CLOUDFLARE_CHALLENGES: &str = "challenges.cloudflare.com";

/// Whether the House window may show `url`: a page below `/house/` or Cloudflare's paths of the server's own origin,
/// or Cloudflare's browser check.
pub fn is_house_page(url: &url::Url, server: &url::Url) -> bool {
    let on_server = same_origin(url, server) && (url.path().starts_with(HOUSE_PATH) || url.path().starts_with(CLOUDFLARE_PATH));
    on_server || (url.scheme() == "https" && url.host_str() == Some(CLOUDFLARE_CHALLENGES))
}

/// Whether the signed-in server has a House.
pub fn is_offered(cx: &App) -> bool {
    Session::meta(cx).is_some_and(|meta| meta.house)
}

/// Brings the House window to the front, opening it first if needed.
pub fn open(cx: &mut App) {
    if let Some(house) = cx.try_global::<HouseWindow>() {
        if let Some(window) = house.window {
            window.update(cx, |_, window, _| window.activate_window()).ok();
        }
        return;
    }
    let Some(client) = Session::client(cx) else { return };
    if !is_offered(cx) {
        return;
    }
    let url = match client.house_url() {
        Ok(url) => url,
        Err(e) => return log::error!("the House's address: {e}"),
    };
    let server = client.server();
    let spec = WebWindowSpec {
        title: "House".into(),
        size: size(px(1100.), px(800.)),
        url,
        cookies: client.web_cookies(),
        allowed: Arc::new(move |url| is_house_page(url, &server)),
        outside: Outside::Browser,
        profile: Profile::House,
    };
    cx.set_global(HouseWindow { window: None });
    let opening = webview::open(spec, |_, _, _, _| {}, forget, cx);
    cx.spawn(async move |cx: &mut AsyncApp| {
        let window = opening.await;
        cx.update(|cx| match window {
            Some(window) if cx.has_global::<HouseWindow>() => cx.global_mut::<HouseWindow>().window = Some(window.into()),
            Some(_) => {}
            None => forget(cx),
        });
    })
    .detach();
}

/// Whether the House window is open (or opening), for the live test.
#[cfg(debug_assertions)]
pub fn is_open(cx: &App) -> bool {
    cx.has_global::<HouseWindow>()
}

/// Closes the House window, e.g. on sign-out.
pub fn close(cx: &mut App) {
    let Some(window) = cx.try_global::<HouseWindow>().and_then(|h| h.window) else { return };
    window.update(cx, |_, window, _| window.remove_window()).ok();
}

fn forget(cx: &mut App) {
    if cx.has_global::<HouseWindow>() {
        cx.remove_global::<HouseWindow>();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_house_window_shows_only_house_pages_of_its_server() {
        let server = url::Url::parse("https://hub.example.invalid/").unwrap();
        let shows = |s: &str| is_house_page(&url::Url::parse(s).unwrap(), &server);
        assert!(shows("https://hub.example.invalid/house/"));
        assert!(shows("https://hub.example.invalid/house/kitchen?v=2"));
        assert!(!shows("https://hub.example.invalid/"), "the rest of the website opens in the browser");
        assert!(!shows("https://hub.example.invalid/housekeeping"));
        assert!(shows("https://hub.example.invalid/cdn-cgi/challenge-platform/h/b/orchestrate"), "the browser check on the server");
        assert!(shows("https://challenges.cloudflare.com/cdn-cgi/challenge-platform/turnstile"), "the browser check's frame");
        assert!(!shows("http://challenges.cloudflare.com/"));
        assert!(!shows("https://other.example.invalid/cdn-cgi/"));
        assert!(!shows("https://other.example.invalid/house/"));
        assert!(!shows("http://hub.example.invalid/house/"));
    }
}
