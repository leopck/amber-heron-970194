import AgentHubKit
import Foundation
import Observation
import UIKit

/// The signed-in state of the app and the one `HubClient` behind it. Events from the core arrive on the core's
/// threads, are queued, and are applied here on the main actor, one after another.
@MainActor
@Observable
final class Hub {
    enum Phase {
        case starting
        case signedOut
        /// A login is saved but the server could not be asked whether it still holds.
        case unreachable(message: String)
        case signedIn(HubUser)
    }

    private(set) var phase: Phase = .starting
    private(set) var connection: HubConnectionState = .connecting
    /// The server's DEVICE_CONTROL switch; viewing, agents and the assistant are refused while it is off.
    private(set) var deviceControlAllowed = false
    private(set) var meta: HubMeta?
    /// Set when Cloudflare Access wants a login before the server can be reached.
    var accessLogin: AccessLogin?
    /// Counts the Access logins that gave the core a cookie; the sign-in form then signs in again by itself.
    private(set) var accessLoginsFinished = 0
    /// Set when Cloudflare's browser check stopped the app; the sign-in screen and Settings then ask for the app key.
    private(set) var appKeyProblem: AppKeyProblem?
    /// Where a tapped notification leads; the root view consumes it.
    var pendingRoute: AppRoute?

    let settings: SharedSettings
    let notifications = NotificationsModel()
    let devices: DevicesModel
    private(set) var client: HubClient?
    /// The server `client` talks to. `settings.server` names it only after the first successful sign-in.
    private var clientServer: URL?
    private var openConversations: [String: WeakConversation] = [:]
    private var eventTask: Task<Void, Never>?
    @ObservationIgnored private var powerObserver: NSObjectProtocol?

    init(settings: SharedSettings) {
        self.settings = settings
        devices = DevicesModel(settings: settings)
    }

    var server: URL? { settings.server }

    var isSignedIn: Bool {
        if case .signedIn = phase { true } else { false }
    }

    /// Restores the saved login, if any. Called once at launch.
    func start() async {
        // Leaves the "not reachable" screen at once, so its Try again button cannot start a second client.
        phase = .starting
        #if DEBUG
        if await followUITestLaunchOptions() { return }
        #endif
        guard let server = settings.server else { phase = .signedOut; return }
        do {
            let client = try await makeClient(server: server)
            meta = try await client.meta()
            if let user = meta?.user { signedIn(user, with: client) } else { phase = .signedOut }
        } catch CoreError.SignedOut {
            phase = .signedOut
        } catch CoreError.CloudflareChallenge(_, let appKeySent) {
            appKeyProblem = AppKeyProblem(appKeySent: appKeySent)
            phase = .signedOut
        } catch {
            phase = .unreachable(message: error.userMessage)
        }
    }

    #if DEBUG
    /// UI tests (UITests/ScreenshotTests.swift) start with nothing kept from an earlier test, such as a saved app key,
    /// and may pass a login to use without the sign-in form. After a sign-in through the form iOS offers to save the
    /// password, and its sheet arrives at an unforeseeable moment over the app and takes the next tap.
    /// Returns true when the launch options signed in (or failed to), so `start` has nothing left to do.
    private func followUITestLaunchOptions() async -> Bool {
        let options = UserDefaults.standard
        if options.bool(forKey: "AgentHubResetLogin") {
            settings.server = nil
            try? Keychain(accessGroup: settings.keychainGroup).removeAll()
        }
        guard let server = options.string(forKey: "AgentHubTestServer").flatMap(URL.init(string:)),
              let username = options.string(forKey: "AgentHubTestUsername"),
              let password = options.string(forKey: "AgentHubTestPassword") else { return false }
        do {
            try await signIn(server: server, username: username, password: password, appKey: nil)
        } catch {
            phase = .unreachable(message: error.userMessage)
        }
        return true
    }
    #endif

    /// `appKey`: for Cloudflare's browser check; nil keeps the one the core holds.
    func signIn(server: URL, username: String, password: String, appKey: String?) async throws {
        let client = try await makeClient(server: server)
        if let appKey { try await client.setAppKey(key: appKey) }
        let user: HubUser
        do {
            user = try await client.login(username: username, password: password)
        } catch CoreError.CloudflareChallenge(let reason, let appKeySent) {
            appKeyProblem = AppKeyProblem(appKeySent: appKeySent)
            throw CoreError.CloudflareChallenge(reason: reason, appKeySent: appKeySent)
        }
        appKeyProblem = nil
        settings.server = server
        meta = try await client.meta()
        signedIn(user, with: client)
    }

    func signOut() async {
        // The core sends `push: null` before it signs out. Signing out works offline too: the local login is gone
        // either way, and the server ends a session nobody uses when it runs out.
        try? await client?.logout()
        tearDown()
        phase = .signedOut
    }

    func finishAccessLogin(cookie: String) async {
        accessLogin = nil
        guard let client else { return }
        do {
            try await client.setAccessCookie(value: cookie)
            accessLoginsFinished += 1
            if isSignedIn { await refreshMeta() }
        } catch {
            phase = .unreachable(message: error.userMessage)
        }
    }

    /// Each refused request names a new login address. An open login stays as it is: loading the new address would
    /// drop the emailed code's form while the person is fetching the code from their mail app.
    private func showAccessLogin(_ address: String) {
        guard accessLogin == nil, let server = clientServer, let loginURL = URL(string: address) else { return }
        accessLogin = AccessLogin(loginURL: loginURL, server: server)
    }

    /// Keeps (or with nil forgets) the app key; live answers and the device link try again with it.
    func setAppKey(_ key: String?) async throws {
        guard let client else { return }
        try await client.setAppKey(key: key)
        appKeyProblem = nil
    }

    var hasAppKey: Bool { client?.hasAppKey() ?? false }

    func refreshMeta() async {
        guard let client else { return }
        if let fresh = try? await client.meta() { meta = fresh }
    }

    /// A conversation screen registers itself so live updates reach it while it is open.
    func register(_ model: ConversationModel) {
        openConversations[model.conversationID] = WeakConversation(model: model)
    }

    // MARK: Setup

    private func makeClient(server: URL) async throws -> HubClient {
        tearDown()
        let (stream, continuation) = AsyncStream.makeStream(of: HubEvent.self)
        let config = HubConfig(
            server: server.absoluteString,
            dataDir: settings.dataDirectory.path(percentEncoded: false),
            device: devices.thisDevice(push: .keep)
        )
        let listener = EventRelay(continuation: continuation)
        let secrets = CoreSecrets(keychain: Keychain(accessGroup: settings.keychainGroup))
        // The core opens its store and reads the login from the keychain here, which takes long on a cold device;
        // the main thread keeps taking touches meanwhile.
        let client = try await Task.detached {
            try HubClient(config: config, listener: listener, secrets: secrets)
        }.value
        self.client = client
        clientServer = server
        eventTask = Task { [weak self] in
            for await event in stream { self?.handle(event) }
        }
        return client
    }

    private func signedIn(_ user: HubUser, with client: HubClient) {
        phase = .signedIn(user)
        followLowPowerMode(client)
        devices.attach(client)
        notifications.attach(client)
        client.setHost(host: AppDeviceHost())
        PushRegistrar.shared.attach(client)
    }

    /// Without the device link, core asks for notifications every minute; in Low Power Mode every five.
    private func followLowPowerMode(_ client: HubClient) {
        client.setPowerSaving(saving: ProcessInfo.processInfo.isLowPowerModeEnabled)
        powerObserver = NotificationCenter.default.addObserver(
            forName: .NSProcessInfoPowerStateDidChange, object: nil, queue: .main
        ) { [weak client] _ in
            client?.setPowerSaving(saving: ProcessInfo.processInfo.isLowPowerModeEnabled)
        }
    }

    private func tearDown() {
        if let powerObserver { NotificationCenter.default.removeObserver(powerObserver) }
        powerObserver = nil
        eventTask?.cancel()
        eventTask = nil
        devices.detach()
        notifications.detach()
        openConversations.removeAll()
        client = nil
    }

    // MARK: Events

    private func handle(_ event: HubEvent) {
        switch event {
        case .connection(let state):
            connection = state
            deviceControlAllowed = client?.serverAllowsDeviceControl() ?? false
            if case .needsAccessLogin(let url) = state { showAccessLogin(url) }
            if case .cloudflareChallenge(let appKeySent) = state { appKeyProblem = AppKeyProblem(appKeySent: appKeySent) }
            if case .online = state { appKeyProblem = nil }
        case .conversation(let id, let page):
            conversation(id)?.applyNewest(page)
        case .indexGrew:
            // The chat list pages through history with `earlierTurns` as the person scrolls up, so a longer index
            // changes nothing on screen.
            break
        case .turn(let conversationID, let turn, let change):
            conversation(conversationID)?.apply(turn, change: change)
        case .notification(let notification):
            notifications.received(notification)
            if notification.status == .unread { LocalNotifier.announce(notification) }
        case .devices(let list):
            devices.update(list)
        case .screenChanged(let session):
            devices.remote?.screenChanged(session)
        case .screenResized(let session, let size):
            devices.remote?.screenResized(session, to: size)
        case .sessionClosed(let session, let reason):
            devices.remote?.sessionClosed(session, reason: reason)
        case .hosting:
            // While the app holds the connection it refuses every session (AppDeviceHost), so nobody is hosted here.
            break
        case .assist(let assist, let assistEvent):
            devices.assistant?.handle(assistEvent, of: assist)
        case .signedOut:
            tearDown()
            phase = .signedOut
        }
    }

    private func conversation(_ id: String) -> ConversationModel? {
        guard let entry = openConversations[id] else { return nil }
        guard let model = entry.model else {
            openConversations[id] = nil
            return nil
        }
        return model
    }
}

private struct WeakConversation {
    weak var model: ConversationModel?
}

/// Hands the core's events to the main actor in the order they happened.
private final class EventRelay: HubEventListener {
    private let continuation: AsyncStream<HubEvent>.Continuation

    init(continuation: AsyncStream<HubEvent>.Continuation) {
        self.continuation = continuation
    }

    func onEvent(event: HubEvent) {
        continuation.yield(event)
    }

    deinit {
        continuation.finish()
    }
}
