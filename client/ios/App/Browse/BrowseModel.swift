import AgentHubKit
import Foundation
import Observation

/// Projects, the conversations of the chosen project, and which one is open. A tapped notification sets both.
@MainActor
@Observable
final class BrowseModel {
    private(set) var projects: [Project] = []
    private(set) var conversations: [Conversation] = []
    private(set) var searchHits: [SearchHit] = []
    private(set) var problem: String?
    var projectID: String?
    var conversationID: String?
    var query = ""

    private let client: Client

    init(client: Client) {
        self.client = client
    }

    var project: Project? { projects.first { $0.id == projectID } }
    var conversation: Conversation? { conversations.first { $0.id == conversationID } }

    func loadProjects() async {
        await attempt { projects = try await client.projects() }
    }

    func loadConversations() async {
        guard let projectID else { conversations = []; return }
        await attempt { conversations = try await client.conversations(project: projectID) }
    }

    func newConversation() async {
        guard let projectID else { return }
        await attempt {
            let created = try await client.createConversation(project: projectID, title: String(localized: "New conversation"))
            conversations.insert(created, at: 0)
            conversationID = created.id
        }
    }

    func search() async {
        let term = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !term.isEmpty else { searchHits = []; return }
        await attempt { searchHits = try await client.search(query: term) }
    }

    func open(_ route: AppRoute) async {
        guard case .conversation(let project, let conversation) = route else { return }
        projectID = project
        await loadConversations()
        conversationID = conversation
    }

    func open(_ hit: SearchHit) async {
        await open(.conversation(project: hit.projectId, conversation: hit.conversationId))
    }

    private func attempt(_ work: () async throws -> Void) async {
        do {
            try await work()
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }
}
