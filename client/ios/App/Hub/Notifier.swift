import AgentHubKit
import BackgroundTasks
import UIKit
import UserNotifications

/// Notifications reach the person in one of two ways, depending on how the app was signed:
/// - with push (a paid Apple developer membership, AGENTHUB_PUSH = YES): the server sends them through APNs to the
///   token this app put into its device `hello`, also when the app is not running;
/// - without push (a free Apple ID): the app shows them itself, from its live connection while it runs and from a
///   background refresh that iOS runs now and then.
@MainActor
final class PushRegistrar: NSObject, UNUserNotificationCenterDelegate {
    static let shared = PushRegistrar()

    let pushEnabled = Bundle.main.object(forInfoDictionaryKey: "AgentHubPush") as? String == "YES"
    private let sandbox = Bundle.main.object(forInfoDictionaryKey: "AgentHubPushSandbox") as? String == "YES"
    private weak var client: Client?
    private var token: String?
    private var settings: SharedSettings?
    /// Opens what a tapped notification points at.
    private var onOpen: ((PushPayload) -> Void)?

    /// Runs at launch, also when iOS starts the app in the background to deliver a tapped notification action.
    func start(settings: SharedSettings, onOpen: @escaping (PushPayload) -> Void) {
        self.settings = settings
        self.onOpen = onOpen
        let center = UNUserNotificationCenter.current()
        center.delegate = self
        center.setNotificationCategories([ApprovalRelay.category])
    }

    func attach(_ client: Client) {
        self.client = client
        Task {
            do {
                let granted = try await UNUserNotificationCenter.current().requestAuthorization(options: [.alert, .badge, .sound])
                if granted && pushEnabled { UIApplication.shared.registerForRemoteNotifications() }
            } catch {
                Log.app.error("Notifications not allowed: \(error.localizedDescription, privacy: .public)")
            }
        }
        if let token { sendToken(token) }
    }

    func registered(deviceToken: Data) {
        let hex = PushToken.hex(deviceToken)
        token = hex
        sendToken(hex)
    }

    private func sendToken(_ token: String) {
        guard let client else { return }
        Task {
            do {
                try await client.setPush(push: .set(.apns(token: token, sandbox: sandbox)))
            } catch {
                Log.app.error("Push token not sent: \(error.localizedDescription, privacy: .public)")
            }
        }
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, willPresent notification: UNNotification) async -> UNNotificationPresentationOptions {
        [.banner, .list, .sound]
    }

    nonisolated func userNotificationCenter(_ center: UNUserNotificationCenter, didReceive response: UNNotificationResponse) async {
        let content = response.notification.request.content
        if content.categoryIdentifier == AgentApproval.category {
            let request = content.userInfo[AgentApproval.requestKey] as? String
            let action = response.actionIdentifier
            await MainActor.run {
                if let request, let settings { ApprovalRelay.decide(request, allowed: action == AgentApproval.allowAction, in: settings) }
            }
            return
        }
        let payload = PushPayload(userInfo: content.userInfo)
        await MainActor.run {
            if let id = payload.notificationID, let client {
                Task {
                    do { try await client.markNotificationRead(id: id) } catch {
                        Log.app.error("Notification not marked read: \(error.localizedDescription, privacy: .public)")
                    }
                }
            }
            onOpen?(payload)
        }
    }
}

/// Hands the person's Allow or Refuse for an agent back to the broadcast extension, which waits for it.
enum ApprovalRelay {
    static let category = UNNotificationCategory(
        identifier: AgentApproval.category,
        actions: [
            UNNotificationAction(identifier: AgentApproval.allowAction, title: String(localized: "Allow"), options: [.authenticationRequired]),
            UNNotificationAction(identifier: AgentApproval.refuseAction, title: String(localized: "Refuse"), options: [.destructive]),
        ],
        intentIdentifiers: [], options: [.customDismissAction])

    /// Anything but Allow, including dismissing the notification, refuses.
    static func decide(_ request: String, allowed: Bool, in settings: SharedSettings) {
        let decision: AgentApproval.Decision = allowed ? .allow : .refuse
        settings.defaults.set(decision.rawValue, forKey: AgentApproval.decisionKey(for: request))
        DarwinSignal.post(AgentApproval.decidedSignal)
    }
}

/// Shows AgentHub notifications as iPhone notifications when push does not deliver them.
@MainActor
enum LocalNotifier {
    private static let announcedKey = "notifications.announced"
    private static let rememberedCount = 200

    static func announce(_ notification: HubNotification) {
        guard !PushRegistrar.shared.pushEnabled, UIApplication.shared.applicationState != .active,
              !wasAnnounced(notification.id) else { return }
        let content = UNMutableNotificationContent()
        content.title = notification.title
        content.body = notification.body
        content.sound = .default
        content.threadIdentifier = notification.conversationId ?? notification.kind
        content.userInfo = ["url": path(of: notification), "notificationId": notification.id]
        UNUserNotificationCenter.current().add(UNNotificationRequest(identifier: notification.id, content: content, trigger: nil))
        remember(notification.id)
    }

    /// The website's path for a notification, as `GET /api/notifications` gives it in `url`.
    private static func path(of notification: HubNotification) -> String {
        if notification.kind == "house" { return "/house/" }
        guard let project = notification.projectId, let conversation = notification.conversationId else { return "/" }
        return "/p/\(project)/c/\(conversation)"
    }

    private static func wasAnnounced(_ id: String) -> Bool {
        UserDefaults.standard.stringArray(forKey: announcedKey)?.contains(id) ?? false
    }

    private static func remember(_ id: String) {
        let announced = (UserDefaults.standard.stringArray(forKey: announcedKey) ?? []) + [id]
        UserDefaults.standard.set(Array(announced.suffix(rememberedCount)), forKey: announcedKey)
    }
}

/// Without push, iOS wakes the app now and then (at most every 15 minutes, often less) to look for unread
/// notifications.
@MainActor
enum BackgroundRefresh {
    static let identifier = (Bundle.main.bundleIdentifier ?? "AgentHub") + ".refresh"
    private static let interval: TimeInterval = 15 * 60

    /// Must run before the app finishes launching.
    static func register(hub: @escaping @MainActor () -> Hub?) {
        BGTaskScheduler.shared.register(forTaskWithIdentifier: identifier, using: .main) { task in
            MainActor.assumeIsolated {
                schedule()
                let work = Task {
                    let delivered = await hub()?.notifications.announceUnread() ?? false
                    task.setTaskCompleted(success: delivered)
                }
                task.expirationHandler = { work.cancel() }
            }
        }
    }

    static func schedule() {
        guard !PushRegistrar.shared.pushEnabled else { return }
        let request = BGAppRefreshTaskRequest(identifier: identifier)
        request.earliestBeginDate = Date(timeIntervalSinceNow: interval)
        do {
            try BGTaskScheduler.shared.submit(request)
        } catch {
            // Refused in the simulator and when the person turned Background App Refresh off; notifications then
            // come while the app runs.
            Log.app.info("Background refresh not scheduled: \(error.localizedDescription, privacy: .public)")
        }
    }
}
