import AgentHubKit
import CoreMedia
import ReplayKit
import UserNotifications

/// This iPhone as a device while its screen is broadcast: viewers and agents see the screen, nothing can be tapped
/// (iOS lets no app do that). Frames arrive from ReplayKit on its queue; the core calls in from its own threads.
final class BroadcastHost: HubDeviceHost, @unchecked Sendable {
    private static let framesPerSecond = 20.0
    private static let noPictureYet = String(localized: "The screen broadcast has not sent a picture yet.")
    private let lock = NSLock()
    private let converter: FrameConverter
    private let settings: SharedSettings
    private var throttle = FrameThrottle(framesPerSecond: framesPerSecond)
    private var sink: HubFrameSink?
    /// The newest upright, scaled frame: viewers get it at once, and an agent's look is answered from it.
    private var latest: CVPixelBuffer?
    /// Sessions announced to the person, oldest first.
    private var watchers: [UInt32] = []

    init(settings: SharedSettings) throws(FrameConverterError) {
        converter = try FrameConverter()
        self.settings = settings
    }

    /// Called by ReplayKit for every video frame.
    func offer(_ sample: CMSampleBuffer) {
        guard let source = CMSampleBufferGetImageBuffer(sample) else { return }
        let time = CMSampleBufferGetPresentationTimeStamp(sample).seconds
        guard lock.withLock({ throttle.shouldTake(at: time) }) else { return }
        let orientation = (CMGetAttachment(sample, key: RPVideoSampleOrientationKey as CFString, attachmentModeOut: nil) as? NSNumber)
            .flatMap { CGImagePropertyOrientation(rawValue: $0.uint32Value) } ?? .up
        let frame: CVPixelBuffer
        do {
            frame = try converter.convert(source, orientation: orientation)
        } catch {
            Log.broadcast.error("Frame left out: \(error.localizedDescription, privacy: .public)")
            return
        }
        let sink = lock.withLock {
            latest = frame
            return self.sink
        }
        if let sink { Self.withPixels(of: frame) { sink.push(width: $0, height: $1, stride: $2, bgra: $3) } }
    }

    /// Hands the frame's pixels over without copying them here; the core copies what it keeps.
    @discardableResult
    private static func withPixels<T>(of frame: CVPixelBuffer, _ use: (UInt32, UInt32, UInt32, Data) throws -> T) rethrows -> T? {
        CVPixelBufferLockBaseAddress(frame, .readOnly)
        defer { CVPixelBufferUnlockBaseAddress(frame, .readOnly) }
        guard let base = CVPixelBufferGetBaseAddress(frame) else { return nil }
        let stride = CVPixelBufferGetBytesPerRow(frame)
        let height = CVPixelBufferGetHeight(frame)
        let bytes = Data(bytesNoCopy: base, count: stride * height, deallocator: .none)
        return try use(UInt32(CVPixelBufferGetWidth(frame)), UInt32(height), UInt32(stride), bytes)
    }

    // MARK: HubDeviceHost

    func screen() throws -> HubScreenSize {
        guard let frame = lock.withLock({ latest }) else { throw CoreError.Failed(reason: Self.noPictureYet) }
        return HubScreenSize(width: UInt32(CVPixelBufferGetWidth(frame)), height: UInt32(CVPixelBufferGetHeight(frame)))
    }

    func startCapture(sink: HubFrameSink) throws {
        let frame = lock.withLock {
            self.sink = sink
            return latest
        }
        // ReplayKit sends nothing while the screen stands still, so the viewer gets the last frame at once.
        if let frame { Self.withPixels(of: frame) { sink.push(width: $0, height: $1, stride: $2, bgra: $3) } }
    }

    func stopCapture() {
        lock.withLock { sink = nil }
    }

    func input(events: [HubInputEvent]) throws {
        throw CoreError.Failed(reason: AppleLimits.noInput)
    }

    func call(call: HubCall, cancel: HubCancelToken) throws -> HubCallAnswer {
        switch call {
        case .look(let edge):
            return try look(edge: edge)
        case .act:
            throw CoreError.Failed(reason: AppleLimits.noInput)
        case .show:
            throw CoreError.Failed(reason: AppleLimits.noOverlay)
        case .approve(let agent, let task):
            return .approval(allowed: ApprovalPrompt(settings: settings).ask(agent: agent, task: task, cancel: cancel))
        }
    }

    /// iOS's recording mark only says that the screen is shared, not who looks: each new viewer or agent is announced
    /// with a notification, which stays until that one is gone.
    func sessionChanged(sessions: [HubSessionInfo]) {
        let (started, ended) = lock.withLock { () -> ([HubSessionInfo], [UInt32]) in
            let known = Set(watchers)
            let current = Set(sessions.map(\.id))
            watchers = sessions.map(\.id)
            return (sessions.filter { !known.contains($0.id) }, known.subtracting(current).sorted())
        }
        WatcherNotice.withdraw(ended)
        for session in started { WatcherNotice.announce(session) }
    }

    private func look(edge: UInt32) throws -> HubCallAnswer {
        guard let frame = lock.withLock({ latest }),
              let picture = try Self.withPixels(of: frame, { try encodeScreenPicture(width: $0, height: $1, stride: $2, bgra: $3, edge: edge) })
        else { throw CoreError.Failed(reason: Self.noPictureYet) }
        let screen = HubScreenSize(width: UInt32(CVPixelBufferGetWidth(frame)), height: UInt32(CVPixelBufferGetHeight(frame)))
        return .screen(app: nil, title: nil, screen: screen, elements: [], note: AppleLimits.noInput, picture: picture)
    }
}

/// Asks the person whether an agent may look at this iPhone, with a notification (the extension can show nothing
/// else), and waits for the app to pass on the answer. No answer in time refuses.
struct ApprovalPrompt {
    let settings: SharedSettings

    func ask(agent: String, task: String, cancel: HubCancelToken) -> Bool {
        let request = UUID().uuidString
        let key = AgentApproval.decisionKey(for: request)
        let woken = DispatchSemaphore(value: 0)
        let signal = DarwinSignal(AgentApproval.decidedSignal) { woken.signal() }
        defer {
            withExtendedLifetime(signal) {}
            settings.defaults.removeObject(forKey: key)
            UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: [request])
        }
        post(request: request, agent: agent, task: task)
        let deadline = Date.now.addingTimeInterval(AgentApproval.timeout)
        while !cancel.isCancelled() && Date.now < deadline {
            if let stored = settings.defaults.string(forKey: key) { return AgentApproval.Decision(rawValue: stored) == .allow }
            _ = woken.wait(timeout: .now() + 0.5)
        }
        return false
    }

    private func post(request: String, agent: String, task: String) {
        let content = UNMutableNotificationContent()
        let name = AgentApproval.plainText(agent, maxLength: AgentApproval.maxAgentLength)
        content.title = String(localized: "\(name) wants to look at this iPhone")
        content.body = AgentApproval.plainText(task, maxLength: AgentApproval.maxTaskLength)
        content.categoryIdentifier = AgentApproval.category
        content.sound = .default
        content.userInfo = [AgentApproval.requestKey: request]
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: request, content: content, trigger: nil))
    }
}

/// A notification per viewer or agent looking at this iPhone; the extension has no other way to show it.
enum WatcherNotice {
    static func announce(_ session: HubSessionInfo) {
        let content = UNMutableNotificationContent()
        let from = AgentApproval.plainText(session.from, maxLength: AgentApproval.maxAgentLength)
        switch session.kind {
        case .agent: content.title = String(localized: "An agent is looking at this iPhone")
        case .view, .control: content.title = String(localized: "\(from) is watching this iPhone")
        }
        content.body = String(localized: "Stop sharing in Control Center to end it.")
        content.threadIdentifier = "watchers"
        UNUserNotificationCenter.current().add(
            UNNotificationRequest(identifier: identifier(session.id), content: content, trigger: nil))
    }

    static func withdraw(_ sessions: [UInt32]) {
        guard !sessions.isEmpty else { return }
        UNUserNotificationCenter.current().removeDeliveredNotifications(withIdentifiers: sessions.map(identifier))
    }

    private static func identifier(_ session: UInt32) -> String { "watcher-\(session)" }
}
