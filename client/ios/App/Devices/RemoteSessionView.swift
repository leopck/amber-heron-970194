import AgentHubKit
import SwiftUI

/// Another device's screen, full screen, with a small bar: close, keyboard, assistant.
struct RemoteSessionView: View {
    let session: RemoteSessionModel
    let assistant: AssistantModel?
    let accounts: [HubAccount]
    @Environment(\.dismiss) private var dismiss
    @State private var showsAssistant = false
    @State private var keyboardToggles = 0

    var body: some View {
        ZStack(alignment: .top) {
            Color.black.ignoresSafeArea()
            switch session.state {
            case .opening:
                ProgressView("Opening \(session.device.name)…").tint(.white).foregroundStyle(.white)
            case .open(let screen, let control):
                RemoteScreenHost(session: session, screen: screen, control: control, keyboardToggles: keyboardToggles)
                    .ignoresSafeArea(edges: .bottom)
            case .ended(let reason):
                ContentUnavailableView(session.device.name, systemImage: "display.trianglebadge.exclamationmark", description: Text(reason))
                    .foregroundStyle(.white)
            }
            bar
        }
        .sheet(isPresented: $showsAssistant) {
            if let assistant {
                NavigationStack { AssistantPanel(model: assistant, accounts: accounts) }
                    .presentationDetents([.fraction(0.35), .medium, .large])
                    .presentationBackgroundInteraction(.enabled(upThrough: .medium))
            }
        }
    }

    private var bar: some View {
        HStack(spacing: 16) {
            // No keyboard shortcut: while controlling, every key belongs to the other device.
            Button("Close", systemImage: "xmark") { dismiss() }
            Text(session.device.name).font(.headline).lineLimit(1)
            Spacer()
            if case .open(_, true) = session.state {
                Button("Keyboard", systemImage: "keyboard") { keyboardToggles += 1 }
            }
            if assistant != nil && session.device.allowAgents {
                Button("Assistant", systemImage: "sparkles") { showsAssistant.toggle() }
            }
        }
        .labelStyle(.iconOnly)
        .padding(.horizontal, 16)
        .padding(.vertical, 8)
        .background(.ultraThinMaterial, in: Capsule())
        .padding(.top, 4)
        .padding(.horizontal, 12)
    }
}

/// The UIKit view that draws the screen and takes input, inside SwiftUI.
private struct RemoteScreenHost: UIViewRepresentable {
    let session: RemoteSessionModel
    let screen: PixelSize
    let control: Bool
    /// Each change shows or hides the on-screen keyboard.
    let keyboardToggles: Int

    final class Coordinator {
        var keyboardToggles = 0
    }

    func makeCoordinator() -> Coordinator { Coordinator() }

    func makeUIView(context: Context) -> UIView {
        do {
            let view = try RemoteScreenView(screen: screen, controls: control)
            session.attach(view)
            context.coordinator.keyboardToggles = keyboardToggles
            Task { @MainActor in view.becomeFirstResponder() }
            return view
        } catch {
            let label = UILabel()
            label.text = error.localizedDescription
            label.textColor = .white
            label.textAlignment = .center
            label.numberOfLines = 0
            return label
        }
    }

    func updateUIView(_ view: UIView, context: Context) {
        guard let screenView = view as? RemoteScreenView else { return }
        screenView.controls = control
        if context.coordinator.keyboardToggles != keyboardToggles {
            context.coordinator.keyboardToggles = keyboardToggles
            screenView.toggleSoftKeyboard()
        }
    }

    static func dismantleUIView(_ view: UIView, coordinator: Coordinator) {
        (view as? RemoteScreenView)?.stopSending()
    }
}

struct AssistantPanel: View {
    @Bindable var model: AssistantModel
    let accounts: [HubAccount]

    var body: some View {
        VStack(spacing: 0) {
            ScrollViewReader { reader in
                ScrollView {
                    LazyVStack(alignment: .leading, spacing: 8) {
                        ForEach(model.entries) { entry in
                            EntryView(entry: entry).id(entry.id)
                        }
                    }
                    .padding()
                }
                .onChange(of: model.entries.last?.text) {
                    if let last = model.entries.last { reader.scrollTo(last.id, anchor: .bottom) }
                }
            }
            Divider()
            HStack {
                TextField("Tell the assistant what to do", text: $model.draft, axis: .vertical)
                    .lineLimit(1...4)
                    .onSubmit { Task { await model.say() } }
                if model.isWorking {
                    Button("Stop", systemImage: "stop.circle.fill") { model.stop() }.labelStyle(.iconOnly)
                }
                Button("Send", systemImage: "arrow.up.circle.fill") { Task { await model.say() } }
                    .labelStyle(.iconOnly)
                    .keyboardShortcut(.return, modifiers: .command)
                    .disabled(model.draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
            .font(.title3)
            .padding()
        }
        .navigationTitle("Assistant · \(model.device.name)")
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            if model.assistID == nil && accounts.count > 1 {
                Picker("Agent", selection: $model.accountID) {
                    Text("Default").tag(String?.none)
                    ForEach(accounts, id: \.id) { account in Text(account.label).tag(Optional(account.id)) }
                }
            }
        }
    }
}

private struct EntryView: View {
    let entry: AssistantModel.Entry

    var body: some View {
        switch entry.kind {
        case .person:
            Text(entry.text).padding(8).background(.tint.opacity(0.15), in: RoundedRectangle(cornerRadius: 10))
                .frame(maxWidth: .infinity, alignment: .trailing)
        case .agent:
            Text(entry.text)
        case .action:
            Label(entry.text, systemImage: "hand.tap").font(.caption).foregroundStyle(.secondary)
        case .problem:
            Label(entry.text, systemImage: "exclamationmark.triangle").font(.caption).foregroundStyle(.orange)
        }
    }
}
