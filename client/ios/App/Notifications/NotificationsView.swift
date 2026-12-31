import AgentHubKit
import SwiftUI

struct NotificationsView: View {
    @Environment(Hub.self) private var hub
    let model: NotificationsModel

    var body: some View {
        List {
            if let problem = model.problem {
                Label(problem, systemImage: "exclamationmark.triangle").foregroundStyle(.secondary)
            }
            ForEach(model.items, id: \.id) { notification in
                Button { open(notification) } label: { NotificationRow(notification: notification) }
                    .swipeActions {
                        Button(role: .destructive) { Task { await model.dismiss(notification) } } label: {
                            Label("Dismiss", systemImage: "xmark")
                        }
                    }
            }
        }
        .overlay {
            if model.items.isEmpty && model.problem == nil {
                ContentUnavailableView("Nothing new", systemImage: "bell",
                                       description: Text("Questions from your agents appear here."))
            }
        }
        .hubListStyle()
        .refreshable { await model.reload() }
        .navigationTitle("Notifications")
    }

    private func open(_ notification: HubNotification) {
        Task { await model.markRead(notification) }
        if notification.kind == "house" {
            hub.pendingRoute = .house
        } else if let project = notification.projectId, let conversation = notification.conversationId {
            hub.pendingRoute = .conversation(project: project, conversation: conversation)
        }
    }
}

private struct NotificationRow: View {
    let notification: HubNotification

    var body: some View {
        VStack(alignment: .leading, spacing: 4) {
            HStack {
                Text(notification.title).font(.headline)
                Spacer()
                Text(Date(milliseconds: notification.createdAt), style: .relative)
                    .font(.caption).foregroundStyle(.secondary)
            }
            Text(notification.body).font(.subheadline).foregroundStyle(.secondary).lineLimit(3)
        }
        .padding(.vertical, 2)
        .contentShape(Rectangle())
    }
}

extension Date {
    init(milliseconds: Int64) {
        self.init(timeIntervalSince1970: TimeInterval(milliseconds) / 1000)
    }
}
