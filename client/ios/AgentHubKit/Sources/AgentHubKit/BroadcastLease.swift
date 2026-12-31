import Foundation

/// Who holds this iPhone's device connection. While a screen broadcast runs, its extension does: iOS suspends the
/// app, so only the extension can answer a viewer. The extension writes a heartbeat into the shared app group; the
/// app takes the connection back when the broadcast says it ended or when the heartbeat stops, because iOS may end
/// the extension without notice.
public struct BroadcastLease: Equatable, Sendable {
    public static let heartbeatInterval: TimeInterval = 2
    public static let staleAfter: TimeInterval = 3 * heartbeatInterval
    /// Key in the app group's UserDefaults: seconds since 1970 of the extension's last heartbeat.
    public static let heartbeatKey = "broadcast.heartbeat"

    public let lastHeartbeat: Date?

    public init(lastHeartbeat: Date?) {
        self.lastHeartbeat = lastHeartbeat
    }

    public init(defaults: UserDefaults) {
        let seconds = defaults.double(forKey: Self.heartbeatKey)
        self.init(lastHeartbeat: seconds > 0 ? Date(timeIntervalSince1970: seconds) : nil)
    }

    public func isHeld(at now: Date) -> Bool {
        guard let lastHeartbeat else { return false }
        return now.timeIntervalSince(lastHeartbeat) < Self.staleAfter
    }

    public static func beat(at now: Date, in defaults: UserDefaults) {
        defaults.set(now.timeIntervalSince1970, forKey: heartbeatKey)
    }

    public static func release(in defaults: UserDefaults) {
        defaults.removeObject(forKey: heartbeatKey)
    }
}

/// Darwin notifications between the app and its broadcast extension; they carry no data, the app group does.
public enum BroadcastSignal: String, Sendable, CaseIterable {
    case started = "com.agenthub.broadcast.started"
    case ended = "com.agenthub.broadcast.ended"
    /// From the app to the extension: stop every agent on this device now.
    case stopAgents = "com.agenthub.broadcast.stop-agents"
}
