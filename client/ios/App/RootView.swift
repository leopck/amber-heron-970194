import AgentHubKit
import SwiftUI

struct RootView: View {
    @Environment(Hub.self) private var hub
    @Environment(\.scenePhase) private var scenePhase

    var body: some View {
        @Bindable var hub = hub
        Group {
            switch hub.phase {
            case .starting:
                ProgressView()
            case .signedOut:
                SignInView()
            case .unreachable(let message):
                ContentUnavailableView {
                    Label("Your AgentHub is not reachable", systemImage: "wifi.exclamationmark")
                } description: {
                    Text(message)
                } actions: {
                    Button("Try again") { Task { await hub.start() } }
                    Button("Sign in again") { Task { await hub.signOut() } }
                }
            case .signedIn(let user):
                if let client = hub.client {
                    MainView(user: user, browse: BrowseModel(client: client))
                }
            }
        }
        .sheet(item: Binding(get: { hub.accessLogin.map(AccessURL.init) }, set: { hub.accessLogin = $0?.url })) { access in
            NavigationStack {
                if let server = hub.server {
                    AccessLoginWindow(loginURL: access.url, server: server) { cookie in
                        Task { await hub.finishAccessLogin(cookie: cookie) }
                    }
                }
            }
        }
        .onChange(of: scenePhase) { _, phase in
            switch phase {
            case .active:
                hub.devices.checkBroadcast()
                hub.client?.refreshNotifications()
                Task { await hub.refreshMeta() }
            case .background:
                BackgroundRefresh.schedule()
            default:
                break
            }
        }
    }
}

private struct AccessURL: Identifiable {
    let url: URL
    var id: URL { url }
}

/// Signed in: chats, devices, the House, notifications and settings.
private struct MainView: View {
    enum Tab: Hashable {
        case chats, devices, house, notifications, settings
    }

    @Environment(Hub.self) private var hub
    let user: HubUser
    @State var browse: BrowseModel
    @State private var tab = Tab.chats

    var body: some View {
        TabView(selection: $tab) {
            ChatsView(browse: browse)
                .tabItem { Label("Chats", systemImage: "bubble.left.and.bubble.right") }
                .tag(Tab.chats)
            NavigationStack { DevicesView(model: hub.devices) }
                .tabItem { Label("Devices", systemImage: "laptopcomputer.and.iphone") }
                .tag(Tab.devices)
            if hub.meta?.house == true {
                NavigationStack { HouseScreen() }
                    .tabItem { Label("House", systemImage: "house") }
                    .tag(Tab.house)
            }
            NavigationStack { NotificationsView(model: hub.notifications) }
                .tabItem { Label("Notifications", systemImage: "bell") }
                .badge(Int(hub.notifications.unread))
                .tag(Tab.notifications)
            NavigationStack { SettingsView(user: user) }
                .tabItem { Label("Settings", systemImage: "gear") }
                .tag(Tab.settings)
        }
        .background { tabShortcuts }
        .onChange(of: hub.pendingRoute) { _, route in
            guard let route else { return }
            hub.pendingRoute = nil
            follow(route)
        }
    }

    /// ⌘1 to ⌘5 switch tabs with a hardware keyboard.
    private var tabShortcuts: some View {
        ForEach(Array([Tab.chats, .devices, .house, .notifications, .settings].enumerated()), id: \.offset) { index, target in
            Button("") { tab = target }
                .keyboardShortcut(KeyEquivalent(Character("\(index + 1)")), modifiers: .command)
                .disabled(hub.devices.remote != nil) // keys then go to the controlled device
                .hidden()
        }
    }

    private func follow(_ route: AppRoute) {
        switch route {
        case .conversation:
            tab = .chats
            Task { await browse.open(route) }
        case .house:
            tab = .house
        case .home:
            tab = .notifications
        }
    }
}

private struct HouseScreen: View {
    @Environment(Hub.self) private var hub
    @State private var page: Result<(url: URL, cookies: [HTTPCookie]), Error>?

    var body: some View {
        Group {
            switch page {
            case .success(let page)?: HouseView(url: page.url, cookies: page.cookies)
            case .failure(let error)?: ProblemView(text: error.userMessage)
            case nil: ProgressView()
            }
        }
        .navigationTitle("House")
        .navigationBarTitleDisplayMode(.inline)
        .task { page = open() }
    }

    private func open() -> Result<(url: URL, cookies: [HTTPCookie]), Error>? {
        guard let client = hub.client else { return nil }
        return Result {
            guard let url = URL(string: try client.houseUrl()) else { throw CoreError.Failed(message: "The House has no address.") }
            return (url, client.webCookies().compactMap(HTTPCookie.init))
        }
    }
}

extension HTTPCookie {
    convenience init?(_ cookie: HubWebCookie) {
        var properties: [HTTPCookiePropertyKey: Any] = [
            .name: cookie.name, .value: cookie.value, .domain: cookie.domain, .path: cookie.path,
        ]
        if cookie.secure { properties[.secure] = "TRUE" }
        if cookie.httpOnly { properties[HTTPCookiePropertyKey("HttpOnly")] = "TRUE" }
        self.init(properties: properties)
    }
}
