import AgentHubKit
import Foundation
import Observation

/// One open conversation: its turns as far as loaded, live updates while answers stream, the composer and the files
/// chosen for the next message. Live updates are gathered and turned into rows at most once per main-loop turn, so a
/// fast stream costs one list update per frame, not one per token.
@MainActor
@Observable
final class ConversationModel {
    let conversationID: String
    let projectID: String
    private(set) var turnOrder: [String] = []
    private(set) var turns: [String: TurnState] = [:]
    private(set) var hasEarlier = false
    private(set) var loadingEarlier = false
    /// The rows of the chat list; changes once per batch of updates.
    private(set) var rows: [ChatRow] = []
    private(set) var problem: String?
    private(set) var expanded: Set<ChatRowID> = []

    var draft = ""
    private(set) var tray = AttachmentTray()
    var accountID: String?
    private(set) var sending = false

    private let client: Client
    private var blockIndex: [UInt64: BlockItem] = [:]
    private var rowsScheduled = false

    init(conversationID: String, projectID: String, client: Client) {
        self.conversationID = conversationID
        self.projectID = projectID
        self.client = client
    }

    var isRunning: Bool {
        turnOrder.last.flatMap { turns[$0] }.map { !$0.isFinished } ?? false
    }

    var canSend: Bool {
        !sending && !tray.isUploading && (!draft.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || !tray.attachmentIDs.isEmpty)
    }

    // MARK: Loading

    /// Shows what the local store has at once; the server's newest turns follow as a `Conversation` event.
    func open() async {
        do {
            replace(with: try await client.openConversation(id: conversationID))
        } catch {
            problem = error.localizedDescription
        }
    }

    func loadEarlier() async {
        guard hasEarlier, !loadingEarlier, let first = turnOrder.first else { return }
        loadingEarlier = true
        defer { loadingEarlier = false }
        do {
            let page = try await client.earlierTurns(conversation: conversationID, before: first)
            let known = Set(turnOrder)
            let older = page.turns.filter { !known.contains($0.id) }
            for turn in older { store(TurnState(turn)) }
            turnOrder.insert(contentsOf: older.map(\.id), at: 0)
            hasEarlier = page.hasMore
            scheduleRows()
        } catch {
            problem = error.localizedDescription
        }
    }

    // MARK: Live updates

    func apply(_ change: ConversationChange) {
        switch change {
        case .newest(let page):
            replace(with: page, keeping: loadedOlderTurns(than: page))
        }
    }

    /// Earlier pages the person already scrolled to stay when the newest page joins up with them. When more than a
    /// page of turns arrived meanwhile there is a gap, and the older turns are dropped to be loaded again on scrolling.
    private func loadedOlderTurns(than page: TurnPage) -> [String] {
        let newestIDs = Set(page.turns.map(\.id))
        guard let first = page.turns.first, turnOrder.contains(where: newestIDs.contains) || !page.hasMore else { return [] }
        return turnOrder.filter { id in
            !newestIDs.contains(id) && (turns[id]?.createdAt ?? .max) < first.createdAt
        }
    }

    func apply(_ turn: Turn, change: TurnChange) {
        if turns[turn.id] == nil { turnOrder.append(turn.id) }
        store(TurnState(turn))
        scheduleRows()
    }

    private func replace(with page: TurnPage, keeping olderIDs: [String] = []) {
        let kept = olderIDs.compactMap { turns[$0] }
        turns = [:]
        blockIndex = [:]
        for turn in kept { store(turn) }
        for turn in page.turns { store(TurnState(turn)) }
        turnOrder = olderIDs + page.turns.map(\.id)
        hasEarlier = olderIDs.isEmpty ? page.hasMore : hasEarlier
        problem = nil
        scheduleRows()
    }

    private func store(_ turn: TurnState) {
        if let old = turns[turn.id] { forgetBlocks(of: old) }
        turns[turn.id] = turn
        for response in turn.responses {
            for case .text(_, let blocks) in response.parts {
                for block in blocks { blockIndex[block.id] = block }
            }
        }
    }

    private func forgetBlocks(of turn: TurnState) {
        for response in turn.responses {
            for case .text(_, let blocks) in response.parts {
                for block in blocks { blockIndex[block.id] = nil }
            }
        }
    }

    private func scheduleRows() {
        guard !rowsScheduled else { return }
        rowsScheduled = true
        Task { @MainActor [weak self] in
            guard let self else { return }
            rowsScheduled = false
            rows = ChatTimeline.rows(for: turnOrder.compactMap { turns[$0]?.timeline }, hasEarlier: hasEarlier)
        }
    }

    // MARK: Rows

    func content(of row: ChatRowID) -> RowContent? {
        switch row {
        case .earlier:
            return .earlier(loading: loadingEarlier)
        case .prompt(let turnID):
            return turns[turnID].map { .prompt(text: $0.prompt, attachments: $0.attachments) }
        case .header(let turnID, let responseID):
            return response(turnID, responseID).map { .header(label: $0.label, model: $0.model, status: $0.status) }
        case .block(let turnID, _, _, let blockID):
            guard let block = blockIndex[blockID], let turn = turns[turnID] else { return nil }
            let interactive = block.isQuestion && ChatTimeline.isQuestionInteractive(turnFinished: turn.isFinished, isLatest: turnID == turnOrder.last)
            return .block(block, interactive: interactive)
        case .detail(let turnID, let responseID, let partID):
            guard let part = response(turnID, responseID)?.parts.first(where: { $0.id == partID }) else { return nil }
            return .detail(part, turn: turnID, expanded: expanded.contains(row))
        case .footer(let turnID, let responseID):
            return response(turnID, responseID)?.footer.map(RowContent.footer)
        case .files(let turnID):
            return turns[turnID].map { .files(turn: turnID, paths: $0.files) }
        }
    }

    private func response(_ turnID: String, _ responseID: String) -> ResponseState? {
        turns[turnID]?.responses.first { $0.id == responseID }
    }

    /// Unfolds a tool call or thinking. A tool output the server cut to a preview is fetched in full first.
    func toggle(_ row: ChatRowID) async {
        if expanded.remove(row) == nil {
            if case .detail(let turnID, _, let partID) = row, case .detail(.tool(let tool), _, _)? = content(of: row), tool.truncated {
                do {
                    let full = try await client.fullPart(turn: turnID, part: partID)
                    replacePart(PartState(full), in: row)
                } catch {
                    problem = error.localizedDescription
                }
            }
            expanded.insert(row)
        }
        scheduleRows()
    }

    private func replacePart(_ part: PartState, in row: ChatRowID) {
        guard case .detail(let turnID, let responseID, let partID) = row, let turn = turns[turnID] else { return }
        let responses = turn.responses.map { response in
            guard response.id == responseID else { return response }
            return response.replacingPart(partID, with: part)
        }
        turns[turnID] = turn.replacingResponses(responses)
    }

    // MARK: Sending

    func send() async {
        let prompt = draft.trimmingCharacters(in: .whitespacesAndNewlines)
        guard canSend else { return }
        sending = true
        defer { sending = false }
        do {
            let turn = try await client.send(
                conversation: conversationID, prompt: prompt,
                accounts: accountID.map { [$0] } ?? [], attachments: tray.attachmentIDs)
            draft = ""
            tray.clearSent()
            apply(turn, change: .replaced)
        } catch {
            problem = error.localizedDescription
        }
    }

    /// The answer to a question card is sent as the next message.
    func answer(_ option: String) async {
        draft = option
        await send()
    }

    func stop() async {
        guard let running = turnOrder.last, isRunning else { return }
        do { try await client.cancel(turn: running) } catch { problem = error.localizedDescription }
    }

    func attach(file: URL) async {
        let size = (try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(Int64.init) ?? 0
        let id: UUID
        do { id = try tray.add(name: file.lastPathComponent, sizeBytes: size) } catch {
            problem = error.localizedDescription
            return
        }
        let progress = UploadProgressRelay { [weak self] sent in
            Task { @MainActor in self?.tray.progress(id, sentBytes: Int64(sent)) }
        }
        do {
            let attachment = try await client.upload(
                conversation: conversationID, path: file.path(percentEncoded: false), progress: progress)
            tray.uploaded(id, attachmentID: attachment.id)
        } catch {
            tray.failed(id, message: error.localizedDescription)
        }
    }

    func removeAttachment(_ id: UUID) {
        tray.remove(id)
    }

    func dismissProblem() {
        problem = nil
    }

    func report(_ error: Error) {
        problem = error.localizedDescription
    }
}

private extension ResponseState {
    func replacingPart(_ partID: String, with part: PartState) -> ResponseState {
        var copy = self
        copy.parts = parts.map { $0.id == partID ? part : $0 }
        return copy
    }
}

private extension TurnState {
    func replacingResponses(_ responses: [ResponseState]) -> TurnState {
        var copy = self
        copy.responses = responses
        return copy
    }
}

/// Upload progress from the core's thread.
private final class UploadProgressRelay: UploadProgress {
    private let report: @Sendable (UInt64) -> Void

    init(report: @escaping @Sendable (UInt64) -> Void) {
        self.report = report
    }

    func sent(bytes: UInt64) {
        report(bytes)
    }
}
