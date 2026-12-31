import Foundation

/// A place in the app that a notification can lead to. Notifications carry the website's path (`url` in
/// `GET /api/notifications` and in the push payload), so the app reads the same paths.
public enum AppRoute: Equatable, Hashable, Sendable {
    case conversation(project: String, conversation: String)
    case house
    case home

    /// `/p/<project>/c/<conversation>` or `/house/`; anything else leads home.
    public init(path: String) {
        let pieces = path.split(separator: "/", omittingEmptySubsequences: true).map(String.init)
        switch pieces.count {
        case 4 where pieces[0] == "p" && pieces[2] == "c":
            self = .conversation(project: pieces[1], conversation: pieces[3])
        case 1... where pieces[0] == "house":
            self = .house
        default:
            self = .home
        }
    }
}

/// What the app reads from a push notification's payload: `{aps: {...}, url, notificationId}`.
public struct PushPayload: Equatable, Sendable {
    public let route: AppRoute
    public let notificationID: String?

    public init(route: AppRoute, notificationID: String?) {
        self.route = route
        self.notificationID = notificationID
    }

    public init(userInfo: [AnyHashable: Any]) {
        self.init(
            route: (userInfo["url"] as? String).map(AppRoute.init(path:)) ?? .home,
            notificationID: userInfo["notificationId"] as? String
        )
    }
}

public enum PushToken {
    /// APNs hands the token over as bytes; the server expects it as lowercase hex.
    public static func hex(_ token: Data) -> String {
        token.map { String(format: "%02x", $0) }.joined()
    }
}
