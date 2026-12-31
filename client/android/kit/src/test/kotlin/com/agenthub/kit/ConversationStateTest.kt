package com.agenthub.kit

import com.agenthub.kit.model.AssistEvent
import com.agenthub.kit.model.Block
import com.agenthub.kit.model.Inline
import com.agenthub.kit.model.Part
import com.agenthub.kit.model.Response
import com.agenthub.kit.model.Status
import com.agenthub.kit.model.Turn
import com.agenthub.kit.model.TurnPage
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertNotEquals
import kotlin.test.assertSame
import kotlin.test.assertTrue

class ConversationStateTest {
    private fun paragraph(text: String) = Block.Paragraph(Inline(text, emptyList(), emptyList()))

    private fun turn(
        id: String,
        createdAt: Long,
        status: Status = Status.Done,
        blocks: List<Block> = listOf(paragraph("answer $id")),
        revision: Long = 0,
    ) = Turn(
        id = id, conversationId = "c", prompt = "prompt $id", status = status, createdAtMs = createdAt, attachments = emptyList(), files = emptyList(),
        responses = listOf(Response("r$id", "answer", "acc", "claude", "Claude", null, status, listOf(Part.Text("answer", "", blocks)), null, null, null)),
        revision = revision,
    )

    private fun page(turns: List<Turn>, hasMore: Boolean, revision: Long = 0) = TurnPage(turns, hasMore, revision)

    @Test
    fun `each Markdown block is its own row between the prompt and the end of the answer`() {
        val state = ConversationState.empty("c").withNewest(page(listOf(turn("1", 1, blocks = listOf(paragraph("a"), paragraph("b")))), hasMore = true))
        assertEquals(
            listOf(ChatRowId.Earlier, ChatRowId.Prompt("1"), ChatRowId.Header("1", "r1"), ChatRowId.Block("1", "r1", "answer", 0), ChatRowId.Block("1", "r1", "answer", 1)),
            state.rows.map { it.id },
        )
        assertEquals(paragraph("b"), state.block(ChatRowId.Block("1", "r1", "answer", 1)))
    }

    @Test
    fun `a streaming update changes only the rows of the growing block`() {
        val before = ConversationState.empty("c").withNewest(page(listOf(turn("1", 1), turn("2", 2, Status.Running, listOf(paragraph("Hel")))), false))
        val after = before.withTurn(turn("2", 2, Status.Running, listOf(paragraph("Hello"))))
        val changed = after.rows.zip(before.rows).filter { (a, b) -> a != b }.map { it.first.id }
        assertEquals(listOf<ChatRowId>(ChatRowId.Block("2", "r2", "answer", 0)), changed)
        assertTrue(after.isAnswering)
    }

    @Test
    fun `a stop button row shows while an answer runs and goes when it ends`() {
        val running = ConversationState.empty("c").withTurn(turn("1", 1, Status.Running))
        assertTrue(running.rows.any { it.id == ChatRowId.Footer("1", "r1") })
        assertFalse(running.withTurn(turn("1", 1, Status.Done)).rows.any { it.id is ChatRowId.Footer })
    }

    @Test
    fun `only the newest finished turn's question can be answered`() {
        val question = Block.Question("Which?", listOf("A", "B"))
        val state = ConversationState.empty("c").withNewest(page(listOf(turn("1", 1, blocks = listOf(question))), false))
        assertTrue(state.isQuestionInteractive("1"))
        val questionRow = state.rows.single { it.id == ChatRowId.Block("1", "r1", "answer", 0) }
        val later = state.withTurn(turn("2", 2, Status.Running))
        assertFalse(later.isQuestionInteractive("1"))
        assertNotEquals(questionRow.version, later.rows.single { it.id == questionRow.id }.version, "the card is drawn again as read-only")
    }

    @Test
    fun `earlier pages go in front and the newest page from the server replaces the local one`() {
        val local = ConversationState.empty("c").withNewest(page(listOf(turn("3", 3), turn("4", 4)), hasMore = true))
        val withEarlier = local.withEarlier(page(listOf(turn("1", 1), turn("2", 2), turn("3", 3)), hasMore = false))
        assertEquals(listOf("1", "2", "3", "4"), withEarlier.turns.map { it.id })
        assertFalse(withEarlier.hasEarlier)
        val fromServer = withEarlier.withNewest(page(listOf(turn("4", 4), turn("5", 5)), hasMore = true))
        assertEquals(listOf("1", "2", "3", "4", "5"), fromServer.turns.map { it.id })
        assertFalse(fromServer.hasEarlier, "older turns are already here")
    }

    /** Seen on the emulator: a conversation opened for the first time stayed empty, the store's empty page last. */
    @Test
    fun `the store's page arriving after the server's page changes nothing`() {
        val server = ConversationState.empty("c").withNewest(page(listOf(turn("1", 1), turn("2", 2)), hasMore = false, revision = 5))
        assertSame(server, server.withNewest(page(emptyList(), hasMore = false, revision = 3)))
    }

    @Test
    fun `a page read before a live answer keeps the live answer and the turn sent after it`() {
        val live = ConversationState.empty("c")
            .withTurn(turn("2", 2, Status.Running, listOf(paragraph("Hello, wor")), revision = 7))
            .withTurn(turn("3", 3, Status.Running, revision = 8))
        val stored = live.withNewest(page(listOf(turn("1", 1, revision = 1), turn("2", 2, Status.Running, listOf(paragraph("Hel")), revision = 1)), false, revision = 3))
        assertEquals(listOf("1", "2", "3"), stored.turns.map { it.id })
        assertEquals(7L, stored.turn("2")?.revision, "the live version of the answer stays")
    }

    @Test
    fun `an older version of a turn after a newer live one changes nothing`() {
        val live = ConversationState.empty("c").withTurn(turn("1", 1, Status.Done, listOf(paragraph("Hello, world")), revision = 9))
        assertSame(live, live.withTurn(turn("1", 1, Status.Running, listOf(paragraph("Hel")), revision = 4)))
    }

    @Test
    fun `turns of other conversations are ignored`() {
        val state = ConversationState.empty("other")
        assertSame(state, state.withTurn(turn("1", 1)))
    }

    @Test
    fun `the attachment tray allows sending once nothing uploads and caps the number of files`() {
        var tray = AttachmentTray().added("a", "a.png", 10).added("b", "b.pdf", 20)
        assertTrue(tray.isUploading)
        tray = tray.uploaded("a", "att-1").failed("b", "Too large")
        assertFalse(tray.isUploading)
        assertEquals(listOf("att-1"), tray.attachmentIds)
        assertEquals(listOf("b"), tray.withoutSent().items.map { it.key })
        var full = AttachmentTray()
        repeat(AttachmentTray.LIMIT) { full = full.added("$it", "$it", 1) }
        assertFailsWith<TooManyAttachmentsException> { full.added("x", "x", 1) }
    }

    @Test
    fun `notification paths lead to the conversation, the House or home`() {
        assertEquals(AppRoute.Conversation("p1", "c1"), AppRoute.parse("/p/p1/c/c1"))
        assertEquals(AppRoute.House, AppRoute.parse("/house/"))
        assertEquals(AppRoute.Home, AppRoute.parse("/settings"))
    }

    @Test
    fun `the assistant overlay keeps its stop button until it stopped`() {
        var state = AssistState()
        assertTrue(state.canStop)
        state = state.on(AssistEvent.Started("acc", "m")).on(AssistEvent.Delta("Looking. ")).on(AssistEvent.Action("act", "{}")).on(AssistEvent.Idle(null))
        assertEquals(AssistState.Phase.Listening, state.phase)
        assertEquals("Looking. ", state.said)
        assertTrue(state.canStop)
        state = state.on(AssistEvent.Stopped("A person touched the screen"))
        assertFalse(state.canStop)
        assertEquals("A person touched the screen", state.stopReason)
    }
}
