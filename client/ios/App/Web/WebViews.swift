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
        if ServerAddress.isSameOrigin(target, as: server) || ServerAddress.isInlineFrame(target)
            || ServerAddress.isCloudflareCheck(target) { return .allow }
        if action.targetFrame?.isMainFrame != false, let external = ServerAddress.linkTarget(target, server: server) {
            await UIApplication.shared.open(external)
        }
        return .cancel
    }
}

/// A Cloudflare Access login to show: the page Access named, and the server it protects.
struct AccessLogin: Identifiable {
    let loginURL: URL
    let server: URL
    var id: URL { loginURL }
}

/// Cloudflare Access in front of the server wants a login in a browser. Any site may be visited on the way (Access
/// sends people to identity providers such as Google), and the window shows which host is open. The
/// `CF_Authorization` cookie is taken only once the login has come back to the server's own origin.
struct AccessLoginWindow: View {
    let loginURL: URL
    let server: URL
    let onCookie: @MainActor (String) -> Void
    @State private var host = ""

    var body: some View {
        AccessLoginView(loginURL: loginURL, server: server, onHost: { host = $0 }, onCookie: onCookie)
            .navigationTitle("Cloudflare Access")
            .navigationBarTitleDisplayMode(.inline)
            .safeAreaInset(edge: .top) {
                Label(host, systemImage: server.host() == host ? "lock.fill" : "globe")
                    .font(.footnote).foregroundStyle(.secondary)
                    .frame(maxWidth: .infinity).padding(.vertical, 4).background(.bar)
            }
    }
}

private struct AccessLoginView: UIViewRepresentable {
    static let cookieName = "CF_Authorization"

    let loginURL: URL
    let server: URL
    let onHost: @MainActor (String) -> Void
    let onCookie: @MainActor (String) -> Void

    func makeCoordinator() -> Coordinator {
        Coordinator(server: server, onHost: onHost, onCookie: onCookie)
    }

    func makeUIView(context: Context) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = context.coordinator
        webView.load(URLRequest(url: loginURL))
        return webView
    }

    func updateUIView(_ webView: WKWebView, context: Context) {}

    @MainActor
    final class Coordinator: NSObject, WKNavigationDelegate {
        private let server: URL
        private let onHost: @MainActor (String) -> Void
        private let onCookie: @MainActor (String) -> Void
        private var delivered = false

        init(server: URL, onHost: @escaping @MainActor (String) -> Void, onCookie: @escaping @MainActor (String) -> Void) {
            self.server = server
            self.onHost = onHost
            self.onCookie = onCookie
        }

        func webView(_ webView: WKWebView, didCommit navigation: WKNavigation!) {
            onHost(webView.url?.host() ?? "")
        }

        /// Identity providers' pages may load, but only over https (or plain http on a private network). Certificate
        /// errors are not handled here, so WebKit refuses such pages and offers no way past them.
        func webView(_ webView: WKWebView, decidePolicyFor action: WKNavigationAction) async -> WKNavigationActionPolicy {
            guard let url = action.request.url else { return .cancel }
            return ServerAddress.mayLoad(url) || ServerAddress.isInlineFrame(url) ? .allow : .cancel
        }

        func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
            guard !delivered, let url = webView.url, ServerAddress.isSameOrigin(url, as: server) else { return }
            Task { await deliverAccessCookie(from: webView.configuration.websiteDataStore.httpCookieStore) }
        }

        private func deliverAccessCookie(from store: WKHTTPCookieStore) async {
            let cookies = await store.allCookies()
            guard !delivered, let cookie = cookies.first(where: isServersAccessCookie) else { return }
            delivered = true
            onCookie(cookie.value)
        }

        private func isServersAccessCookie(_ cookie: HTTPCookie) -> Bool {
            guard cookie.name == AccessLoginView.cookieName, let host = server.host()?.lowercased() else { return false }
            let domain = (cookie.domain.hasPrefix(".") ? String(cookie.domain.dropFirst()) : cookie.domain).lowercased()
            return host == domain || host.hasSuffix(".\(domain)")
        }
    }
}

#if DEBUG
let isDebugBuild = true
#else
let isDebugBuild = false
#endif
