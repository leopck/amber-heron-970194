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

/// Which addresses the web view itself may show.
pub type Allowed = Arc<dyn Fn(&Url) -> bool + Send + Sync>;

/// What happens to a link the web view may not show.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Outside {
    /// http, https and mailto links open in the browser.
    Browser,
    Blocked,
}

/// Each kind of window keeps its cookies to itself; on Windows they are separate WebView2 profiles (the Mac gives
/// every private web view a store of its own anyway).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Profile {
    House,
    AccessLogin,
}

impl Profile {
    #[cfg_attr(not(windows), expect(dead_code, reason = "only WebView2 has named profiles"))]
    fn name(self) -> &'static str {
        match self {
            Profile::House => "house",
            Profile::AccessLogin => "access-login",
        }
    }
}

pub struct WebWindowSpec {
    pub title: SharedString,
    pub size: Size<Pixels>,
    pub url: Url,
    /// Set in the web view's cookie store before the first page loads.
    pub cookies: Vec<WebCookie>,
    pub allowed: Allowed,
    pub outside: Outside,
    pub profile: Profile,
}

/// What happened in the web view, delivered on the UI thread.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum WebEvent {
    /// The view started loading a page of an allowed address.
    Opening(Url),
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
    Page(WebEvent),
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
                        Request::Page(event) => on_event(this, event, window, cx),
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

/// Where a link the view may not show goes, if anywhere.
fn outside_request(url: Url, outside: Outside) -> Option<Request> {
    (outside == Outside::Browser && matches!(url.scheme(), "http" | "https" | "mailto")).then_some(Request::Browser(url))
}

fn build(spec: &WebWindowSpec, sender: async_channel::Sender<Request>, window: &Window) -> wry::Result<WebView> {
    let (navigation, new_window, loaded) = (sender.clone(), sender.clone(), sender);
    let (allowed_navigation, allowed_new_window, allowed_loaded) = (spec.allowed.clone(), spec.allowed.clone(), spec.allowed.clone());
    let outside = spec.outside;
    let builder = WebViewBuilder::new()
        .with_incognito(true)
        .with_navigation_handler(move |address| match Url::parse(&address) {
            Ok(url) if allowed_navigation(&url) => true,
            Ok(url) => {
                if let Some(request) = outside_request(url, outside) {
                    let _ = navigation.try_send(request);
                }
                false
            }
            // about:blank and other internal pages the engine loads by itself.
            Err(_) => address.starts_with("about:"),
        })
        // Pop-ups never open a second web view: allowed pages load here, others go where `outside` says.
        .with_new_window_req_handler(move |address, _features| {
            if let Ok(url) = Url::parse(&address) {
                let request = if allowed_new_window(&url) { Some(Request::Here(url)) } else { outside_request(url, outside) };
                if let Some(request) = request {
                    let _ = new_window.try_send(request);
                }
            }
            NewWindowResponse::Deny
        })
        .with_download_started_handler(|_, _| false)
        .with_on_page_load_handler(move |event, address| {
            let Ok(url) = Url::parse(&address) else { return };
            if !allowed_loaded(&url) {
                return;
            }
            let event = match event {
                PageLoadEvent::Started => WebEvent::Opening(url),
                PageLoadEvent::Finished => WebEvent::Loaded(url),
            };
            let _ = loaded.try_send(Request::Page(event));
        })
        .with_bounds(full_window(window.viewport_size()));
    let webview = with_profile(builder, spec.profile).build_as_child(window)?;
    // Without the handler the page could be clicked past a certificate error: then the page is not opened at all.
    #[cfg(windows)]
    refuse_certificate_errors(&webview).map_err(|e| wry::Error::WebView2Error(webview2_com::Error::WindowsError(e)))?;
    for cookie in &spec.cookies {
        webview.set_cookie(&to_wry_cookie(cookie))?;
    }
    webview.load_url(spec.url.as_str())?;
    Ok(webview)
}

/// Edge's page for a certificate error lets the person continue to the site anyway; the web windows refuse instead,
/// as WKWebView does on macOS.
#[cfg(windows)]
fn refuse_certificate_errors(webview: &WebView) -> windows::core::Result<()> {
    use webview2_com::Microsoft::Web::WebView2::Win32::{COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL, ICoreWebView2_14};
    use webview2_com::ServerCertificateErrorDetectedEventHandler;
    use windows::core::Interface;
    use wry::WebViewExtWindows;
    let core: ICoreWebView2_14 = webview.webview().cast()?;
    let handler = ServerCertificateErrorDetectedEventHandler::create(Box::new(|_, args| match args {
        // SAFETY: the event's own arguments, on the web view's thread while the event runs.
        Some(args) => unsafe { args.SetAction(COREWEBVIEW2_SERVER_CERTIFICATE_ERROR_ACTION_CANCEL) },
        None => Ok(()),
    }));
    // The handler lives as long as the web view, so its token is never needed to remove it.
    let mut token = 0i64;
    // SAFETY: registering a handler on a live web view, on its own thread.
    unsafe { core.add_ServerCertificateErrorDetected(&handler, &mut token) }
}

#[cfg(windows)]
fn with_profile(builder: WebViewBuilder<'_>, profile: Profile) -> WebViewBuilder<'_> {
    use wry::WebViewBuilderExtWindows;
    builder.with_profile_name(profile.name())
}

#[cfg(not(windows))]
fn with_profile(builder: WebViewBuilder<'_>, _: Profile) -> WebViewBuilder<'_> {
    builder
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
