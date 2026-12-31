import SwiftUI

/// Projects, conversations and the open chat. On iPad and in wide windows the three stand side by side; on iPhone
/// and in narrow windows they collapse into one stack.
struct ChatsView: View {
    @Bindable var browse: BrowseModel
    /// All columns while nothing is open, so an iPad in portrait starts at the projects rather than an empty page.
    @State private var columns = NavigationSplitViewVisibility.all

    var body: some View {
        NavigationSplitView(columnVisibility: $columns) {
            ProjectsList(browse: browse)
        } content: {
            ConversationsList(browse: browse)
        } detail: {
            NavigationStack {
                if let conversation = browse.conversation {
                    ChatView(conversation: conversation).id(conversation.id)
                } else {
                    ContentUnavailableView("No conversation open", systemImage: "bubble.left.and.bubble.right",
                                           description: Text("Choose one, or start a new one with ⌘N."))
                }
            }
        }
        .task { await browse.loadProjects() }
        .onChange(of: browse.conversationID) { _, open in
            columns = open == nil ? .all : .automatic
        }
    }
}

private struct ProjectsList: View {
    @Bindable var browse: BrowseModel

    var body: some View {
        List(selection: $browse.projectID) {
            if browse.query.isEmpty {
                ForEach(browse.projects, id: \.id) { project in
                    Label {
                        Text(project.name)
                    } icon: {
                        Circle().fill(Color(hex: project.color)).frame(width: 10, height: 10)
                    }
                    .tag(project.id)
                    // One element for the whole row; otherwise the identifier also lands on the colour dot.
                    .accessibilityElement(children: .combine)
                    .accessibilityAddTraits(.isButton)
                    .accessibilityIdentifier(project.name)
                }
            } else {
                ForEach(browse.searchHits, id: \.conversationId) { hit in
                    Button { Task { await browse.open(hit) } } label: {
                        VStack(alignment: .leading) {
                            Text(hit.title)
                            Text(hit.projectName).font(.caption).foregroundStyle(.secondary)
                        }
                    }
                }
            }
        }
        .accessibilityIdentifier("projects")
        .hubListStyle()
        .overlay { if let problem = browse.problem, browse.projects.isEmpty { ProblemView(text: problem) } }
        .searchable(text: $browse.query, prompt: "Search conversations")
        .task(id: browse.query) {
            // Searches after a pause in typing: the next keystroke cancels this one.
            do { try await Task.sleep(for: .milliseconds(250)) } catch { return }
            await browse.search()
        }
        .refreshable { await browse.loadProjects() }
        .navigationTitle("Projects")
        .onChange(of: browse.projectID) {
            browse.conversationID = nil
            Task { await browse.loadConversations() }
        }
    }
}

private struct ConversationsList: View {
    @Environment(Hub.self) private var hub
    @Bindable var browse: BrowseModel

    var body: some View {
        List(selection: $browse.conversationID) {
            ForEach(browse.conversations, id: \.id) { conversation in
                VStack(alignment: .leading, spacing: 2) {
                    Text(conversation.title).lineLimit(1)
                    if let last = conversation.lastPrompt {
                        Text(last).font(.caption).foregroundStyle(.secondary).lineLimit(1)
                    }
                }
                .tag(conversation.id)
                .accessibilityElement(children: .combine)
                .accessibilityAddTraits(.isButton)
                .accessibilityIdentifier(conversation.title)
            }
        }
        .overlay {
            if browse.projectID == nil {
                ContentUnavailableView("Choose a project", systemImage: "folder")
            }
        }
        .hubListStyle()
        .refreshable { await browse.loadConversations() }
        .navigationTitle(browse.project?.name ?? "")
        .toolbar {
            Button("New conversation", systemImage: "square.and.pencil") { Task { await browse.newConversation() } }
                .keyboardShortcut("n", modifiers: .command)
                .disabled(browse.projectID == nil || hub.devices.remote != nil)
        }
    }
}

struct ProblemView: View {
    let text: String

    var body: some View {
        ContentUnavailableView("Not reachable", systemImage: "wifi.exclamationmark", description: Text(text))
    }
}

extension Color {
    /// `#rrggbb` as the server stores project colours; anything else is the accent colour.
    init(hex: String) {
        let digits = hex.hasPrefix("#") ? String(hex.dropFirst()) : hex
        guard digits.count == 6, let value = UInt32(digits, radix: 16) else {
            self = .accentColor
            return
        }
        self = Color(red: Double((value >> 16) & 0xFF) / 255, green: Double((value >> 8) & 0xFF) / 255, blue: Double(value & 0xFF) / 255)
    }
}
