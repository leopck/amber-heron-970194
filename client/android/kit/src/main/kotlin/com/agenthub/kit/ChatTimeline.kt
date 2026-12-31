package com.agenthub.kit

/**
 * A conversation as the chat list shows it: one row per Markdown block, so a long answer is many small rows and
 * scrolling only ever lays out what is on screen. Rows keep their identity (their key in the lazy list) while their
 * content changes; `version` tells which rows need drawing again.
 */
sealed interface ChatRowId {
    data object Earlier : ChatRowId
    data class Prompt(val turn: String) : ChatRowId
    data class Header(val turn: String, val response: String) : ChatRowId
    data class Block(val turn: String, val response: String, val part: String, val block: Long) : ChatRowId
    data class Tool(val turn: String, val response: String, val part: String) : ChatRowId
    data class Question(val turn: String, val response: String) : ChatRowId
    data class Footer(val turn: String, val response: String) : ChatRowId
    data class Files(val turn: String) : ChatRowId
}

data class ChatRow(val id: ChatRowId, val version: Int)

/** What the timeline needs of a turn; the app fills it from the core's turn, with versions from the content. */
data class TimelineTurn(
    val id: String,
    val promptVersion: Int,
    val isFinished: Boolean,
    val responses: List<TimelineResponse>,
    /** Files the agents created or changed in this turn; null when there are none. */
    val filesVersion: Int?,
)

data class TimelineResponse(
    val id: String,
    /** Account, model and status. */
    val headerVersion: Int,
    val parts: List<TimelinePart>,
    val questionVersion: Int?,
    /** Error text or the stop button; null when there is nothing below the answer. */
    val footerVersion: Int?,
)

data class TimelinePart(val id: String, val content: Content) {
    sealed interface Content {
        data class Text(val blocks: List<TimelineBlock>) : Content
        data class Tool(val version: Int) : Content
    }
}

data class TimelineBlock(val id: Long, val version: Int)

object ChatTimeline {
    fun rows(turns: List<TimelineTurn>, hasEarlier: Boolean): List<ChatRow> {
        val rows = ArrayList<ChatRow>(turns.sumOf { estimateRows(it) } + 1)
        if (hasEarlier) rows.add(ChatRow(ChatRowId.Earlier, 0))
        turns.forEachIndexed { index, turn -> appendRows(turn, isLatest = index == turns.lastIndex, rows) }
        return rows
    }

    /**
     * Only the newest question can still be answered: a later message answers it, and older turns keep a read-only
     * copy (README, "Agent questions").
     */
    fun isQuestionInteractive(turn: TimelineTurn, isLatest: Boolean): Boolean = isLatest && turn.isFinished

    private fun estimateRows(turn: TimelineTurn): Int = 2 + turn.responses.sumOf { 3 + it.parts.size }

    private fun appendRows(turn: TimelineTurn, isLatest: Boolean, rows: MutableList<ChatRow>) {
        rows.add(ChatRow(ChatRowId.Prompt(turn.id), turn.promptVersion))
        for (response in turn.responses) appendRows(response, turn, isLatest, rows)
        turn.filesVersion?.let { rows.add(ChatRow(ChatRowId.Files(turn.id), it)) }
    }

    private fun appendRows(response: TimelineResponse, turn: TimelineTurn, isLatest: Boolean, rows: MutableList<ChatRow>) {
        rows.add(ChatRow(ChatRowId.Header(turn.id, response.id), response.headerVersion))
        for (part in response.parts) {
            when (val content = part.content) {
                is TimelinePart.Content.Text -> content.blocks.forEach { block ->
                    rows.add(ChatRow(ChatRowId.Block(turn.id, response.id, part.id, block.id), block.version))
                }
                is TimelinePart.Content.Tool -> rows.add(ChatRow(ChatRowId.Tool(turn.id, response.id, part.id), content.version))
            }
        }
        response.questionVersion?.let {
            val interactive = if (isQuestionInteractive(turn, isLatest)) 1 else 0
            rows.add(ChatRow(ChatRowId.Question(turn.id, response.id), it * 2 + interactive))
        }
        response.footerVersion?.let { rows.add(ChatRow(ChatRowId.Footer(turn.id, response.id), it)) }
    }
}

/**
 * Whether the list should keep following new text. It follows while the person is at the bottom and stops as soon
 * as they scroll up to read.
 */
object ScrollFollow {
    const val SLACK_PX = 48

    fun isAtBottom(remainingBelowPx: Int): Boolean = remainingBelowPx <= SLACK_PX
}
