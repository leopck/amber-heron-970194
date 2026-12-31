//! A window with a system web view (WKWebView on the Mac, WebView2 on Windows) for pages of the server: the House
//! and the Cloudflare Access login. The web view keeps nothing on disk (a private data store) and is freed with its
//! window. Pages it may not show open in the browser instead.

use std::sync::Arc;

use agenthub_core::WebCookie;
use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, IntoElement, ParentElement, Pixels, Render, SharedString, Size, Styled, Task,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, px,
};
use url::Url;
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder,
    cookie::Cookie,
    dpi::{LogicalPosition, LogicalSize},
};

use crate::theme::{size, theme};

/// Which addresses the web view itself may show; everything else goes to the browser.
pub type Allowed = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

pub struct WebWindowSpec {
    pub title: SharedString,
    pub size: Size<Pixels>,
    pub url: Url,
    /// Set in the web view's cookie store before the first page loads.
    pub cookies: Vec<WebCookie>,
    pub allowed: Allowed,
}

/// What happened in the web view, delivered on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebEvent {
    /// A page of an allowed address finished loading.
    Loaded(Url),
}

enum Content {
    Shown { webview: WebView, size: Option<Size<Pixels>> },
    Failed(SharedString),
}

pub struct WebWindow {
    content: Content,
}

impl WebWindow {
    /// The value of cookie `name` the web view holds for `url`.
    pub fn cookie(&self, url: &Url, name: &str) -> Option<String> {
        let Content::Shown { webview, .. } = &self.content else { return None };
        match webview.cookies_for_url(url.as_str()) {
            Ok(cookies) => cookies.into_iter().find(|c| c.name() == name).map(|c| c.value().to_owned()),
            Err(e) => {
                log::error!("reading the web view's cookies: {e}");
                None
            }
        }
    }

    fn load(&self, url: &Url) {
        if let Content::Shown { webview, .. } = &self.content
            && let Err(e) = webview.load_url(url.as_str())
        {
            log::error!("opening {url}: {e}");
        }
    }
}

/// Requests from the web view's callbacks, which run outside gpui.
enum Request {
    Browser(Url),
    /// `window.open` or a link with a target, to an allowed address: shown in this window.
    Here(Url),
    Loaded(Url),
}

/// Opens the window; `on_event` hears about loaded pages for as long as the window is open, and `on_closed` runs
/// once it is gone, however it closed. The task ends with the window, or `None` if it could not open.
pub fn open(
    spec: WebWindowSpec,
    on_event: impl Fn(&mut WebWindow, WebEvent, &mut Window, &mut Context<WebWindow>) + 'static,
    on_closed: impl FnOnce(&mut App) + 'static,
    cx: &mut App,
) -> Task<Option<WindowHandle<WebWindow>>> {
    let (sender, receiver) = async_channel::unbounded::<Request>();
    let title = spec.title.clone();
    let options = WindowOptions {
        window_bounds: Some(WindowBounds::Windowed(Bounds::centered(None, spec.size, cx))),
        titlebar: Some(TitlebarOptions { title: Some(spec.title.clone()), ..Default::default() }),
        focus: true,
        ..Default::default()
    };
    let opened = cx.open_window(options, move |window, cx| {
        let content = match build(&spec, sender, window) {
            Ok(webview) => Content::Shown { webview, size: None },
            Err(e) => Content::Failed(format!("The page cannot be shown: {e}").into()),
        };
        cx.new(|cx: &mut Context<WebWindow>| {
            cx.on_release(|_, cx| on_closed(cx)).detach();
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(request) = receiver.recv().await {
                    let handled = this.update_in(cx, |this, window, cx| match request {
                        Request::Browser(url) => cx.open_url(url.as_str()),
                        Request::Here(url) => this.load(&url),
                        Request::Loaded(url) => on_event(this, WebEvent::Loaded(url), window, cx),
                    });
                    if handled.is_err() {
                        break;
                    }
                }
            })
            .detach();
            WebWindow { content }
        })
    });
    cx.spawn(async move |_: &mut AsyncApp| match opened.await {
        Ok(handle) => Some(handle),
        Err(e) => {
            log::error!("opening the window {title}: {e}");
            None
        }
    })
}

fn build(spec: &WebWindowSpec, sender: async_channel::Sender<Request>, window: &Window) -> wry::Result<WebView> {
    let (navigation, new_window, loaded) = (sender.clone(), sender.clone(), sender);
    let (allowed_navigation, allowed_new_window, allowed_loaded) = (spec.allowed.clone(), spec.allowed.clone(), spec.allowed.clone());
    let webview = WebViewBuilder::new()
        .with_incognito(true)
        .with_navigation_handler(move |address| match Url::parse(&address) {
            Ok(url) if allowed_navigation(&url) => true,
            Ok(url) => {
                if matches!(url.scheme(), "http" | "https" | "mailto") {
                    let _ = navigation.try_send(Request::Browser(url));
                }
                false
            }
            // about:blank and other internal pages the engine loads by itself.
            Err(_) => address.starts_with("about:"),
        })
        .with_new_window_req_handler(move |address, _features| {
            if let Ok(url) = Url::parse(&address) {
                let request = if allowed_new_window(&url) { Request::Here(url) } else { Request::Browser(url) };
                let _ = new_window.try_send(request);
            }
            NewWindowResponse::Deny
        })
        .with_on_page_load_handler(move |event, address| {
            if let (PageLoadEvent::Finished, Ok(url)) = (event, Url::parse(&address))
                && allowed_loaded(&url)
            {
                let _ = loaded.try_send(Request::Loaded(url));
            }
        })
        .with_bounds(full_window(window.viewport_size()))
        .build_as_child(window)?;
    for cookie in &spec.cookies {
        webview.set_cookie(&to_wry_cookie(cookie))?;
    }
    webview.load_url(spec.url.as_str())?;
    Ok(webview)
}

fn to_wry_cookie(cookie: &WebCookie) -> Cookie<'static> {
    Cookie::build((cookie.name.clone(), cookie.value.clone()))
        .domain(cookie.domain.clone())
        .path(cookie.path.clone())
        .secure(cookie.secure)
        .http_only(cookie.http_only)
        .build()
}

fn full_window(size: Size<Pixels>) -> Rect {
    Rect {
        position: LogicalPosition::new(0.0, 0.0).into(),
        size: LogicalSize::new(f32::from(size.width) as f64, f32::from(size.height) as f64).into(),
    }
}

impl Render for WebWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx);
        match &mut self.content {
            Content::Shown { webview, size } => {
                let viewport = window.viewport_size();
                if *size != Some(viewport) {
                    *size = Some(viewport);
                    if let Err(e) = webview.set_bounds(full_window(viewport)) {
                        log::error!("resizing the web view: {e}");
                    }
                }
                div().size_full().bg(t.bg)
            }
            Content::Failed(message) => div()
                .size_full()
                .flex()
                .items_center()
                .justify_center()
                .bg(t.bg)
                .text_size(px(size::BODY))
                .text_color(t.err)
                .child(message.clone()),
        }
    }
}
