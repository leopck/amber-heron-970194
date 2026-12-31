import AgentHubKit
import Foundation
import Observation
import UIKit

/// The signed-in state of the app and the one core `Client` behind it. Events from the core arrive on the core's
/// threads, are queued, and are applied here on the main actor, one after another.
@MainActor
@Observable
final class Hub {
    enum Phase {
        case starting
        case signedOut
        /// A login is saved but the server could not be asked whether it still holds.
        case unreachable(message: String)
        case signedIn(User)
    }

    private(set) var phase: Phase = .starting
    private(set) var connection: ConnectionState = .connecting
    private(set) var meta: Meta?
    /// Set when Cloudflare Access wants a login before the server can be reached.
    var accessLogin: URL?
    /// Where a tapped notification leads; the root view consumes it.
    var pendingRoute: AppRoute?

    let settings: SharedSettings
    let notifications = NotificationsModel()
    let devices: DevicesModel
    private(set) var client: Client?
    private var openConversations: [String: WeakConversation] = [:]
    private var eventTask: Task<Void, Never>?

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
        #if DEBUG
        // UI tests start from the sign-in screen (UITests/ScreenshotTests.swift).
        if UserDefaults.standard.bool(forKey: "AgentHubResetLogin") { settings.server = nil }
        #endif
        guard let server = settings.server else { phase = .signedOut; return }
        do {
            let client = try makeClient(server: server)
            meta = try await client.meta()
            if let user = meta?.user { signedIn(user, with: client) } else { phase = .signedOut }
        } catch CoreError.SignedOut {
            phase = .signedOut
        } catch {
            phase = .unreachable(message: error.localizedDescription)
        }
    }

    func signIn(server: URL, username: String, password: String) async throws {
        let client = try makeClient(server: server)
        let user = try await client.login(username: username, password: password)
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

    func finishAccessLogin(cookie: String) {
        accessLogin = nil
        client?.setAccessCookie(value: cookie)
    }

    func refreshMeta() async {
        guard let client else { return }
        if let fresh = try? await client.meta() { meta = fresh }
    }

    /// A conversation screen registers itself so live updates reach it while it is open.
    func register(_ model: ConversationModel) {
        openConversations[model.conversationID] = WeakConversation(model: model)
    }

    // MARK: Setup

    private func makeClient(server: URL) throws -> Client {
        tearDown()
        let (stream, continuation) = AsyncStream.makeStream(of: Event.self)
        let config = ClientConfig(
            server: server.absoluteString,
            dataDir: settings.dataDirectory.path(percentEncoded: false),
            device: devices.thisDevice(push: .keep),
            secrets: CoreSecrets(keychain: Keychain(accessGroup: settings.keychainGroup))
        )
        let client = try Client(config: config, listener: EventRelay(continuation: continuation))
        self.client = client
        eventTask = Task { [weak self] in
            for await event in stream { self?.handle(event) }
        }
        return client
    }

    private func signedIn(_ user: User, with client: Client) {
        phase = .signedIn(user)
        devices.attach(client)
        notifications.attach(client)
        client.setHost(host: AppDeviceHost())
        PushRegistrar.shared.attach(client)
    }

    private func tearDown() {
        eventTask?.cancel()
        eventTask = nil
        devices.detach()
        notifications.detach()
        openConversations.removeAll()
        client = nil
    }

    // MARK: Events

    private func handle(_ event: Event) {
        switch event {
        case .connection(let state):
            connection = state
            if case .needsAccessLogin(let url) = state { accessLogin = URL(string: url) }
        case .conversation(let id, let change):
            conversation(id)?.apply(change)
        case .turn(let conversationID, let turn, let change):
            conversation(conversationID)?.apply(turn, change: change)
        case .notification(let notification):
            notifications.received(notification)
            LocalNotifier.announce(notification)
        case .devices(let list):
            devices.update(list)
        case .session(let sessionEvent):
            devices.handle(sessionEvent)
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
private final class EventRelay: EventListener {
    private let continuation: AsyncStream<Event>.Continuation

    init(continuation: AsyncStream<Event>.Continuation) {
        self.continuation = continuation
    }

    func onEvent(event: Event) {
        continuation.yield(event)
    }

    deinit {
        continuation.finish()
    }
}
