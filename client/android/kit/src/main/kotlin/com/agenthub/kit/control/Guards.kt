package com.agenthub.kit.control

import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.SessionKind

/**
 * Tells a person's touch from the phone's own injected gestures. The overlay sees every touch on the screen (as
 * "outside" touches); a touch while no injected gesture is running, or shortly after, is a person's, and stops the
 * agent and any remote control at once.
 */
class HumanTouchGuard(private val graceMs: Long = GRACE_MS) {
    private var injecting = 0
    private var lastInjectionEndMs = Long.MIN_VALUE / 2

    fun injectionStarted() {
        injecting++
    }

    fun injectionEnded(nowMs: Long) {
        injecting = (injecting - 1).coerceAtLeast(0)
        lastInjectionEndMs = nowMs
    }

    fun isPerson(touchAtMs: Long): Boolean = injecting == 0 && touchAtMs - lastInjectionEndMs > graceMs

    companion object {
        /** Injected touches reach the overlay a little after the gesture reports it finished. */
        const val GRACE_MS = 150L
    }
}

/**
 * When the screen has settled after an action: no picture changed for [QUIET_MS], or [MAX_MS] passed. The same rule
 * as the desktops (crates/device), so an agent's next step sees the result of the last one.
 */
class ScreenSettle(private val startMs: Long) {
    private var lastChangeMs = startMs

    fun changed(nowMs: Long) {
        lastChangeMs = nowMs
    }

    fun isSettled(nowMs: Long): Boolean = nowMs - lastChangeMs >= QUIET_MS || nowMs - startMs >= MAX_MS

    /** How long to wait before asking again. */
    fun waitMs(nowMs: Long): Long = minOf(QUIET_MS - (nowMs - lastChangeMs), MAX_MS - (nowMs - startMs)).coerceAtLeast(0)

    companion object {
        const val QUIET_MS = 80L
        const val MAX_MS = 1200L
    }
}

/** What the always-visible indicator says while someone uses this phone. */
sealed interface HostingIndicator {
    data object Nobody : HostingIndicator
    data class Watched(val by: List<String>) : HostingIndicator
    data class Controlled(val by: List<String>) : HostingIndicator
    data class AgentWorking(val by: List<String>) : HostingIndicator

    companion object {
        /** The strongest use wins: an agent over remote control over watching. */
        fun of(sessions: List<SessionInfo>): HostingIndicator {
            fun names(kind: SessionKind) = sessions.filter { it.kind == kind }.map { it.from }.distinct()
            return when {
                sessions.any { it.kind == SessionKind.Agent } -> AgentWorking(names(SessionKind.Agent))
                sessions.any { it.kind == SessionKind.Control } -> Controlled(names(SessionKind.Control))
                sessions.isNotEmpty() -> Watched(names(SessionKind.View))
                else -> Nobody
            }
        }
    }
}
