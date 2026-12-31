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
 *
 * Pages and turns reach it along several paths in any order (what a call returns, and events); each carries the core's
 * revision, and the higher one wins: an older page or turn never replaces a newer one.
 */
class ConversationState private constructor(
    val conversationId: String,
    /** Oldest first. */
    val turns: List<Turn>,
    val hasEarlier: Boolean,
    private val rowsByTurn: Map<String, List<ChatRow>>,
    /** The revision of the newest page shown so far. */
    private val pageRevision: Long,
) {
    val rows: List<ChatRow> by lazy {
        buildList {
            if (hasEarlier) add(ChatRow(ChatRowId.Earlier, 0))
            for (turn in turns) addAll(rowsByTurn.getValue(turn.id))
        }
    }

    val isAnswering: Boolean get() = turns.lastOrNull()?.status?.isFinished == false

    /**
     * The newest page (from the local store or the server): it replaces the newest turns, keeping older ones. A page
     * older than one already shown changes nothing; turns that are newer than the page (a live answer, a turn sent
     * after it was read) stay.
     */
    fun withNewest(page: TurnPage): ConversationState {
        if (page.revision < pageRevision) return this
        val shown = turns.associateBy { it.id }
        // The version already shown when that one is newer.
        val pageTurns = page.turns.map { turn -> shown[turn.id]?.takeIf { it.revision > turn.revision } ?: turn }
        val pageIds = pageTurns.mapTo(HashSet()) { it.id }
        val firstNew = pageTurns.firstOrNull()
        val older = if (firstNew == null) emptyList() else turns.takeWhile { it.createdAtMs < firstNew.createdAtMs && it.id !in pageIds }
        val later = turns.subList(older.size, turns.size).filter { it.id !in pageIds && it.revision > page.revision }
        return rebuilt(older + pageTurns + later, hasEarlier = if (older.isEmpty()) page.hasMore else hasEarlier, pageRevision = page.revision)
    }

    /** An older page, put in front. */
    fun withEarlier(page: TurnPage): ConversationState {
        val known = turns.mapTo(HashSet()) { it.id }
        return rebuilt(page.turns.filterNot { it.id in known } + turns, hasEarlier = page.hasMore)
    }

    /**
     * One turn changed or arrived; only its rows (and the previous newest turn's question card) are redone. A version
     * older than the one shown changes nothing.
     */
    fun withTurn(turn: Turn): ConversationState {
        if (turn.conversationId != conversationId) return this
        val index = turns.indexOfFirst { it.id == turn.id }
        if (index >= 0 && turns[index].revision > turn.revision) return this
        val updated = if (index >= 0) turns.toMutableList().also { it[index] = turn } else turns + turn
        return rebuilt(updated, hasEarlier, onlyTurns = setOfNotNull(turn.id, turns.lastOrNull()?.id))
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
        pageRevision: Long = this.pageRevision,
    ): ConversationState {
        val latestId = newTurns.lastOrNull()?.id
        val rows = newTurns.associate { turn ->
            val reuse = onlyTurns != null && turn.id !in onlyTurns
            turn.id to (if (reuse) rowsByTurn[turn.id] else null).orEmpty().ifEmpty {
                ChatTimeline.rows(listOf(timelineTurn(turn, turn.id == latestId)), hasEarlier = false)
            }
        }
        return ConversationState(conversationId, newTurns, hasEarlier, rows, pageRevision)
    }

    companion object {
        fun empty(conversationId: String) = ConversationState(conversationId, emptyList(), false, emptyMap(), pageRevision = 0)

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
