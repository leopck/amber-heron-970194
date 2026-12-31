/// Core stamps pages and turns with a revision that only grows. The stored page, the server's newer page and live
/// turn updates reach a conversation in any order; these rules keep the newest of each.
public struct PageRevisions: Sendable {
    private var shown: UInt64?

    public init() {}

    /// Whether a page may replace what is shown: not when an older page arrives after a newer one.
    public mutating func accept(_ revision: UInt64) -> Bool {
        if let shown, revision < shown { return false }
        shown = revision
        return true
    }
}

public enum TurnRevisions {
    /// Whether an incoming copy of a turn should replace the one held: not when a live update already moved it on.
    public static func shouldReplace(held: UInt64?, with incoming: UInt64) -> Bool {
        guard let held else { return true }
        return incoming >= held
    }
}
