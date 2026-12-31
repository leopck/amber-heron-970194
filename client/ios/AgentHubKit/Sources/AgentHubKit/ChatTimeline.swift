import CoreGraphics

/// A conversation as the chat list shows it: one row per Markdown block, so a long answer is many small rows and
/// scrolling only ever lays out what is on screen. Rows keep their identity while their content changes; a
/// `version` tells which rows need drawing again.
public enum ChatRowID: Hashable, Sendable {
    case earlier
    case prompt(turn: String)
    case header(turn: String, response: String)
    case block(turn: String, response: String, part: String, block: UInt64)
    case detail(turn: String, response: String, part: String)
    case footer(turn: String, response: String)
    case files(turn: String)
}

public struct ChatRow: Equatable, Sendable {
    public let id: ChatRowID
    /// Changes whenever what the row shows changes.
    public let version: Int
}

/// What the timeline needs of a turn; the app fills it from the core's turn, with versions from the content.
public struct TimelineTurn: Equatable, Sendable {
    public let id: String
    public let promptVersion: Int
    public let isFinished: Bool
    public let responses: [TimelineResponse]
    /// Files the agents created or changed in this turn; nil when there are none.
    public let filesVersion: Int?

    public init(id: String, promptVersion: Int, isFinished: Bool, responses: [TimelineResponse], filesVersion: Int?) {
        self.id = id
        self.promptVersion = promptVersion
        self.isFinished = isFinished
        self.responses = responses
        self.filesVersion = filesVersion
    }
}

public struct TimelineResponse: Equatable, Sendable {
    public let id: String
    /// Account, model and status.
    public let headerVersion: Int
    public let parts: [TimelinePart]
    /// Error text or the stop button; nil when there is nothing below the answer.
    public let footerVersion: Int?

    public init(id: String, headerVersion: Int, parts: [TimelinePart], footerVersion: Int?) {
        self.id = id
        self.headerVersion = headerVersion
        self.parts = parts
        self.footerVersion = footerVersion
    }
}

public struct TimelinePart: Equatable, Sendable {
    public enum Content: Equatable, Sendable {
        case text(blocks: [TimelineBlock])
        /// A tool call or the agent's thinking: one row, folded until tapped.
        case detail(version: Int)
    }

    public let id: String
    public let content: Content

    public init(id: String, content: Content) {
        self.id = id
        self.content = content
    }
}

public struct TimelineBlock: Equatable, Sendable {
    public let id: UInt64
    public let version: Int
    /// An `agenthub-question` block, drawn as a question card.
    public let isQuestion: Bool

    public init(id: UInt64, version: Int, isQuestion: Bool = false) {
        self.id = id
        self.version = version
        self.isQuestion = isQuestion
    }
}

public enum ChatTimeline {
    public static func rows(for turns: [TimelineTurn], hasEarlier: Bool) -> [ChatRow] {
        var rows: [ChatRow] = hasEarlier ? [ChatRow(id: .earlier, version: 0)] : []
        for (index, turn) in turns.enumerated() {
            appendRows(of: turn, isLatest: index == turns.count - 1, to: &rows)
        }
        return rows
    }

    public struct Update: Equatable, Sendable {
        public let ids: [ChatRowID]
        /// Rows present before and after whose content changed.
        public let changed: [ChatRowID]
    }

    public static func update(from old: [ChatRow], to new: [ChatRow]) -> Update {
        var oldVersions: [ChatRowID: Int] = [:]
        oldVersions.reserveCapacity(old.count)
        for row in old { oldVersions[row.id] = row.version }
        let changed = new.compactMap { row in
            oldVersions[row.id].flatMap { $0 == row.version ? nil : row.id }
        }
        return Update(ids: new.map(\.id), changed: changed)
    }

    private static func appendRows(of turn: TimelineTurn, isLatest: Bool, to rows: inout [ChatRow]) {
        rows.append(ChatRow(id: .prompt(turn: turn.id), version: turn.promptVersion))
        for response in turn.responses {
            appendRows(of: response, in: turn, isLatest: isLatest, to: &rows)
        }
        if let filesVersion = turn.filesVersion {
            rows.append(ChatRow(id: .files(turn: turn.id), version: filesVersion))
        }
    }

    private static func appendRows(of response: TimelineResponse, in turn: TimelineTurn, isLatest: Bool, to rows: inout [ChatRow]) {
        rows.append(ChatRow(id: .header(turn: turn.id, response: response.id), version: response.headerVersion))
        for part in response.parts {
            switch part.content {
            case .text(let blocks):
                for block in blocks {
                    let id = ChatRowID.block(turn: turn.id, response: response.id, part: part.id, block: block.id)
                    rows.append(ChatRow(id: id, version: version(of: block, in: turn, isLatest: isLatest)))
                }
            case .detail(let version):
                rows.append(ChatRow(id: .detail(turn: turn.id, response: response.id, part: part.id), version: version))
            }
        }
        if let footerVersion = response.footerVersion {
            rows.append(ChatRow(id: .footer(turn: turn.id, response: response.id), version: footerVersion))
        }
    }

    /// A question card is drawn again when it stops being answerable.
    private static func version(of block: TimelineBlock, in turn: TimelineTurn, isLatest: Bool) -> Int {
        guard block.isQuestion else { return block.version }
        var hasher = Hasher()
        hasher.combine(block.version)
        hasher.combine(isQuestionInteractive(turnFinished: turn.isFinished, isLatest: isLatest))
        return hasher.finalize()
    }

    /// Only the newest question can still be answered: a later message answers it, and older turns keep a
    /// read-only copy (README, "Agent questions").
    public static func isQuestionInteractive(turnFinished: Bool, isLatest: Bool) -> Bool {
        isLatest && turnFinished
    }
}

/// Whether the list should keep following new text. It follows while the person is at the bottom and stops as soon
/// as they scroll up to read.
public enum ScrollFollow {
    public static let slackPoints: CGFloat = 48

    public static func isAtBottom(contentHeight: CGFloat, offsetY: CGFloat, viewportHeight: CGFloat, bottomInset: CGFloat) -> Bool {
        offsetY + viewportHeight - bottomInset >= contentHeight - slackPoints
    }
}
