//! A window with a system web view (WKWebView on the Mac, WebView2 on Windows) for pages of the server: the House
//! and the Cloudflare Access login. The web view keeps nothing on disk (a private data store) and is freed with its
//! window. Pages it may not show open in the browser instead.

use std::{sync::Arc, time::Duration};

use agenthub_core::WebCookie;
use gpui::{
    App, AppContext, AsyncApp, Bounds, Context, IntoElement, ParentElement, Pixels, Render, SharedString, Size, Styled, Task,
    TitlebarOptions, Window, WindowBounds, WindowHandle, WindowOptions, div, prelude::FluentBuilder, px,
};
use gpui_component::button::Button;
use raw_window_handle::{HandleError, HasWindowHandle, RawWindowHandle};
use url::Url;
#[cfg(not(target_os = "macos"))]
use wry::cookie::Cookie;
use wry::{
    NewWindowResponse, PageLoadEvent, Rect, WebView, WebViewBuilder,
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
    /// The window is open; its web view is being made.
    Opening,
    /// `laid_out`: the viewport and top inset the web view was last placed for.
    Shown { webview: WebView, laid_out: Option<(Size<Pixels>, Pixels)> },
    Failed(SharedString),
}

/// Cloudflare's browser check, as the page title tells it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Challenge {
    None,
    /// The check is running; a web view often passes it by itself.
    Waiting,
    /// Still there after [`CHALLENGE_PATIENCE`]: the window explains.
    Stuck,
}

/// Cloudflare's browser check page has this title (its "Just a moment…" page).
const CHALLENGE_TITLE: &str = "Just a moment";
/// How long the check may take before the window explains it.
const CHALLENGE_PATIENCE: Duration = Duration::from_secs(10);
/// Height of the explanation above the page.
const NOTICE_HEIGHT: f32 = 92.;
const CHALLENGE_NOTICE: &str = "Cloudflare in front of your server is checking this window. A web view usually passes by \
    itself within a few seconds. If this page stays, the server's Cloudflare settings stop windows like this one (the \
    app key only works for the app's own connection); open the page in your browser instead.";

pub struct WebWindow {
    content: Content,
    challenge: Challenge,
}

impl WebWindow {
    /// Hands the value of cookie `name` the web view holds for `url` to `done`, on the UI thread.
    pub fn read_cookie(&self, url: &Url, name: &str, done: impl FnOnce(Option<String>) + 'static) {
        let Content::Shown { webview, .. } = &self.content else { return done(None) };
        #[cfg(target_os = "macos")]
        super::web_cookies::find(webview, name, url.host_str().unwrap_or_default(), done);
        #[cfg(not(target_os = "macos"))]
        done(match webview.cookies_for_url(url.as_str()) {
            Ok(cookies) => cookies.into_iter().find(|c| c.name() == name).map(|c| c.value().to_owned()),
            Err(e) => {
                log::error!("reading the web view's cookies: {e}");
                None
            }
        });
    }

    fn title_changed(&mut self, title: &str, window: &Window, cx: &mut Context<Self>) {
        if !title.contains(CHALLENGE_TITLE) {
            if self.challenge != Challenge::None {
                self.challenge = Challenge::None;
                cx.notify();
            }
            return;
        }
        if self.challenge != Challenge::None {
            return;
        }
        self.challenge = Challenge::Waiting;
        cx.spawn_in(window, async move |this, cx| {
            cx.background_executor().timer(CHALLENGE_PATIENCE).await;
            this.update(cx, |this, cx| {
                if this.challenge == Challenge::Waiting {
                    this.challenge = Challenge::Stuck;
                    cx.notify();
                }
            })
            .ok();
        })
        .detach();
    }

    /// The address the web view shows now.
    fn current_url(&self) -> Option<Url> {
        let Content::Shown { webview, .. } = &self.content else { return None };
        webview.url().ok().and_then(|address| Url::parse(&address).ok())
    }

    /// Whether the window explains that Cloudflare's browser check stops it (for the live test).
    #[cfg(debug_assertions)]
    pub fn explains_challenge(&self) -> bool {
        self.challenge == Challenge::Stuck
    }

    /// Runs `script` in the page and hands its result (JSON) to `done` on the UI thread (for the live test).
    #[cfg(debug_assertions)]
    pub fn run_script(&self, script: &str, done: async_channel::Sender<String>) -> Result<(), String> {
        let Content::Shown { webview, .. } = &self.content else { return Err("the page is not shown".into()) };
        webview
            .evaluate_script_with_callback(script, move |result| {
                let _ = done.try_send(result);
            })
            .map_err(|e| e.to_string())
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
    Title(String),
}

/// Opens `url` in the person's browser. A live test can catch these instead (see [`catch_browser_requests`]).
fn open_in_browser(url: &Url, cx: &mut App) {
    #[cfg(debug_assertions)]
    if let Some(caught) = cx.try_global::<CaughtBrowserRequests>() {
        caught.0.lock().unwrap_or_else(std::sync::PoisonError::into_inner).push(url.clone());
        return;
    }
    cx.open_url(url.as_str());
}

/// Addresses that went to the browser while a live test watches; nothing opens then.
#[cfg(debug_assertions)]
#[derive(Clone, Default)]
pub struct CaughtBrowserRequests(pub Arc<std::sync::Mutex<Vec<Url>>>);

#[cfg(debug_assertions)]
impl gpui::Global for CaughtBrowserRequests {}

/// From now on, links for the browser are recorded in the returned list instead of opened (live test only).
#[cfg(debug_assertions)]
pub fn catch_browser_requests(cx: &mut App) -> CaughtBrowserRequests {
    let caught = CaughtBrowserRequests::default();
    cx.set_global(caught.clone());
    caught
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
        cx.new(|cx: &mut Context<WebWindow>| {
            cx.on_release(|_, cx| on_closed(cx)).detach();
            cx.spawn_in(window, async move |this, cx| {
                while let Ok(request) = receiver.recv().await {
                    let handled = this.update_in(cx, |this, window, cx| match request {
                        Request::Browser(url) => open_in_browser(&url, cx),
                        Request::Here(url) => this.load(&url),
                        Request::Page(event) => on_event(this, event, window, cx),
                        Request::Title(title) => this.title_changed(&title, window, cx),
                    });
                    if handled.is_err() {
                        break;
                    }
                }
            })
            .detach();
            WebWindow { content: Content::Opening, challenge: Challenge::None }
        })
    });
    cx.spawn(async move |cx: &mut AsyncApp| {
        let handle = match opened.await {
            Ok(handle) => handle,
            Err(e) => {
                log::error!("opening the window {title}: {e}");
                return None;
            }
        };
        // The web view is made while gpui does not hold the app: WebView2 runs the window's message loop while it
        // starts, and every frame gpui tried meanwhile failed ("already borrowed") until it returned.
        let (parent, viewport) = handle.update(cx, |_, window, _| (Parent::of(window), window.viewport_size())).ok()?;
        let content = match parent.ok_or("the window has no native handle").map_err(String::from).and_then(|parent| {
            build(&spec, sender.clone(), &parent, viewport).map_err(|e| e.to_string())
        }) {
            Ok(webview) => {
                start_loading(&webview, &spec, sender);
                Content::Shown { webview, laid_out: None }
            }
            Err(e) => Content::Failed(format!("The page cannot be shown: {e}").into()),
        };
        handle
            .update(cx, |this, _, cx| {
                this.content = content;
                cx.notify();
            })
            .ok()?;
        Some(handle)
    })
}

/// The native window a web view is made in, taken from a gpui window and used after gpui let go of the app.
struct Parent(RawWindowHandle);

impl Parent {
    fn of(window: &Window) -> Option<Self> {
        HasWindowHandle::window_handle(window).ok().map(|handle| Self(handle.as_raw()))
    }
}

impl HasWindowHandle for Parent {
    fn window_handle(&self) -> Result<raw_window_handle::WindowHandle<'_>, HandleError> {
        // SAFETY: the handle belongs to a window that is open while the web view is made (on the UI thread, before
        // the window can close) and the web view lives inside that window.
        Ok(unsafe { raw_window_handle::WindowHandle::borrow_raw(self.0) })
    }
}

/// Where a link the view may not show goes, if anywhere.
fn outside_request(url: Url, outside: Outside) -> Option<Request> {
    (outside == Outside::Browser && matches!(url.scheme(), "http" | "https" | "mailto")).then_some(Request::Browser(url))
}

fn build(spec: &WebWindowSpec, sender: async_channel::Sender<Request>, parent: &Parent, viewport: Size<Pixels>) -> wry::Result<WebView> {
    let (navigation, new_window, loaded, titles) = (sender.clone(), sender.clone(), sender.clone(), sender);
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
        .with_document_title_changed_handler(move |title| {
            let _ = titles.try_send(Request::Title(title));
        })
        .with_bounds(page_area(viewport, px(0.)));
    let webview = with_profile(builder, spec.profile).build_as_child(parent)?;
    // Without the handler the page could be clicked past a certificate error: then the page is not opened at all.
    #[cfg(windows)]
    refuse_certificate_errors(&webview).map_err(|e| wry::Error::WebView2Error(webview2_com::Error::WindowsError(e)))?;
    Ok(webview)
}

/// Puts the login cookies into the web view, then loads the first page: on the Mac once WebKit confirmed them (it
/// answers on the main run loop, see `web_cookies`), on Windows directly.
fn start_loading(webview: &WebView, spec: &WebWindowSpec, loader: async_channel::Sender<Request>) {
    let url = spec.url.clone();
    #[cfg(target_os = "macos")]
    super::web_cookies::set_all(webview, &spec.cookies, move || {
        let _ = loader.try_send(Request::Here(url));
    });
    #[cfg(not(target_os = "macos"))]
    {
        for cookie in &spec.cookies {
            if let Err(e) = webview.set_cookie(&to_wry_cookie(cookie)) {
                log::error!("giving the web view its login: {e}");
            }
        }
        let _ = loader.try_send(Request::Here(url));
    }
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

#[cfg(not(target_os = "macos"))]
fn to_wry_cookie(cookie: &WebCookie) -> Cookie<'static> {
    Cookie::build((cookie.name.clone(), cookie.value.clone()))
        .domain(cookie.domain.clone())
        .path(cookie.path.clone())
        .secure(cookie.secure)
        .http_only(cookie.http_only)
        .build()
}

/// The part of a `size` window below `top` where the page goes.
fn page_area(size: Size<Pixels>, top: Pixels) -> Rect {
    let top = f32::from(top).min(f32::from(size.height));
    Rect {
        position: LogicalPosition::new(0.0, top as f64).into(),
        size: LogicalSize::new(f32::from(size.width) as f64, (f32::from(size.height) - top) as f64).into(),
    }
}

impl Render for WebWindow {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let t = theme(cx).clone();
        let stuck = self.challenge == Challenge::Stuck;
        let url = self.current_url();
        match &mut self.content {
            Content::Shown { webview, laid_out } => {
                let viewport = window.viewport_size();
                let top = px(if stuck { NOTICE_HEIGHT } else { 0. });
                if *laid_out != Some((viewport, top)) {
                    *laid_out = Some((viewport, top));
                    if let Err(e) = webview.set_bounds(page_area(viewport, top)) {
                        log::error!("resizing the web view: {e}");
                    }
                }
                div().size_full().bg(t.bg).when(stuck, |d| {
                    d.child(
                        div()
                            .h(px(NOTICE_HEIGHT))
                            .px(px(16.))
                            .flex()
                            .items_center()
                            .gap(px(12.))
                            .bg(t.bg_2)
                            .border_b_1()
                            .border_color(t.border)
                            .child(div().flex_1().text_size(px(size::SMALL)).text_color(t.text).child(CHALLENGE_NOTICE))
                            .when_some(url, |d, url| {
                                d.child(
                                    Button::new("open-in-browser")
                                        .label("Open in browser")
                                        .on_click(move |_, _, cx| open_in_browser(&url, cx)),
                                )
                            }),
                    )
                })
            }
            Content::Opening => div().size_full().bg(t.bg),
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
