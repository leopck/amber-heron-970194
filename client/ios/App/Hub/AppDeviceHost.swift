import Foundation

/// This iPhone as a device of its owner while the app itself holds the connection, that is while no screen broadcast
/// runs. iOS shows another app's screen only to a broadcast extension and lets no app tap or type elsewhere, so every
/// request is answered with what the person can do about it.
final class AppDeviceHost: DeviceHost {
    static let startBroadcastFirst = String(
        localized: "Start screen sharing on the iPhone first: open AgentHub, Devices, and tap Share this screen.")
    static let noInput = String(localized: "iOS lets no app tap or type in other apps, so this iPhone can only be watched.")

    func screen() throws -> ScreenSize {
        throw CoreError.Refused(message: Self.startBroadcastFirst)
    }

    func startCapture(sink: FrameSink) throws {
        throw CoreError.Refused(message: Self.startBroadcastFirst)
    }

    func stopCapture() {}

    func input(events: [InputEvent]) throws {
        throw CoreError.Unsupported(message: Self.noInput)
    }

    func call(call: Call, cancel: CancelToken) throws -> CallAnswer {
        switch call {
        case .act: throw CoreError.Unsupported(message: Self.noInput)
        default: throw CoreError.Refused(message: Self.startBroadcastFirst)
        }
    }

    func sessionChanged(sessions: [SessionInfo]) {}
}
