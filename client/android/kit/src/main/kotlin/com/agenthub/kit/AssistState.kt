package com.agenthub.kit

import com.agenthub.kit.model.AssistEvent

/**
 * The live assistant as its overlay shows it: what the agent said, what it did last, and whether it is working (the
 * stop button stays visible the whole time it may act).
 */
data class AssistState(
    val phase: Phase = Phase.Starting,
    /** What the agent said for the current instruction; older text scrolls away. */
    val said: String = "",
    val lastAction: String? = null,
    val error: String? = null,
    val stopReason: String? = null,
) {
    enum class Phase { Starting, Working, Listening, Stopped }

    /** The stop button shows until the assistant has stopped. */
    val canStop: Boolean get() = phase != Phase.Stopped

    fun on(event: AssistEvent): AssistState = when (event) {
        is AssistEvent.Started -> copy(phase = Phase.Working)
        is AssistEvent.Delta -> copy(phase = Phase.Working, said = (said + event.text).takeLast(MAX_SAID_CHARS))
        is AssistEvent.Action -> copy(phase = Phase.Working, lastAction = event.tool)
        is AssistEvent.Idle -> copy(phase = Phase.Listening, error = event.error)
        is AssistEvent.Error -> copy(error = event.message)
        is AssistEvent.Stopped -> copy(phase = Phase.Stopped, stopReason = event.reason)
    }

    /** A new instruction starts a fresh text. */
    fun instructed(): AssistState = copy(phase = Phase.Working, said = "", lastAction = null, error = null)

    companion object {
        const val MAX_SAID_CHARS = 2000
    }
}
