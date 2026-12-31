import Foundation

/// What iOS does not let any app do, in the words the person and agents are told.
enum AppleLimits {
    static let noInput = String(localized: "iOS lets no app tap or type in other apps, so this iPhone can only be watched.")
    static let noOverlay = String(localized: "iOS lets no app draw over other apps.")
    static let startBroadcastFirst = String(
        localized: "Start screen sharing on the iPhone first: open AgentHub, Devices, and tap Share this screen.")
}
