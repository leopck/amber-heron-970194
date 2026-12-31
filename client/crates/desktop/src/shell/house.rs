//! The House (`<server>/house/`) in its own window with the login cookie, offered only when the server has one. The
//! web view exists only while the window is open; links away from the server open in the browser.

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
        allowed: Arc::new(move |url| same_origin(url, &server)),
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
