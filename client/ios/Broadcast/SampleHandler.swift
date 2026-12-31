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
    private var stopSignal: DarwinSignal?

    override func broadcastStarted(withSetupInfo setupInfo: [String: NSObject]?) {
        do {
            let settings = try SharedSettings()
            guard let server = settings.server else { throw SharedSettingsError.notConfigured }
            guard settings.allowViewing else { throw BroadcastError.viewingNotAllowed }
            let host = try BroadcastHost(settings: settings)
            link = try HubDeviceLink(
                server: server.absoluteString, device: settings.deviceInfo(push: .keep),
                secrets: CoreSecrets(keychain: Keychain(accessGroup: settings.keychainGroup)),
                host: host, listener: LinkListener { [weak self] reason in self?.connectionEnded(reason) })
            self.host = host
            self.settings = settings
            startHeartbeat(settings)
            stopSignal = DarwinSignal(BroadcastSignal.stopAgents.rawValue) { [weak self] in self?.link?.stopAgents() }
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
        stopSignal = nil
        link?.end()
        link = nil
        host?.sessionChanged(sessions: []) // nobody watches a broadcast that ended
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
    private let ended: @Sendable (String) -> Void

    init(ended: @escaping @Sendable (String) -> Void) {
        self.ended = ended
    }

    func onEvent(event: HubEvent) {
        switch event {
        case .signedOut:
            ended(String(localized: "Signed out of AgentHub."))
        case .connection(.refused(let reason)):
            ended(reason)
        case .connection(.replaced):
            ended(String(localized: "The AgentHub app took the connection back."))
        default:
            break
        }
    }
}
