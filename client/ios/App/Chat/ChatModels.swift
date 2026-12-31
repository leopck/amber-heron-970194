import AgentHubKit
import Foundation

/// One Markdown block of an answer with the version the chat list compares to decide whether to draw it again.
struct BlockItem {
    let id: UInt64
    let block: MdBlock
    let version: Int

    init(_ item: MdBlockItem) {
        id = item.id
        block = item.block
        version = item.block.hashValue
    }

    var isQuestion: Bool {
        if case .question = block { true } else { false }
    }
}

enum PartState {
    case text(id: String, blocks: [BlockItem])
    case thinking(id: String, text: String)
    case tool(ToolPart)
    case other(id: String, summary: String)

    var id: String {
        switch self {
        case .text(let id, _), .thinking(let id, _), .other(let id, _): id
        case .tool(let tool): tool.id
        }
    }

    init(_ part: Part) {
        switch part {
        case .text(let id, _, let blocks): self = .text(id: id, blocks: blocks.map(BlockItem.init))
        case .thinking(let id, let text): self = .thinking(id: id, text: text)
        case .tool(let tool): self = .tool(tool)
        case .other(let id, _, let summary): self = .other(id: id, summary: summary)
        }
    }

    /// How the chat list shows the part.
    var timelineContent: TimelinePart.Content {
        switch self {
        case .text(_, let blocks):
            .text(blocks: blocks.map { TimelineBlock(id: $0.id, version: $0.version, isQuestion: $0.isQuestion) })
        case .thinking(_, let text):
            .detail(version: text.hashValue)
        case .tool(let tool):
            .detail(version: tool.hashValue)
        case .other(_, let summary):
            .detail(version: summary.hashValue)
        }
    }
}

struct ResponseState {
    let id: String
    let label: String
    let model: String?
    let status: Status
    let error: String?
    var parts: [PartState]

    init(_ response: Response) {
        id = response.id
        label = response.label
        model = response.model
        status = response.status
        error = response.error
        parts = response.parts.map(PartState.init)
    }

    /// Something to say below the answer: an error, or that it was stopped.
    var footer: String? {
        if let error, !error.isEmpty { return error }
        switch status {
        case .cancelled: return String(localized: "Stopped")
        case .interrupted: return String(localized: "Interrupted when the server restarted")
        default: return nil
        }
    }
}

struct TurnState {
    let id: String
    let prompt: String
    let status: Status
    let createdAt: Int64
    let attachments: [Attachment]
    let files: [String]
    var responses: [ResponseState]

    init(_ turn: Turn) {
        id = turn.id
        prompt = turn.prompt
        status = turn.status
        createdAt = turn.createdAt
        attachments = turn.attachments
        files = turn.files
        responses = turn.responses.map(ResponseState.init)
    }

    var isFinished: Bool { status.isFinished }

    var timeline: TimelineTurn {
        var promptHasher = Hasher()
        promptHasher.combine(prompt)
        promptHasher.combine(attachments.map(\.id))
        return TimelineTurn(
            id: id,
            promptVersion: promptHasher.finalize(),
            isFinished: isFinished,
            responses: responses.map { response in
                var header = Hasher()
                header.combine(response.label)
                header.combine(response.model)
                header.combine(response.status)
                return TimelineResponse(
                    id: response.id,
                    headerVersion: header.finalize(),
                    parts: response.parts.map { TimelinePart(id: $0.id, content: $0.timelineContent) },
                    footerVersion: response.footer?.hashValue
                )
            },
            filesVersion: files.isEmpty ? nil : files.hashValue
        )
    }
}

extension Status {
    var isFinished: Bool {
        switch self {
        case .queued, .running: false
        default: true
        }
    }

    var label: String {
        switch self {
        case .queued: String(localized: "Queued")
        case .running: String(localized: "Working")
        case .done: String(localized: "Done")
        case .error: String(localized: "Failed")
        case .cancelled: String(localized: "Stopped")
        case .interrupted: String(localized: "Interrupted")
        case .other(let name): name
        }
    }
}

/// What one row of the chat list shows.
enum RowContent {
    case earlier(loading: Bool)
    case prompt(text: String, attachments: [Attachment])
    case header(label: String, model: String?, status: Status)
    case block(BlockItem, interactive: Bool)
    case detail(PartState, turn: String, expanded: Bool)
    case footer(String)
    case files(turn: String, paths: [String])
}
