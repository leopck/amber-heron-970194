import AgentHubKit
import Foundation
import Observation
import UIKit

/// The owner's devices, this iPhone's own settings, the open remote screen and the live assistant. Also hands this
/// iPhone's device connection to the broadcast extension while it shares the screen, and takes it back afterwards.
@MainActor
@Observable
final class DevicesModel {
    private(set) var devices: [Device] = []
    private(set) var problem: String?
    private(set) var isBroadcasting = false
    private(set) var remote: RemoteSessionModel?
    private(set) var assistant: AssistantModel?
    let settings: SharedSettings
    private weak var client: Client?
    @ObservationIgnored private var signals: [DarwinSignal] = []
    @ObservationIgnored private var leaseCheck: Task<Void, Never>?

    private enum Key {
        static let allowControl = "device.allowControl"
        static let allowAgents = "device.allowAgents"
    }

    init(settings: SharedSettings) {
        self.settings = settings
    }

    /// Others may watch this iPhone's screen while it is shared (the server's "Allow control"; an iPhone takes no input).
    var allowViewing: Bool { settings.defaults.bool(forKey: Key.allowControl) }
    /// Agents may look at the shared screen.
    var allowAgents: Bool { settings.defaults.bool(forKey: Key.allowAgents) }

    func thisDevice(push: PushRegistration) -> DeviceInfo {
        DeviceInfo(
            id: settings.deviceID(), name: settings.deviceName ?? UIDevice.current.name, platform: .ios,
            caps: [.screen], allowControl: allowViewing, allowAgents: allowAgents, push: push)
    }

    func setAllow(viewing: Bool, agents: Bool) async {
        settings.defaults.set(viewing, forKey: Key.allowControl)
        settings.defaults.set(agents, forKey: Key.allowAgents)
        guard let client else { return }
        do { try await client.setDevice(allowControl: viewing, allowAgents: agents) } catch { problem = error.localizedDescription }
    }

    // MARK: Lifetime

    func attach(_ client: Client) {
        self.client = client
        signals = BroadcastSignal.allCases.map { signal in
            DarwinSignal(signal.rawValue) { Task { @MainActor [weak self] in self?.checkBroadcast() } }
        }
        checkBroadcast()
        Task { await reload() }
    }

    func detach() {
        remote?.close()
        remote = nil
        assistant = nil
        signals = []
        leaseCheck?.cancel()
        client = nil
        devices = []
    }

    func reload() async {
        guard let client else { return }
        do {
            devices = try await client.devices()
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }

    func update(_ list: [Device]) {
        devices = list
    }

    var otherDevices: [Device] {
        let me = settings.deviceID()
        return devices.filter { $0.id != me }
    }

    // MARK: Screen broadcast

    /// The extension holds the connection while its heartbeat is fresh. Called on its signals, when the app becomes
    /// active, and every heartbeat while a broadcast runs, so a killed extension is noticed.
    func checkBroadcast() {
        let held = BroadcastLease(defaults: settings.defaults).isHeld(at: .now)
        guard held != isBroadcasting else { return }
        isBroadcasting = held
        client?.setDeviceConnection(enabled: !held)
        leaseCheck?.cancel()
        guard held else { return }
        leaseCheck = Task { [weak self] in
            while !Task.isCancelled {
                do { try await Task.sleep(for: .seconds(BroadcastLease.heartbeatInterval)) } catch { return }
                self?.checkBroadcast()
            }
        }
    }

    // MARK: Remote screens and the assistant

    func open(_ device: Device, control: Bool) {
        guard let client else { return }
        remote?.close()
        let session = RemoteSessionModel(device: device, control: control, client: client)
        remote = session
        Task { await session.open() }
    }

    func closeRemote() {
        remote?.close()
        remote = nil
    }

    func handle(_ event: SessionEvent) {
        remote?.handle(event)
    }

    func assistant(for device: Device) -> AssistantModel? {
        guard let client else { return nil }
        if let assistant, assistant.device.id == device.id { return assistant }
        let model = AssistantModel(device: device, client: client)
        assistant = model
        return model
    }
}
