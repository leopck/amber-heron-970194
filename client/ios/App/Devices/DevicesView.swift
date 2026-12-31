import ReplayKit
import SwiftUI

struct DevicesView: View {
    @Environment(Hub.self) private var hub
    let model: DevicesModel
    @State private var viewing = false
    @State private var agents = false
    @State private var assisting: Device?

    var body: some View {
        List {
            Section {
                Toggle("Allow viewing", isOn: $viewing)
                Toggle("Allow agents to look", isOn: $agents)
                ScreenShareRow(isBroadcasting: model.isBroadcasting, allowed: viewing)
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
                }
            }
            if let problem = model.problem {
                Section { Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.secondary) }
            }
        }
        .navigationTitle("Devices")
        .refreshable { await model.reload() }
        .onAppear {
            viewing = model.allowViewing
            agents = model.allowAgents
        }
        .onChange(of: viewing) { Task { await model.setAllow(viewing: viewing, agents: agents) } }
        .onChange(of: agents) { Task { await model.setAllow(viewing: viewing, agents: agents) } }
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

    private func open(_ device: Device) {
        model.open(device, control: device.caps.contains(.input) && device.allowControl)
    }
}

private struct RemoteItem: Identifiable {
    let session: RemoteSessionModel
    var id: ObjectIdentifier { ObjectIdentifier(session) }
}

extension Device: Identifiable {}

private struct DeviceRow: View {
    let device: Device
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

    private var canOpen: Bool { device.online && device.caps.contains(.screen) && device.allowControl }

    private var status: String {
        guard device.online else { return String(localized: "Offline") }
        guard device.allowControl else { return String(localized: "Online · viewing not allowed on the device") }
        return device.caps.contains(.input) ? String(localized: "Online · can be controlled") : String(localized: "Online · view only")
    }

    private var icon: String {
        switch device.platform {
        case .mac: "laptopcomputer"
        case .windows: "pc"
        case .ios: "iphone"
        case .android: "candybarphone"
        case .other: "display"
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
