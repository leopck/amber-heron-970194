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
    /// The agent the next message goes to, with its model and effort; nil: the server's default.
    var choice: HubAccountChoice?
    private(set) var sending = false

    private let client: HubClient
    @ObservationIgnored private var rowsScheduled = false
    /// The stored page and the server's newer one can arrive in either order; an older page must not replace a newer one.
    @ObservationIgnored private var pages = PageRevisions()

    init(conversationID: String, projectID: String, client: HubClient) {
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

    /// Shows what the local store has at once; the server's newest turns follow as a `conversation` event.
    func open() async {
        do {
            replace(with: try await client.openConversation(id: conversationID))
        } catch {
            report(error)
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
            for turn in older where turns[turn.id] == nil { turns[turn.id] = state(of: turn, previous: nil, change: .replaced) }
            turnOrder.insert(contentsOf: older.map(\.id), at: 0)
            hasEarlier = page.hasMore
            scheduleRows()
        } catch {
            report(error)
        }
    }

    // MARK: Live updates

    /// The server's newest turns, replacing what the local store had.
    func applyNewest(_ page: HubTurnPage) {
        replace(with: page, keeping: loadedOlderTurns(than: page))
    }

    func apply(_ turn: HubTurn, change: HubTurnChange) {
        guard TurnRevisions.shouldReplace(held: turns[turn.id]?.revision, with: turn.revision) else { return }
        if turns[turn.id] == nil { turnOrder.append(turn.id) }
        turns[turn.id] = state(of: turn, previous: turns[turn.id], change: change)
        scheduleRows()
    }

    /// Earlier pages the person already scrolled to stay when the newest page joins up with them. When more than a
    /// page of turns arrived meanwhile there is a gap, and the older turns are dropped to be loaded again on scrolling.
    private func loadedOlderTurns(than page: HubTurnPage) -> [String] {
        let newestIDs = Set(page.turns.map(\.id))
        guard let first = page.turns.first, turnOrder.contains(where: newestIDs.contains) || !page.hasMore else { return [] }
        return turnOrder.filter { id in
            !newestIDs.contains(id) && (turns[id]?.createdAt ?? .max) < first.createdAt
        }
    }

    private func replace(with page: HubTurnPage, keeping olderIDs: [String] = []) {
        guard pages.accept(page.revision) else { return }
        var fresh: [String: TurnState] = [:]
        for id in olderIDs { fresh[id] = turns[id] }
        for turn in page.turns {
            // A live update may already have moved this turn past the page's copy.
            if let known = turns[turn.id], !TurnRevisions.shouldReplace(held: known.revision, with: turn.revision) {
                fresh[turn.id] = known
            } else {
                fresh[turn.id] = state(of: turn, previous: turns[turn.id], change: .replaced)
            }
        }
        turns = fresh
        turnOrder = olderIDs + page.turns.map(\.id)
        hasEarlier = olderIDs.isEmpty ? page.hasMore : hasEarlier
        problem = nil
        scheduleRows()
    }

    /// Rows of Markdown parts are fetched from the core only from the first one that changed.
    private func state(of turn: HubTurn, previous: TurnState?, change: HubTurnChange) -> TurnState {
        let unchangedRows: (String, String) -> UInt32
        switch change {
        case .parts(let parts):
            unchangedRows = { response, part in
                parts.first { $0.response == response && $0.part == part }?.firstChangedBlock ?? .max
            }
        case .replaced, .finished:
            unchangedRows = { _, _ in 0 }
        }
        let client = client
        return TurnState(turn, previous: previous, keep: unchangedRows) { response, part, from in
            client.blocks(turn: turn.id, response: response, part: part, from: from)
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
            return turns[turnID]?.response(responseID).map { .header(label: $0.label, model: $0.model, status: $0.status) }
        case .block(let turnID, let responseID, let partID, let index):
            guard let turn = turns[turnID], let blocks = turn.response(responseID)?.part(partID)?.blocks,
                  index < blocks.count else { return nil }
            let block = blocks[Int(index)]
            let interactive = block.isQuestion
                && ChatTimeline.isQuestionInteractive(turnFinished: turn.isFinished, isLatest: turnID == turnOrder.last)
            return .block(block, interactive: interactive)
        case .detail(let turnID, let responseID, let partID):
            guard let part = turns[turnID]?.response(responseID)?.part(partID) else { return nil }
            return .detail(part, expanded: expanded.contains(row))
        case .footer(let turnID, let responseID):
            return turns[turnID]?.response(responseID)?.footer.map(RowContent.footer)
        case .files(let turnID):
            return turns[turnID].map { .files($0.files) }
        }
    }

    /// The whole text of an answer, for copying.
    func text(of row: ChatRowID) -> String? {
        guard case .block(let turn, let response, let part, _) = row else { return nil }
        return client.partText(turn: turn, response: response, part: part)
    }

    /// Unfolds a tool call or thinking. A tool output the server cut to a preview is fetched in full first.
    func toggle(_ row: ChatRowID) async {
        if expanded.remove(row) == nil {
            if case .detail(let turnID, let responseID, let partID) = row,
               case .tool(_, let tool)? = turns[turnID]?.response(responseID)?.part(partID), tool.truncated {
                do {
                    let full = try await client.fullPart(turn: turnID, part: partID)
                    replacePart(PartState(full, blocks: []), turn: turnID, response: responseID)
                } catch {
                    report(error)
                }
            }
            expanded.insert(row)
        }
        scheduleRows()
    }

    private func replacePart(_ part: PartState, turn turnID: String, response responseID: String) {
        guard var turn = turns[turnID], let index = turn.responses.firstIndex(where: { $0.id == responseID }) else { return }
        turn.responses[index].parts = turn.responses[index].parts.map { $0.id == part.id ? part : $0 }
        turns[turnID] = turn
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
                accounts: choice.map { [$0] } ?? [], attachments: tray.attachmentIDs)
            draft = ""
            tray.clearSent()
            apply(turn, change: .replaced)
        } catch {
            report(error)
        }
    }

    /// The answer to a question card is sent as the next message.
    func answer(_ option: String) async {
        draft = option
        await send()
    }

    func isInterrupted(turn turnID: String, response responseID: String) -> Bool {
        turns[turnID]?.response(responseID)?.status == .interrupted
    }

    /// Continues a turn the server's restart interrupted, with the same agents.
    func continueTurn(_ turnID: String) async {
        do {
            apply(try await client.continueTurn(turn: turnID, accounts: []), change: .replaced)
        } catch {
            report(error)
        }
    }

    func stop() async {
        guard let running = turnOrder.last, isRunning else { return }
        do { try await client.cancel(turn: running) } catch { report(error) }
    }

    func attach(file: URL) async {
        let size = (try? file.resourceValues(forKeys: [.fileSizeKey]).fileSize).map(Int64.init) ?? 0
        let id: UUID
        do { id = try tray.add(name: file.lastPathComponent, sizeBytes: size) } catch {
            report(error)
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
            tray.failed(id, message: error.userMessage)
        }
    }

    func removeAttachment(_ id: UUID) {
        tray.remove(id)
    }

    func dismissProblem() {
        problem = nil
    }

    func report(_ error: Error) {
        problem = error.userMessage
    }
}

/// Upload progress from the core's thread.
private final class UploadProgressRelay: HubProgress {
    private let report: @Sendable (UInt64) -> Void

    init(report: @escaping @Sendable (UInt64) -> Void) {
        self.report = report
    }

    func onProgress(sentBytes: UInt64) {
        report(sentBytes)
    }
}
