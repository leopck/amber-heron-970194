//! The web view's cookie store on the Mac, answered through completion handlers. wry's own cookie calls block the main
//! thread for at most one second while WebKit answers, which is too short while WebKit's process starts: the House
//! then showed "timed out waiting for cookies response" instead of the page.

use std::{cell::Cell, ptr::NonNull, rc::Rc};

use agenthub_core::WebCookie;
use block2::RcBlock;
use objc2::{rc::Retained, runtime::AnyObject};
use objc2_foundation::{
    NSArray, NSDictionary, NSHTTPCookie, NSHTTPCookieDomain, NSHTTPCookieName, NSHTTPCookiePath, NSHTTPCookiePropertyKey,
    NSHTTPCookieSecure, NSHTTPCookieValue, NSString, ns_string,
};
use objc2_web_kit::WKHTTPCookieStore;
use wry::{WebView, WebViewExtMacOS};

fn store_of(webview: &WebView) -> Retained<WKHTTPCookieStore> {
    // SAFETY: plain getters of a live WKWebView on the main thread.
    unsafe { webview.webview().configuration().websiteDataStore().httpCookieStore() }
}

/// Puts `cookies` into the web view's store one after the other, then runs `done` (on the main thread).
pub fn set_all(webview: &WebView, cookies: &[WebCookie], done: impl FnOnce() + 'static) {
    let store = store_of(webview);
    let remaining: Vec<Retained<NSHTTPCookie>> = cookies.iter().filter_map(to_ns_cookie).collect();
    set_next(store, remaining, Box::new(done));
}

fn set_next(store: Retained<WKHTTPCookieStore>, mut remaining: Vec<Retained<NSHTTPCookie>>, done: Box<dyn FnOnce()>) {
    let Some(cookie) = remaining.pop() else { return done() };
    let next = Rc::new(Cell::new(Some((store.clone(), remaining, done))));
    let block = RcBlock::new(move || {
        if let Some((store, remaining, done)) = next.take() {
            set_next(store, remaining, done);
        }
    });
    // SAFETY: a valid cookie and a block that lives as long as WebKit keeps it.
    unsafe { store.setCookie_completionHandler(&cookie, Some(&block)) };
}

/// Finds the value of cookie `name` for `domain` in the web view's store and hands it to `done` (main thread).
pub fn find(webview: &WebView, name: &str, domain: &str, done: impl FnOnce(Option<String>) + 'static) {
    let (name, domain) = (name.to_owned(), domain.to_owned());
    let done = Cell::new(Some(done));
    let block = RcBlock::new(move |cookies: NonNull<NSArray<NSHTTPCookie>>| {
        // SAFETY: WebKit hands a valid array for the duration of the callback.
        let cookies = unsafe { cookies.as_ref() };
        let found = cookies.iter().find(|cookie| {
            cookie.name().to_string() == name && cookie.domain().to_string().trim_start_matches('.') == domain.trim_start_matches('.')
        });
        if let Some(done) = done.take() {
            done(found.map(|cookie| cookie.value().to_string()));
        }
    });
    // SAFETY: the block lives as long as WebKit keeps it.
    unsafe { store_of(webview).getAllCookies(&block) };
}

/// The cookie WebKit stores. `Secure` and `HttpOnly` are flags: present means set, whatever their value, so a cookie
/// for a plain-http server (a home network address) must not carry `Secure` at all, or it is never sent there.
fn to_ns_cookie(cookie: &WebCookie) -> Option<Retained<NSHTTPCookie>> {
    let (name, value, path, domain) = (
        NSString::from_str(&cookie.name),
        NSString::from_str(&cookie.value),
        NSString::from_str(&cookie.path),
        NSString::from_str(&cookie.domain),
    );
    let yes: &NSString = ns_string!("TRUE");
    // SAFETY: the property keys are immutable Foundation constants.
    let mut keys: Vec<&NSHTTPCookiePropertyKey> = unsafe { vec![NSHTTPCookieName, NSHTTPCookieValue, NSHTTPCookiePath, NSHTTPCookieDomain] };
    let mut values: Vec<&AnyObject> = vec![&name, &value, &path, &domain];
    if cookie.secure {
        // SAFETY: as above.
        keys.push(unsafe { NSHTTPCookieSecure });
        values.push(yes);
    }
    if cookie.http_only {
        keys.push(ns_string!("HttpOnly"));
        values.push(yes);
    }
    let properties = NSDictionary::from_slices(&keys, &values);
    // SAFETY: the dictionary maps cookie property keys to strings, as the method expects.
    unsafe { NSHTTPCookie::cookieWithProperties(&properties) }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn cookie(secure: bool) -> WebCookie {
        WebCookie {
            name: "ah_session".into(),
            value: "abc".into(),
            domain: "192.168.77.20".into(),
            path: "/".into(),
            secure,
            http_only: true,
        }
    }

    #[test]
    fn a_cookie_for_a_plain_http_server_is_not_marked_secure() {
        let built = to_ns_cookie(&cookie(false)).expect("a valid cookie");
        assert!(!built.isSecure(), "WebKit would never send it over http");
        assert!(built.isHTTPOnly());
        assert_eq!(built.domain().to_string(), "192.168.77.20");
        assert_eq!(built.path().to_string(), "/");
        assert_eq!(built.value().to_string(), "abc");
    }

    #[test]
    fn a_cookie_for_an_https_server_stays_secure() {
        assert!(to_ns_cookie(&cookie(true)).expect("a valid cookie").isSecure());
    }
}
