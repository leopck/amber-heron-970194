import AgentHubKit
import Foundation
import Observation
import UIKit

/// The owner's devices, this iPhone's own settings, the open remote screen and the live assistant. Also hands this
/// iPhone's device connection to the broadcast extension while it shares the screen, and takes it back afterwards.
@MainActor
@Observable
final class DevicesModel {
    private(set) var devices: [HubDevice] = []
    private(set) var problem: String?
    private(set) var isBroadcasting = false
    private(set) var remote: RemoteSessionModel?
    private(set) var assistant: AssistantModel?
    let settings: SharedSettings
    private weak var client: HubClient?
    @ObservationIgnored private var signals: [DarwinSignal] = []
    @ObservationIgnored private var leaseCheck: Task<Void, Never>?

    init(settings: SharedSettings) {
        self.settings = settings
    }

    var allowViewing: Bool { settings.allowViewing }
    var allowAgents: Bool { settings.allowAgents }

    func thisDevice(push: HubPush) -> HubDeviceInfo {
        if settings.deviceName == nil { settings.deviceName = UIDevice.current.name }
        return settings.deviceInfo(push: push)
    }

    func setAllow(viewing: Bool, agents: Bool) {
        settings.allowViewing = viewing
        settings.allowAgents = agents
        client?.setDevice(allowControl: viewing, allowAgents: agents)
    }

    /// Ends every agent call under way and refuses runs approved or waiting here, without turning "Allow agents" off.
    /// While a broadcast holds the connection, its extension does it.
    func stopAgents() {
        if isBroadcasting {
            DarwinSignal.post(BroadcastSignal.stopAgents.rawValue)
        } else {
            client?.stopAgents()
        }
    }

    // MARK: Lifetime

    func attach(_ client: HubClient) {
        self.client = client
        signals = [BroadcastSignal.started, .ended].map { signal in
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
            problem = error.userMessage
        }
    }

    func update(_ list: [HubDevice]) {
        devices = list
    }

    var otherDevices: [HubDevice] {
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

    func open(_ device: HubDevice, control: Bool) {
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

    func assistant(for device: HubDevice) -> AssistantModel? {
        guard let client else { return nil }
        if let assistant, assistant.device.id == device.id { return assistant }
        let model = AssistantModel(device: device, client: client)
        assistant = model
        return model
    }
}
