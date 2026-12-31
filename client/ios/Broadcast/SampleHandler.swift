import AgentHubKit
import ReplayKit

/// The screen broadcast. It takes over this iPhone's device connection from the app (same device id: the server
/// replaces the app's socket, which then stays quiet), shows the screen to the owner's viewers and agents, and gives
/// the connection back when it ends. A heartbeat in the app group tells the app it is still alive.
final class SampleHandler: RPBroadcastSampleHandler, @unchecked Sendable {
    private var link: HubDeviceLink?
    private var host: BroadcastHost?
    private var settings: SharedSettings?
    private var heartbeat: DispatchSourceTimer?

    override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        do {
            let settings = try SharedSettings()
            guard let server = settings.server else { throw SharedSettingsError.notConfigured }
            guard settings.allowViewing else { throw BroadcastError.viewingNotAllowed }
            let host = try BroadcastHost(settings: settings)
            link = try HubDeviceLink(
                server: server.absoluteString, device: settings.deviceInfo(name: UIDevice.current.name, push: .keep),
                secrets: CoreSecrets(keychain: Keychain(accessGroup: settings.keychainGroup)),
                host: host, listener: LinkListener(handler: self))
            self.host = host
            self.settings = settings
            startHeartbeat(settings)
            DarwinSignal.post(BroadcastSignal.started.rawValue)
        } catch {
            finishBroadcastWithError(error)
        }
    }

    override func processSampleBuffer(_ sampleBuffer: CMSampleBuffer, with sampleBufferType: RPSampleBufferType) {
        guard sampleBufferType == .video else { return }
        host?.offer(sampleBuffer)
    }

    override func broadcastFinished() {
        end()
    }

    fileprivate func connectionEnded(_ reason: String) {
        end()
        finishBroadcastWithError(BroadcastError.connectionEnded(reason))
    }

    private func end() {
        heartbeat?.cancel()
        heartbeat = nil
        link?.close()
        link = nil
        if let settings { BroadcastLease.release(in: settings.defaults) }
        DarwinSignal.post(BroadcastSignal.ended.rawValue)
    }

    private func startHeartbeat(_ settings: SharedSettings) {
        let timer = DispatchSource.makeTimerSource(queue: .global(qos: .utility))
        timer.schedule(deadline: .now(), repeating: BroadcastLease.heartbeatInterval)
        timer.setEventHandler { BroadcastLease.beat(at: .now, in: settings.defaults) }
        timer.resume()
        heartbeat = timer
    }
}

enum BroadcastError: Error, LocalizedError {
    case viewingNotAllowed
    case connectionEnded(String)

    var errorDescription: String? {
        switch self {
        case .viewingNotAllowed: String(localized: "Turn on Allow viewing in AgentHub, under Devices, first.")
        case .connectionEnded(let reason): reason
        }
    }
}

/// Ends the broadcast when the connection cannot continue: signed out, or refused by the server.
private final class LinkListener: HubEventListener {
    private weak var handler: SampleHandler?

    init(handler: SampleHandler) {
        self.handler = handler
    }

    func onEvent(event: HubEvent) {
        switch event {
        case .signedOut:
            handler?.connectionEnded(String(localized: "Signed out of AgentHub."))
        case .connection(.refused(let reason)):
            handler?.connectionEnded(reason)
        case .connection(.replaced):
            handler?.connectionEnded(String(localized: "The AgentHub app took the connection back."))
        default:
            break
        }
    }
}
