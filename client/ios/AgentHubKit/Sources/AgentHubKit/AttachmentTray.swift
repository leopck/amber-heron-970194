import Foundation

public enum AttachmentTrayError: Error, Equatable, LocalizedError {
    case tooMany(limit: Int)

    public var errorDescription: String? {
        switch self {
        case .tooMany(let limit): "A message can carry at most \(limit) files."
        }
    }
}

/// The files chosen for the next message, each uploading, uploaded or failed. A message can be sent once nothing is
/// still uploading; failed files are left out and stay visible until removed.
public struct AttachmentTray: Equatable, Sendable {
    /// The server's limit per message (README, "Chat attachments and downloads").
    public static let limit = 10

    public enum State: Equatable, Sendable {
        case uploading(sentBytes: Int64)
        case uploaded(attachmentID: String)
        case failed(message: String)
    }

    public struct Item: Equatable, Identifiable, Sendable {
        public let id: UUID
        public let name: String
        public let sizeBytes: Int64
        public fileprivate(set) var state: State
    }

    public private(set) var items: [Item] = []

    public init() {}

    @discardableResult
    public mutating func add(name: String, sizeBytes: Int64) throws(AttachmentTrayError) -> UUID {
        guard items.count < Self.limit else { throw .tooMany(limit: Self.limit) }
        let item = Item(id: UUID(), name: name, sizeBytes: sizeBytes, state: .uploading(sentBytes: 0))
        items.append(item)
        return item.id
    }

    public mutating func progress(_ id: UUID, sentBytes: Int64) {
        update(id) { if case .uploading = $0.state { $0.state = .uploading(sentBytes: sentBytes) } }
    }

    public mutating func uploaded(_ id: UUID, attachmentID: String) {
        update(id) { $0.state = .uploaded(attachmentID: attachmentID) }
    }

    public mutating func failed(_ id: UUID, message: String) {
        update(id) { $0.state = .failed(message: message) }
    }

    public mutating func remove(_ id: UUID) {
        items.removeAll { $0.id == id }
    }

    public mutating func clearSent() {
        items.removeAll { if case .uploaded = $0.state { true } else { false } }
    }

    public var isUploading: Bool {
        items.contains { if case .uploading = $0.state { true } else { false } }
    }

    public var attachmentIDs: [String] {
        items.compactMap { if case .uploaded(let id) = $0.state { id } else { nil } }
    }

    private mutating func update(_ id: UUID, _ change: (inout Item) -> Void) {
        guard let index = items.firstIndex(where: { $0.id == id }) else { return }
        change(&items[index])
    }
}
