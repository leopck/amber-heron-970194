import AgentHubKit
import Foundation

/// One Markdown row of an answer with the version the chat list compares to decide whether to draw it again.
struct BlockItem {
    /// The row's position in its part; the core keeps it while the block grows and after it finished.
    let index: UInt64
    let block: MdBlock
    let version: Int

    init(_ row: MdBlockRow) {
        index = row.id
        block = row.block
        version = row.block.hashValue
    }

    var isQuestion: Bool {
        if case .question = block { true } else { false }
    }
}

struct ToolState: Hashable {
    let name: String
    let input: String
    let output: String
    let status: HubStatus?
    /// `output` is a preview; `HubClient.fullPart` has all of it.
    let truncated: Bool
}

enum PartState {
    case text(id: String, blocks: [BlockItem])
    case thinking(id: String, text: String)
    case tool(id: String, ToolState)
    case other(id: String, summary: String)

    var id: String {
        switch self {
        case .text(let id, _), .thinking(let id, _), .tool(let id, _), .other(let id, _): id
        }
    }

    /// A part as the core describes it; Markdown rows come separately (`HubClient.blocks`).
    init(_ part: HubPart, blocks: [BlockItem]) {
        switch part.kind {
        case .text: self = .text(id: part.id, blocks: blocks)
        case .thinking: self = .thinking(id: part.id, text: part.text)
        case .tool:
            self = .tool(id: part.id, ToolState(name: part.toolName, input: part.toolInput, output: part.text,
                                                status: part.toolStatus, truncated: part.truncated))
        case .other: self = .other(id: part.id, summary: part.text)
        }
    }

    var blocks: [BlockItem] {
        if case .text(_, let blocks) = self { blocks } else { [] }
    }

    /// How the chat list shows the part.
    var timelineContent: TimelinePart.Content {
        switch self {
        case .text(_, let blocks):
            .text(blocks: blocks.map { TimelineBlock(id: $0.index, version: $0.version, isQuestion: $0.isQuestion) })
        case .thinking(_, let text):
            .detail(version: text.hashValue)
        case .tool(_, let tool):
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
    let status: HubStatus
    let error: String?
    var parts: [PartState]

    /// Something to say below the answer: an error, or that it was stopped.
    var footer: String? {
        if let error, !error.isEmpty { return error }
        switch status {
        case .cancelled: return String(localized: "Stopped")
        case .interrupted: return String(localized: "Interrupted when the server restarted. Tap to continue.")
        default: return nil
        }
    }

    func part(_ id: String) -> PartState? {
        parts.first { $0.id == id }
    }
}

struct TurnState {
    let id: String
    /// Core's revision of this turn: of two copies, the higher one is newer.
    let revision: UInt64
    let prompt: String
    let status: HubStatus
    let createdAt: Int64
    let attachments: [HubAttachment]
    let files: [HubGeneratedFile]
    var responses: [ResponseState]

    /// `rows(response, part, from)` fetches Markdown rows from the core. Rows of `previous` before `keep(response,
    /// part)` are reused, so a streaming answer fetches only its growing end.
    init(_ turn: HubTurn, previous: TurnState?, keep: (String, String) -> UInt32,
         rows: (String, String, UInt32) -> [MdBlockRow]) {
        id = turn.id
        revision = turn.revision
        prompt = turn.prompt
        status = turn.status
        createdAt = turn.createdAt
        attachments = turn.attachments
        files = turn.files
        responses = turn.responses.map { response in
            let old = previous?.responses.first { $0.id == response.id }
            return ResponseState(
                id: response.id, label: response.label, model: response.model, status: response.status, error: response.error,
                parts: response.parts.map { part in
                    guard part.kind == .text else { return PartState(part, blocks: []) }
                    let kept = old?.part(part.id)?.blocks.prefix(Int(keep(response.id, part.id))) ?? []
                    let fresh = rows(response.id, part.id, UInt32(kept.count)).map(BlockItem.init)
                    return PartState(part, blocks: Array(kept) + fresh)
                })
        }
    }

    var isFinished: Bool { status.isFinished }

    func response(_ id: String) -> ResponseState? {
        responses.first { $0.id == id }
    }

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

extension HubStatus {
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
    case prompt(text: String, attachments: [HubAttachment])
    case header(label: String, model: String?, status: HubStatus)
    case block(BlockItem, interactive: Bool)
    case detail(PartState, expanded: Bool)
    case footer(String)
    case files([HubGeneratedFile])
}
