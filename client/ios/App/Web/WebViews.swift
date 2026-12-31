import AgentHubKit
import SwiftUI
import WebKit

/// The House, `<server>/house/`, signed in with the app's login. The web view keeps no data of its own: the cookies
/// are handed over each time it opens, from the login the core holds. It stays on the server's origin, so the login
/// never reaches another site; web links elsewhere open in Safari.
struct HouseView: UIViewRepresentable {
    let url: URL
    let cookies: [HTTPCookie]

    func makeCoordinator() -> OriginGuard { OriginGuard(server: url) }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = context.coordinator
        webView.allowsBackForwardNavigationGestures = true
        webView.isInspectable = isDebugBuild
        Task { @MainActor in
            for cookie in cookies { await configuration.websiteDataStore.httpCookieStore.setCookie(cookie) }
            webView.load(URLRequest(url: url))
        }
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {}
}

@MainActor
final class OriginGuard: NSObject, WKNavigationDelegate {
    private let server: URL

    init(server: URL) {
        self.server = server
    }

    func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard let target = action.request.url else { return .cancel }
        if ServerAddress.isSameOrigin(target, as: server) { return .allow }
        if action.targetFrame?.isMainFrame != false, let external = ServerAddress.linkTarget(target, server: server) {
            await UIApplication.shared.open(external)
        }
        return .cancel
    }
}

/// Cloudflare Access in front of the server wants a login in a browser. This shows its page and, once Access set its
/// `CF_Authorization` cookie for the server, hands the cookie's value back.
struct AccessLoginView: UIViewRepresentable {
    static let cookieName = "CF_Authorization"

    let loginURL: URL
    let serverHost: String
    let onCookie: @MainActor (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(serverHost: serverHost, onCookie: onCookie)
    }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        context.coordinator.observe(configuration.websiteDataStore.httpCookieStore)
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.load(URLRequest(url: loginURL))
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {}

    @MainActor
    final class Coordinator: NSObject, WKHTTPCookieStoreObserver {
        private let serverHost: String
        private let onCookie: @MainActor (String) -> Void
        private var cookieStore: WKHTTPCookieStore?
        private var delivered = false

        init(serverHost: String, onCookie: @escaping @MainActor (String) -> Void) {
            self.serverHost = serverHost
            self.onCookie = onCookie
        }

        func observe(_ store: WKHTTPCookieStore) {
            cookieStore = store
            store.add(self)
        }

        nonisolated func cookiesDidChange(in cookieStore: WKHTTPCookieStore) {
            Task { @MainActor in await self.deliverAccessCookie() }
        }

        private func deliverAccessCookie() async {
            guard !delivered, let cookies = await cookieStore?.allCookies(),
                  let cookie = cookies.first(where: isAccessCookie) else { return }
            delivered = true
            onCookie(cookie.value)
        }

        private func isAccessCookie(_ cookie: HTTPCookie) -> Bool {
            guard cookie.name == AccessLoginView.cookieName else { return false }
            let domain = cookie.domain.hasPrefix(".") ? String(cookie.domain.dropFirst()) : cookie.domain
            return serverHost == domain || serverHost.hasSuffix(".\(domain)")
        }
    }
}

#if DEBUG
let isDebugBuild = true
#else
let isDebugBuild = false
#endif
