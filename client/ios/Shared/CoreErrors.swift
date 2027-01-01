import Foundation

extension Error {
    /// The core's errors carry their text in `reason`; everything else has a localized description.
    var userMessage: String {
        switch self as? CoreError {
        case .SignedOut(let reason)?, .NeedsAccessLogin(let reason)?, .Failed(let reason)?, .TimedOut(let reason)?,
             .Unreachable(let reason)?: reason
        case .CloudflareChallenge(let reason, _)?: reason
        case nil: localizedDescription
        }
    }
}
