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
    private weak var client: Client?

    func attach(_ client: Client) {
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
            let list = try await client.notifications(filter: .unread)
            items = list.items
            unread = list.unread
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }

    func received(_ notification: HubNotification) {
        items.removeAll { $0.id == notification.id }
        items.insert(notification, at: 0)
        if !notification.read { unread += 1 }
    }

    func markRead(_ notification: HubNotification) async {
        await change(notification) { client in try await client.markNotificationRead(id: notification.id) }
    }

    func dismiss(_ notification: HubNotification) async {
        await change(notification) { client in try await client.dismissNotification(id: notification.id) }
    }

    /// For a background refresh: shows unread notifications the person has not seen yet. Returns whether the server
    /// answered.
    func announceUnread() async -> Bool {
        await reload()
        guard problem == nil else { return false }
        for notification in items where !notification.read { LocalNotifier.announce(notification) }
        return true
    }

    private func change(_ notification: HubNotification, _ request: (Client) async throws -> Void) async {
        guard let client else { return }
        do {
            try await request(client)
            items.removeAll { $0.id == notification.id }
            if !notification.read, unread > 0 { unread -= 1 }
            problem = nil
        } catch {
            problem = error.localizedDescription
        }
    }
}
