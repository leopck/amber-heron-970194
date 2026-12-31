import Foundation

enum SharedSettingsError: Error, LocalizedError {
    case missingInfoKey(String)
    case appGroupUnavailable(String)
    case notConfigured

    var errorDescription: String? {
        switch self {
        case .missingInfoKey(let key):
            "The app was built without \(key) in its Info.plist."
        case .appGroupUnavailable(let group):
            "The app group \(group) is not available. The app was signed without its App Groups entitlement."
        case .notConfigured:
            "Sign in to AgentHub in the app first."
        }
    }
}

/// What the app and its broadcast extension share: the app group (server address, device identity, the extension's
/// heartbeat) and the keychain group (the login). Nothing secret is kept in the app group.
struct SharedSettings: Sendable {
    let appGroup: String
    let keychainGroup: String
    let containerURL: URL
    private let defaultsSuite: String

    private enum Key {
        static let server = "server"
        static let deviceID = "device.id"
        static let deviceName = "device.name"
        static let allowViewing = "device.allowControl"
        static let allowAgents = "device.allowAgents"
    }

    init(bundle: Bundle = .main) throws(SharedSettingsError) {
        appGroup = try Self.infoString("AgentHubAppGroup", in: bundle)
        keychainGroup = try Self.infoString("AgentHubKeychainGroup", in: bundle)
        guard let container = FileManager.default.containerURL(forSecurityApplicationGroupIdentifier: appGroup),
              UserDefaults(suiteName: appGroup) != nil else {
            throw .appGroupUnavailable(appGroup)
        }
        containerURL = container
        defaultsSuite = appGroup
    }

    /// UserDefaults is not Sendable, so each use opens the suite; UserDefaults caches it per process. `init` checked
    /// that the suite opens.
    var defaults: UserDefaults {
        UserDefaults(suiteName: defaultsSuite)!
    }

    /// The core's local store, image cache and logs.
    var dataDirectory: URL {
        containerURL.appending(path: "AgentHub", directoryHint: .isDirectory)
    }

    var server: URL? {
        get { defaults.url(forKey: Key.server) }
        nonmutating set { defaults.set(newValue, forKey: Key.server) }
    }

    var deviceName: String? {
        get { defaults.string(forKey: Key.deviceName) }
        nonmutating set { defaults.set(newValue, forKey: Key.deviceName) }
    }

    /// Others may watch this iPhone's screen while it is shared: the server's "Allow control" (an iPhone takes no input).
    var allowViewing: Bool {
        get { defaults.bool(forKey: Key.allowViewing) }
        nonmutating set { defaults.set(newValue, forKey: Key.allowViewing) }
    }

    /// Agents may look at the shared screen.
    var allowAgents: Bool {
        get { defaults.bool(forKey: Key.allowAgents) }
        nonmutating set { defaults.set(newValue, forKey: Key.allowAgents) }
    }

    /// This iPhone as its `hello` describes it. iOS lets no app tap elsewhere, so it offers its screen only. The app
    /// stores the device's name; the extension cannot ask UIKit for it.
    func deviceInfo(push: HubPush) -> HubDeviceInfo {
        HubDeviceInfo(
            id: deviceID(), name: deviceName ?? "iPhone", platform: .ios, screen: true, input: false, elements: false,
            allowControl: allowViewing, allowAgents: allowAgents, push: push)
    }

    /// Made once per installation; the server knows this iPhone by it. 32 characters of `A-Za-z0-9`, inside the
    /// server's `[A-Za-z0-9_-]{8,64}`.
    func deviceID() -> String {
        if let existing = defaults.string(forKey: Key.deviceID) { return existing }
        let alphabet = Array("ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789")
        var generator = SystemRandomNumberGenerator()
        let id = String((0..<32).map { _ in alphabet[Int(generator.next(upperBound: UInt(alphabet.count)))] })
        defaults.set(id, forKey: Key.deviceID)
        return id
    }

    private static func infoString(_ key: String, in bundle: Bundle) throws(SharedSettingsError) -> String {
        guard let value = bundle.object(forInfoDictionaryKey: key) as? String, !value.isEmpty else {
            throw .missingInfoKey(key)
        }
        return value
    }
}
