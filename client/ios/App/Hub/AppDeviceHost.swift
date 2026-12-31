import Foundation

/// This iPhone as a device of its owner while the app itself holds the connection, that is while no screen broadcast
/// runs. iOS shows another app's screen only to a broadcast extension and lets no app tap or type elsewhere, so every
/// request is answered with what the person can do about it.
final class AppDeviceHost: HubDeviceHost {
    func screen() throws -> HubScreenSize {
        throw CoreError.Failed(message: AppleLimits.startBroadcastFirst)
    }

    func startCapture(sink: HubFrameSink) throws {
        throw CoreError.Failed(message: AppleLimits.startBroadcastFirst)
    }

    func stopCapture() {}

    func input(events: [HubInputEvent]) throws {
        throw CoreError.Failed(message: AppleLimits.noInput)
    }

    func call(call: HubCall, cancel: HubCancelToken) throws -> HubCallAnswer {
        switch call {
        case .act: throw CoreError.Failed(message: AppleLimits.noInput)
        case .show: throw CoreError.Failed(message: AppleLimits.noOverlay)
        case .look, .approve: throw CoreError.Failed(message: AppleLimits.startBroadcastFirst)
        }
    }

    func sessionChanged(sessions: [HubSessionInfo]) {}
}
