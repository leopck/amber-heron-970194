import Foundation

/// The core keeps the login in the keychain group the broadcast extension can read too.
final class CoreSecrets: HubSecretStore {
    private let keychain: Keychain

    init(keychain: Keychain) {
        self.keychain = keychain
    }

    func get(key: String) throws -> String? {
        do { return try keychain.string(for: key) } catch { throw CoreError.Failed(message: error.localizedDescription) }
    }

    func set(key: String, value: String) throws {
        do { try keychain.set(value, for: key) } catch { throw CoreError.Failed(message: error.localizedDescription) }
    }

    func delete(key: String) throws {
        do { try keychain.remove(key) } catch { throw CoreError.Failed(message: error.localizedDescription) }
    }
}
