import Foundation

/// An ordinary agent asks once per run before it may look at this iPhone while its screen is shared (`call` op
/// `approve`). The broadcast extension cannot show anything, so it posts a notification with Allow and Refuse; the
/// app receives the tap and hands the decision back through the app group. No answer within `timeout` is a refusal.
public enum AgentApproval {
    public static let timeout: TimeInterval = 120
    public static let maxAgentLength = 60
    public static let maxTaskLength = 300
    public static let category = "agent-approval"
    public static let allowAction = "allow"
    public static let refuseAction = "refuse"
    public static let requestKey = "approvalRequest"
    /// Posted (Darwin notification) by the app after it stored a decision.
    public static let decidedSignal = "com.agenthub.approval.decided"

    public enum Decision: String, Sendable {
        case allow
        case refuse
    }

    /// Key in the app group's defaults under which the decision for `request` is stored.
    public static func decisionKey(for request: String) -> String {
        "approval.\(request)"
    }

    /// The agent's name and task come from the agent and are shown to the person as plain text: control characters
    /// and line breaks become spaces, runs of spaces one space, and the text is cut to `maxLength` characters.
    public static func plainText(_ text: String, maxLength: Int) -> String {
        var result = ""
        var lastWasSpace = true
        for character in text {
            let isSpace = character.isWhitespace || character.unicodeScalars.allSatisfy { $0.properties.generalCategory == .control || $0.properties.generalCategory == .format }
            if isSpace {
                if !lastWasSpace { result.append(" ") }
                lastWasSpace = true
            } else {
                result.append(character)
                lastWasSpace = false
            }
        }
        while result.last == " " { result.removeLast() }
        guard result.count > maxLength else { return result }
        return String(result.prefix(maxLength - 1)) + "…"
    }
}
