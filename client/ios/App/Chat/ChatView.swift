import AgentHubKit
import PhotosUI
import SwiftUI
import UniformTypeIdentifiers

/// A conversation: the chat list above, the composer below.
struct ChatView: View {
    @Environment(Hub.self) private var hub
    @State private var model: ConversationModel?
    @State private var renderer: BlockRenderer?
    @State private var images: ImageLoader?
    let conversation: HubConversation

    var body: some View {
        Group {
            if let model, let renderer, let images {
                VStack(spacing: 0) {
                    ChatList(model: model, renderer: renderer, images: images)
                        .ignoresSafeArea(.container, edges: .bottom)
                    if let problem = model.problem {
                        ProblemBanner(text: problem) { model.dismissProblem() }
                    }
                    Divider()
                    ComposerView(model: model, accounts: hub.meta?.accounts ?? [])
                }
            } else {
                ProgressView()
            }
        }
        .navigationTitle(conversation.title)
        .navigationBarTitleDisplayMode(.inline)
        .task(id: conversation.id) { await open() }
    }

    private func open() async {
        guard let client = hub.client, let server = hub.server else { return }
        let model = ConversationModel(conversationID: conversation.id, projectID: conversation.projectId, client: client)
        hub.register(model)
        renderer = BlockRenderer(linkBase: server)
        images = ImageLoader(client: client)
        self.model = model
        await model.open()
    }
}

struct ProblemBanner: View {
    let text: String
    let dismiss: () -> Void

    var body: some View {
        HStack(alignment: .top) {
            Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(.orange)
            Text(text).font(.footnote).frame(maxWidth: .infinity, alignment: .leading)
            Button("Dismiss", systemImage: "xmark", action: dismiss).labelStyle(.iconOnly)
        }
        .padding(10)
        .background(.orange.opacity(0.12))
    }
}

struct ComposerView: View {
    @Bindable var model: ConversationModel
    let accounts: [HubAccount]
    @State private var photos: [PhotosPickerItem] = []
    @State private var choosingFiles = false
    @State private var choosingPhotos = false
    @FocusState private var focused: Bool

    var body: some View {
        VStack(alignment: .leading, spacing: 8) {
            if !model.tray.items.isEmpty { AttachmentStrip(model: model) }
            HStack(alignment: .bottom, spacing: 8) {
                attachMenu
                TextField("Message", text: $model.draft, axis: .vertical)
                    .lineLimit(1...8)
                    .focused($focused)
                    .padding(.horizontal, 12)
                    .padding(.vertical, 8)
                    .background(.hubPanelRaised, in: RoundedRectangle(cornerRadius: 18, style: .continuous))
                    .accessibilityIdentifier("composer")
                if model.isRunning && model.draft.isEmpty {
                    Button("Stop", systemImage: "stop.circle.fill") { Task { await model.stop() } }
                        .labelStyle(.iconOnly).font(.title2)
                        .keyboardShortcut(".", modifiers: .command)
                } else {
                    Button("Send", systemImage: "arrow.up.circle.fill", action: send)
                        .labelStyle(.iconOnly).font(.title2)
                        .disabled(!model.canSend)
                        .keyboardShortcut(.return, modifiers: .command)
                        .accessibilityIdentifier("send")
                }
            }
            if focused || !accounts.isEmpty {
                HStack {
                    if !accounts.isEmpty { agentMenu }
                    Spacer()
                    if focused { hideKeyboardButton }
                }
            }
        }
        .padding(.horizontal, 12)
        .padding(.vertical, 8)
        .background(.hubPanel)
        .photosPicker(isPresented: $choosingPhotos, selection: $photos, maxSelectionCount: AttachmentTray.limit)
        .fileImporter(isPresented: $choosingFiles, allowedContentTypes: [.item], allowsMultipleSelection: true) { result in
            if case .success(let urls) = result { for url in urls { attachScoped(url) } }
        }
        .onChange(of: photos) { _, items in
            photos = []
            for item in items { attachPhoto(item) }
        }
    }

    private var hideKeyboardButton: some View {
        Button("Hide keyboard", systemImage: "keyboard.chevron.compact.down") { focused = false }
            .labelStyle(.iconOnly).font(.title3)
            .frame(minWidth: 44, minHeight: 32)
            .contentShape(.rect)
            .accessibilityIdentifier("hide-keyboard")
    }

    private var attachMenu: some View {
        Menu {
            Button("Photos", systemImage: "photo.on.rectangle") { choosingPhotos = true }
            Button("Files", systemImage: "folder") { choosingFiles = true }
        } label: {
            Image(systemName: "paperclip").font(.title3).frame(width: 32, height: 36)
        }
        .accessibilityLabel("Attach")
    }

    /// Agent, model and effort for the next message, as on the website; nothing chosen: the server decides.
    private var agentMenu: some View {
        Menu {
            Button("Automatic") { model.choice = nil }
            ForEach(accounts, id: \.id) { account in
                if account.models.isEmpty {
                    Button(account.label) { model.choice = HubAccountChoice(account: account.id, model: nil, effort: nil) }
                } else {
                    Menu(account.label) {
                        ForEach(account.models, id: \.id) { choice in modelItem(choice, of: account) }
                    }
                }
            }
        } label: {
            Label(choiceTitle, systemImage: "sparkles").font(.footnote)
        }
    }

    @ViewBuilder
    private func modelItem(_ choice: HubModel, of account: HubAccount) -> some View {
        if choice.efforts.isEmpty {
            Button(choice.name) { model.choice = HubAccountChoice(account: account.id, model: choice.id, effort: nil) }
        } else {
            Menu(choice.name) {
                ForEach(choice.efforts, id: \.id) { effort in
                    Button(effort.name) {
                        model.choice = HubAccountChoice(account: account.id, model: choice.id, effort: effort.id)
                    }
                }
            }
        }
    }

    private var choiceTitle: String {
        guard let choice = model.choice, let account = accounts.first(where: { $0.id == choice.account }) else {
            return String(localized: "Automatic")
        }
        let modelName = choice.model.flatMap { id in account.models.first { $0.id == id }?.name }
        return [account.label, modelName, choice.effort].compactMap { $0 }.joined(separator: " · ")
    }

    /// The keyboard makes room for the answer.
    private func send() {
        focused = false
        Task { await model.send() }
    }

    private func attachScoped(_ url: URL) {
        Task {
            let scoped = url.startAccessingSecurityScopedResource()
            defer { if scoped { url.stopAccessingSecurityScopedResource() } }
            await model.attach(file: url)
        }
    }

    /// Photos arrive as data; they go through a file in the temporary folder because the core uploads files.
    private func attachPhoto(_ item: PhotosPickerItem) {
        Task {
            do {
                guard let data = try await item.loadTransferable(type: Data.self) else { return }
                let type = item.supportedContentTypes.first ?? .jpeg
                let file = FileManager.default.temporaryDirectory
                    .appending(path: "photo-\(UUID().uuidString)").appendingPathExtension(type.preferredFilenameExtension ?? "jpg")
                try data.write(to: file)
                defer { try? FileManager.default.removeItem(at: file) }
                await model.attach(file: file)
            } catch {
                model.report(error)
            }
        }
    }
}

private struct AttachmentStrip: View {
    let model: ConversationModel

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack {
                ForEach(model.tray.items) { item in
                    HStack(spacing: 6) {
                        icon(item.state)
                        Text(item.name).lineLimit(1).font(.footnote)
                        Button("Remove", systemImage: "xmark.circle.fill") { model.removeAttachment(item.id) }
                            .labelStyle(.iconOnly).foregroundStyle(.secondary)
                    }
                    .padding(.horizontal, 10).padding(.vertical, 6)
                    .background(.quaternary.opacity(0.6), in: Capsule())
                }
            }
        }
    }

    @ViewBuilder
    private func icon(_ state: AttachmentTray.State) -> some View {
        switch state {
        case .uploading: ProgressView().controlSize(.small)
        case .uploaded: Image(systemName: "checkmark.circle.fill").foregroundStyle(.green)
        case .failed(let message): Image(systemName: "exclamationmark.circle.fill").foregroundStyle(.red).help(message)
        }
    }
}
