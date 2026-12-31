/// Cloudflare's browser check in front of a server stops apps; an app key, which the server's Cloudflare rule lets
/// through, gets past it. What to tell the person depends on whether a key was sent.
public enum AppKeyProblem: Equatable, Sendable {
    /// No key was sent: the server wants one.
    case needed
    /// A key was sent and still stopped: the key or the server's Cloudflare rule is wrong.
    case rejected

    public init(appKeySent: Bool) {
        self = appKeySent ? .rejected : .needed
    }

    public var explanation: String {
        switch self {
        case .needed:
            "Cloudflare's browser check in front of your AgentHub stops apps. Enter the app key your AgentHub's owner set up for it."
        case .rejected:
            "Cloudflare still stops the app although the app key was sent: the key is wrong, or the server's Cloudflare rule does not let it through."
        }
    }
}
