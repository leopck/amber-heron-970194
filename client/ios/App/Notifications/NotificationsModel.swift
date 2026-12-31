import Foundation
import Observation

/// The notification centre: questions agents ask and other news, unread first. Answering a question in its
/// conversation clears it on the server, which then sends the new list.
@MainActor
@Observable
final class NotificationsModel {
    private(set) var items: [HubNotification] = []
    private(set) var unread: UInt32 = 0
    private(set) var problem: String?
    private weak var client: HubClient?

    func attach(_ client: HubClient) {
        self.client = client
        Task { await reload() }
    }

    func detach() {
        client = nil
        items = []
        unread = 0
    }

    func reload() async {
        guard let client else { return }
        do {
            let list = try await client.notifications(all: false)
            items = list.items
            unread = list.unread
            problem = nil
        } catch {
            problem = error.userMessage
        }
    }

    /// A new notification, or a new status of a known one (read elsewhere, answered, dismissed). The centre lists
    /// unread ones only.
    func received(_ notification: HubNotification) {
        let wasUnread = items.first { $0.id == notification.id }.map { $0.status == .unread } ?? false
        items.removeAll { $0.id == notification.id }
        let isUnread = notification.status == .unread
        if isUnread { items.insert(notification, at: 0) }
        if isUnread && !wasUnread { unread += 1 }
        if !isUnread && wasUnread && unread > 0 { unread -= 1 }
    }

    func markRead(_ notification: HubNotification) async {
        await change(notification) { client in try await client.readNotification(id: notification.id) }
    }

    func dismiss(_ notification: HubNotification) async {
        await change(notification) { client in try await client.dismissNotification(id: notification.id) }
    }

    /// For a background refresh: shows unread notifications the person has not seen yet. Returns whether the server
    /// answered.
    func announceUnread() async -> Bool {
        await reload()
        guard problem == nil else { return false }
        for notification in items where notification.status == .unread { LocalNotifier.announce(notification) }
        return true
    }

    private func change(_ notification: HubNotification, _ request: (HubClient) async throws -> Void) async {
        guard let client else { return }
        do {
            try await request(client)
            items.removeAll { $0.id == notification.id }
            if notification.status == .unread, unread > 0 { unread -= 1 }
            problem = nil
        } catch {
            problem = error.userMessage
        }
    }
}
