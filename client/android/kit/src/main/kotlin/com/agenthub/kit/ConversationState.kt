package com.agenthub.kit

import com.agenthub.kit.model.Block
import com.agenthub.kit.model.Part
import com.agenthub.kit.model.Response
import com.agenthub.kit.model.Status
import com.agenthub.kit.model.Turn
import com.agenthub.kit.model.TurnPage

/**
 * The turns of one open conversation and the rows the chat list shows for them. Every change returns a new state;
 * rows are worked out again only for what changed, so a streaming answer costs one turn's rows per update.
 */
class ConversationState private constructor(
    val conversationId: String,
    /** Oldest first. */
    val turns: List<Turn>,
    val hasEarlier: Boolean,
    private val rowsByTurn: Map<String, List<ChatRow>>,
    /** Something came from the server already (a page or a turn), which is never older than the local store. */
    private val hasServerData: Boolean,
) {
    val rows: List<ChatRow> by lazy {
        buildList {
            if (hasEarlier) add(ChatRow(ChatRowId.Earlier, 0))
            for (turn in turns) addAll(rowsByTurn.getValue(turn.id))
        }
    }

    val isAnswering: Boolean get() = turns.lastOrNull()?.status?.isFinished == false

    /** The newest page from the server; it replaces the newest turns, keeping older ones. */
    fun withNewest(page: TurnPage): ConversationState = newest(page, fromServer = true)

    /**
     * The newest page from the local store, shown until the server answers. The core reads the server while the
     * store's page is on its way, so the server's page may come first; the store's then changes nothing.
     */
    fun withStored(page: TurnPage): ConversationState = if (hasServerData) this else newest(page, fromServer = false)

    private fun newest(page: TurnPage, fromServer: Boolean): ConversationState {
        val firstNew = page.turns.firstOrNull() ?: return rebuilt(emptyList(), hasEarlier = false, fromServer = fromServer)
        val newIds = page.turns.mapTo(HashSet()) { it.id }
        val kept = turns.takeWhile { it.createdAtMs < firstNew.createdAtMs && it.id !in newIds }
        return rebuilt(kept + page.turns, hasEarlier = if (kept.isEmpty()) page.hasMore else hasEarlier, fromServer = fromServer)
    }

    /** An older page, put in front. */
    fun withEarlier(page: TurnPage): ConversationState {
        val known = turns.mapTo(HashSet()) { it.id }
        return rebuilt(page.turns.filterNot { it.id in known } + turns, hasEarlier = page.hasMore)
    }

    /** One turn changed or arrived; only its rows (and the previous newest turn's question card) are redone. */
    fun withTurn(turn: Turn): ConversationState {
        if (turn.conversationId != conversationId) return this
        val index = turns.indexOfFirst { it.id == turn.id }
        val updated = if (index >= 0) turns.toMutableList().also { it[index] = turn } else turns + turn
        return rebuilt(updated, hasEarlier, onlyTurns = setOfNotNull(turn.id, turns.lastOrNull()?.id), fromServer = true)
    }

    fun turn(id: String): Turn? = turns.firstOrNull { it.id == id }

    fun response(turnId: String, responseId: String): Response? = turn(turnId)?.responses?.firstOrNull { it.id == responseId }

    fun block(id: ChatRowId.Block): Block? =
        (response(id.turn, id.response)?.parts?.firstOrNull { it.id == id.part } as? Part.Text)?.blocks?.getOrNull(id.block.toInt())

    /** Only the newest finished turn's question can still be answered (README, "Agent questions"). */
    fun isQuestionInteractive(turnId: String): Boolean = turns.lastOrNull()?.let { it.id == turnId && it.status.isFinished } == true

    private fun rebuilt(
        newTurns: List<Turn>,
        hasEarlier: Boolean,
        onlyTurns: Set<String>? = null,
        fromServer: Boolean = false,
    ): ConversationState {
        val latestId = newTurns.lastOrNull()?.id
        val rows = newTurns.associate { turn ->
            val reuse = onlyTurns != null && turn.id !in onlyTurns
            turn.id to (if (reuse) rowsByTurn[turn.id] else null).orEmpty().ifEmpty {
                ChatTimeline.rows(listOf(timelineTurn(turn, turn.id == latestId)), hasEarlier = false)
            }
        }
        return ConversationState(conversationId, newTurns, hasEarlier, rows, hasServerData || fromServer)
    }

    companion object {
        fun empty(conversationId: String) = ConversationState(conversationId, emptyList(), false, emptyMap(), hasServerData = false)

        fun timelineTurn(turn: Turn, isLatest: Boolean): TimelineTurn {
            val interactive = isLatest && turn.status.isFinished
            return TimelineTurn(
                id = turn.id,
                promptVersion = (turn.prompt to turn.attachments).hashCode(),
                isFinished = turn.status.isFinished,
                responses = turn.responses.map { timelineResponse(it, interactive) },
                filesVersion = turn.files.takeIf { it.isNotEmpty() }?.hashCode(),
            )
        }

        private fun timelineResponse(response: Response, questionInteractive: Boolean) = TimelineResponse(
            id = response.id,
            headerVersion = listOf(response.label, response.model, response.status, response.finishedAtMs).hashCode(),
            parts = response.parts.map { timelinePart(it, questionInteractive) },
            questionVersion = null,
            footerVersion = footerVersion(response),
        )

        /** A question card is one of the answer's blocks; whether it can still be answered is part of its version. */
        private fun timelinePart(part: Part, questionInteractive: Boolean): TimelinePart = when (part) {
            is Part.Text -> TimelinePart(part.id, TimelinePart.Content.Text(part.blocks.mapIndexed { index, block ->
                val interactive = if (block is Block.Question && questionInteractive) 1 else 0
                TimelineBlock(index.toLong(), block.hashCode() * 2 + interactive)
            }))
            else -> TimelinePart(part.id, TimelinePart.Content.Tool(part.hashCode()))
        }

        /** Below an answer: its error, or the stop button while it runs. */
        private fun footerVersion(response: Response): Int? = when {
            response.error != null -> response.error.hashCode()
            !response.status.isFinished -> Status.Running.hashCode()
            else -> null
        }
    }
}
