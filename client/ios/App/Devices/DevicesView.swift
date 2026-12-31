import ReplayKit
import SwiftUI

struct DevicesView: View {
    @Environment(Hub.self) private var hub
    let model: DevicesModel
    @State private var viewing = false
    @State private var agents = false
    @State private var assisting: HubDevice?

    var body: some View {
        List {
            Section {
                Toggle("Allow viewing", isOn: $viewing)
                if !viewing { TrustNote() }
                Toggle("Allow agents to look", isOn: $agents)
                if !agents { TrustNote() }
                ScreenShareRow(isBroadcasting: model.isBroadcasting, allowed: viewing && hub.deviceControlAllowed)
                Button("Stop agents now", systemImage: "hand.raised", role: .destructive) { model.stopAgents() }
                    .disabled(!agents)
            } header: {
                Text("This \(UIDevice.current.model)")
            } footer: {
                Text("iOS lets no app tap or type in other apps. Your other devices and your agents can only watch this \(UIDevice.current.model), and only while you share its screen.")
            }
            Section("Your devices") {
                if model.otherDevices.isEmpty {
                    Text("Sign in to AgentHub on your Mac or PC to see it here.").foregroundStyle(.secondary)
                }
                ForEach(model.otherDevices, id: \.id) { device in
                    DeviceRow(device: device, open: { open(device) }, assist: { assisting = device })
                        .disabled(!hub.deviceControlAllowed)
                }
            }
            if case .unavailable = hub.connection {
                Section {
                    Label("Your AgentHub does not offer devices or live notifications yet. Chats work as usual.",
                          systemImage: "info.circle")
                        .foregroundStyle(.secondary)
                }
            } else if !hub.deviceControlAllowed {
                Section {
                    Label("Your AgentHub has device control turned off (DEVICE_CONTROL). Viewing, agents and the assistant are unavailable.",
                          systemImage: "lock")
                        .foregroundStyle(.secondary)
                }
            }
            if let problem = model.problem {
                Section { Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.secondary) }
            }
        }
        .hubListStyle()
        .navigationTitle("Devices")
        .refreshable { await model.reload() }
        .onAppear {
            viewing = model.allowViewing
            agents = model.allowAgents
        }
        .onChange(of: viewing) { model.setAllow(viewing: viewing, agents: agents) }
        .onChange(of: agents) { model.setAllow(viewing: viewing, agents: agents) }
        .fullScreenCover(item: Binding(get: { model.remote.map(RemoteItem.init) }, set: { if $0 == nil { model.closeRemote() } })) { item in
            RemoteSessionView(session: item.session, assistant: model.assistant(for: item.session.device), accounts: hub.meta?.accounts ?? [])
        }
        .sheet(item: $assisting) { device in
            if let assistant = model.assistant(for: device) {
                NavigationStack { AssistantPanel(model: assistant, accounts: hub.meta?.accounts ?? []) }
                    .presentationDetents([.medium, .large])
            }
        }
    }

    private func open(_ device: HubDevice) {
        model.open(device, control: device.input && device.allowControl)
    }
}

/// Said before a switch is turned on: what turning it on trusts.
private struct TrustNote: View {
    var body: some View {
        Text("Whoever controls your AgentHub server, or your login, can see this iPhone's screen while you share it.")
            .font(.footnote)
            .foregroundStyle(.orange)
    }
}

private struct RemoteItem: Identifiable {
    let session: RemoteSessionModel
    var id: ObjectIdentifier { ObjectIdentifier(session) }
}

extension HubDevice: Identifiable {}

private struct DeviceRow: View {
    let device: HubDevice
    let open: () -> Void
    let assist: () -> Void

    var body: some View {
        HStack {
            Button(action: open) {
                HStack {
                    Image(systemName: icon).frame(width: 28)
                    VStack(alignment: .leading) {
                        Text(device.name)
                        Text(status).font(.caption).foregroundStyle(.secondary)
                    }
                }
            }
            .disabled(!canOpen)
            Spacer()
            if device.online && device.allowAgents {
                Button("Assistant", systemImage: "sparkles", action: assist).labelStyle(.iconOnly).buttonStyle(.borderless)
            }
        }
    }

    private var canOpen: Bool { device.online && device.screen && device.allowControl }

    private var status: String {
        guard device.online else { return String(localized: "Offline") }
        guard device.allowControl else { return String(localized: "Online · viewing not allowed on the device") }
        return device.input ? String(localized: "Online · can be controlled") : String(localized: "Online · view only")
    }

    private var icon: String {
        switch device.platform {
        case "mac": "laptopcomputer"
        case "windows": "pc"
        case "ios": "iphone"
        case "android": "candybarphone"
        default: "display"
        }
    }
}

/// Starts or stops sharing this screen. Only the system's broadcast picker may start a broadcast, so its button is
/// shown, set to this app's extension.
private struct ScreenShareRow: View {
    let isBroadcasting: Bool
    let allowed: Bool

    var body: some View {
        HStack {
            VStack(alignment: .leading) {
                Text(isBroadcasting ? "Sharing this screen" : "Share this screen")
                Text(allowed ? "Starts a screen broadcast to AgentHub." : "Turn on Allow viewing first.")
                    .font(.caption).foregroundStyle(.secondary)
            }
            Spacer()
            BroadcastPicker().frame(width: 44, height: 44).disabled(!allowed).opacity(allowed ? 1 : 0.4)
        }
    }
}

private struct BroadcastPicker: UIViewRepresentable {
    func makeUIView(context: Context) -> RPSystemBroadcastPickerView {
        let picker = RPSystemBroadcastPickerView(frame: CGRect(x: 0, y: 0, width: 44, height: 44))
        picker.preferredExtension = Bundle.main.object(forInfoDictionaryKey: "AgentHubBroadcastExtension") as? String
        picker.showsMicrophoneButton = false
        return picker
    }

    func updateUIView(_ picker: RPSystemBroadcastPickerView, context: Context) {}
}
