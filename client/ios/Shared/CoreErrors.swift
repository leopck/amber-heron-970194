import Foundation

extension Error {
    /// The core's errors carry their text in `message`; everything else has a localized description.
    var userMessage: String {
        switch self as? CoreError {
        case .SignedOut(let message)?, .NeedsAccessLogin(let message)?, .Failed(let message)?: message
        case nil: localizedDescription
        }
    }
}
