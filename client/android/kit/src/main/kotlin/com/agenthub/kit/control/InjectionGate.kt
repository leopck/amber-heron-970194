package com.agenthub.kit.control

import java.util.concurrent.atomic.AtomicInteger
import java.util.concurrent.locks.ReentrantLock
import kotlin.concurrent.withLock

class InjectionRefusedException(message: String) : Exception(message)

/**
 * Keeps agents and viewers from answering the phone's own questions. Agent calls run one at a time, so no earlier
 * call's steps can run while a later call asks the person. While a question is open nothing is injected at all, a
 * viewer's input included. And nothing is ever injected into AgentHub's own windows (its app or its overlay).
 */
class InjectionGate {
    private val calls = ReentrantLock(true)
    private val questions = AtomicInteger(0)

    val isAsking: Boolean get() = questions.get() > 0

    fun <T> oneCallAtATime(call: () -> T): T = calls.withLock(call)

    /** Marks a question as open while `ask` runs. */
    fun <T> asking(ask: () -> T): T {
        questions.incrementAndGet()
        try {
            return ask()
        } finally {
            questions.decrementAndGet()
        }
    }

    /**
     * Throws when an injected step may not run now: a question is open, a touch lands on one of `ownWindows`, or the
     * focused field (for text and keys) is AgentHub's own.
     */
    fun check(touches: List<DisplayPoint>, ownWindows: List<PixelRect>, focusInOwnWindow: Boolean = false) {
        if (isAsking) throw InjectionRefusedException("A question is open on the phone; nothing is touched until the person answers it")
        if (focusInOwnWindow || touches.any { point -> ownWindows.any { point in it } }) {
            throw InjectionRefusedException("Agents and other devices cannot use AgentHub itself on this phone")
        }
    }
}
