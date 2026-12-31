package com.agenthub.android.device

import android.app.KeyguardManager
import android.content.Context
import android.os.SystemClock
import com.agenthub.kit.control.PersonAnswer
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Asks the person on this phone whether an agent may go on, and waits (on a core worker thread), over other apps
 * through the control service. Refusing is the default: no control service (agents can do nothing then anyway, and a
 * notification's Allow could be pressed by any app with notification access), no answer within 2 minutes, a dismissed
 * prompt, the screen locked at any time while it waits, or the call being withdrawn.
 */
object AgentPrompts {
    private var pending: Pending? = null

    private class Pending(val answer: PersonAnswer, val latch: CountDownLatch = CountDownLatch(1))

    /** While it asks, nothing is injected on the phone (Gates.injection), so no agent or viewer can answer. */
    fun ask(context: Context, content: PromptContent, cancelled: () -> Boolean): Boolean = Gates.injection.asking { askNow(context, content, cancelled) }

    private fun askNow(context: Context, content: PromptContent, cancelled: () -> Boolean): Boolean {
        val service = ControlService.instance ?: return false
        val keyguard = context.getSystemService(KeyguardManager::class.java)
        if (keyguard.isKeyguardLocked) return false
        val request = synchronized(this) { Pending(PersonAnswer(SystemClock.uptimeMillis())).also { pending = it } }
        service.askOverlay(content) { allowed -> answer(request, allowed) }
        try {
            while (request.answer.tick(SystemClock.uptimeMillis(), keyguard.isKeyguardLocked) == PersonAnswer.Outcome.Pending && !cancelled()) {
                request.latch.await(POLL_MS, TimeUnit.MILLISECONDS)
            }
        } finally {
            synchronized(this) { if (pending === request) pending = null }
            service.closePrompt()
        }
        return request.answer.outcome == PersonAnswer.Outcome.Allowed && !cancelled()
    }

    /** Stop pressed: the open question, if any, is refused. */
    fun refuseCurrent() {
        synchronized(this) { pending }?.let { answer(it, false) }
    }

    private fun answer(request: Pending, allowed: Boolean?) {
        when (allowed) {
            true -> request.answer.allow(SystemClock.uptimeMillis())
            false -> request.answer.refuse()
            null -> request.answer.dismissed()
        }
        request.latch.countDown()
    }

    private const val POLL_MS = 250L
}
