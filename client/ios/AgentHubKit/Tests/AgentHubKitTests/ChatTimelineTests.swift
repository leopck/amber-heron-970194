import Testing
@testable import AgentHubKit

struct ChatTimelineTests {
    func turn(_ id: String, finished: Bool = true, blocks: [TimelineBlock]) -> TimelineTurn {
        let response = TimelineResponse(
            id: "\(id)r", headerVersion: 1,
            parts: [TimelinePart(id: "p", content: .text(blocks: blocks))],
            footerVersion: nil
        )
        return TimelineTurn(id: id, promptVersion: 1, isFinished: finished, responses: [response], filesVersion: nil)
    }

    @Test func everyBlockIsItsOwnRow() {
        let rows = ChatTimeline.rows(for: [turn("t", blocks: [TimelineBlock(id: 1, version: 1), TimelineBlock(id: 2, version: 1)])], hasEarlier: true)
        #expect(rows.map(\.id) == [
            .earlier,
            .prompt(turn: "t"),
            .header(turn: "t", response: "tr"),
            .block(turn: "t", response: "tr", part: "p", block: 1),
            .block(turn: "t", response: "tr", part: "p", block: 2),
        ])
    }

    @Test func streamingRedrawsOnlyTheGrowingBlock() {
        let old = ChatTimeline.rows(for: [turn("t", finished: false, blocks: [TimelineBlock(id: 1, version: 1), TimelineBlock(id: 2, version: 7)])], hasEarlier: false)
        let new = ChatTimeline.rows(for: [turn("t", finished: false, blocks: [
            TimelineBlock(id: 1, version: 1), TimelineBlock(id: 2, version: 8), TimelineBlock(id: 3, version: 1),
        ])], hasEarlier: false)
        let update = ChatTimeline.update(from: old, to: new)
        #expect(update.changed == [.block(turn: "t", response: "tr", part: "p", block: 2)])
        #expect(update.ids.last == .block(turn: "t", response: "tr", part: "p", block: 3))
    }

    @Test func anAnsweredQuestionIsRedrawnReadOnly() {
        let asked = turn("a", blocks: [TimelineBlock(id: 1, version: 1), TimelineBlock(id: 2, version: 5, isQuestion: true)])
        let before = ChatTimeline.rows(for: [asked], hasEarlier: false)
        let after = ChatTimeline.rows(for: [asked, turn("b", finished: false, blocks: [])], hasEarlier: false)
        #expect(ChatTimeline.update(from: before, to: after).changed == [.block(turn: "a", response: "ar", part: "p", block: 2)])
    }

    @Test func onlyTheNewestFinishedTurnsQuestionCanBeAnswered() {
        #expect(ChatTimeline.isQuestionInteractive(turnFinished: true, isLatest: true))
        #expect(!ChatTimeline.isQuestionInteractive(turnFinished: true, isLatest: false))
        #expect(!ChatTimeline.isQuestionInteractive(turnFinished: false, isLatest: true))
    }

    @Test func followsOnlyAtTheBottom() {
        #expect(ScrollFollow.isAtBottom(contentHeight: 5000, offsetY: 4200, viewportHeight: 800, bottomInset: 0))
        #expect(ScrollFollow.isAtBottom(contentHeight: 5000, offsetY: 4170, viewportHeight: 800, bottomInset: 0))
        #expect(!ScrollFollow.isAtBottom(contentHeight: 5000, offsetY: 3000, viewportHeight: 800, bottomInset: 0))
    }
}

struct FrameStatsTests {
    @Test func summarisesFrameTimesAndLateFrames() {
        var stats = FrameStats()
        for _ in 0..<18 { stats.record(intervalSeconds: 1.0 / 60) }
        stats.record(intervalSeconds: 0.050)
        stats.record(intervalSeconds: 0.020)
        #expect(stats.summary(budgetSeconds: 1.0 / 60) == "frames 20, median 16.7 ms, p95 20.0 ms, max 50.0 ms, over 1.5x budget 1")
    }

    @Test func saysSoWhenNothingWasRecorded() {
        #expect(FrameStats().summary(budgetSeconds: 1.0 / 60) == "no frames")
    }
}

struct RevisionTests {
    @Test func theStoredPageArrivingAfterTheServersPageIsIgnored() {
        var pages = PageRevisions()
        let serverPage = pages.accept(12)
        let storedPage = pages.accept(7)
        #expect(serverPage && !storedPage)
    }

    @Test func pagesInOrderAreAllShown() {
        var pages = PageRevisions()
        let stored = pages.accept(7)
        let server = pages.accept(12)
        let same = pages.accept(12)
        #expect(stored && server && same)
    }

    @Test func anOlderLoadedTurnDoesNotReplaceANewerLiveOne() {
        #expect(!TurnRevisions.shouldReplace(held: 30, with: 21))
        #expect(TurnRevisions.shouldReplace(held: 30, with: 31))
        #expect(TurnRevisions.shouldReplace(held: nil, with: 1))
    }
}
