package com.agenthub.android.device

import android.app.KeyguardManager
import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import android.os.SystemClock
import androidx.core.app.NotificationCompat
import com.agenthub.android.R
import com.agenthub.android.app
import com.agenthub.kit.control.PersonAnswer
import com.agenthub.kit.control.Prompts
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

/**
 * Asks the person on this phone whether an agent may go on, and waits (on a core worker thread). Over other apps
 * when the control service runs, otherwise as a high-priority notification with Allow and Refuse. Refusing is the
 * default: no answer within 2 minutes, a dismissed prompt, a locked screen, or the call being withdrawn.
 */
object AgentPrompts {
    private var pending: Pending? = null

    private class Pending(val answer: PersonAnswer, val latch: CountDownLatch = CountDownLatch(1))

    /** While it asks, nothing is injected on the phone (Gates.injection), so no agent or viewer can answer. */
    fun ask(context: Context, content: PromptContent, cancelled: () -> Boolean): Boolean = Gates.injection.asking { askNow(context, content, cancelled) }

    private fun askNow(context: Context, content: PromptContent, cancelled: () -> Boolean): Boolean {
        if (context.getSystemService(KeyguardManager::class.java).isKeyguardLocked) return false
        val request = synchronized(this) { Pending(PersonAnswer(SystemClock.uptimeMillis())).also { pending = it } }
        val service = ControlService.instance
        if (service != null) service.askOverlay(content) { allowed -> answer(request, allowed) } else notify(context, content)
        try {
            while (request.answer.tick(SystemClock.uptimeMillis()) == PersonAnswer.Outcome.Pending && !cancelled()) {
                request.latch.await(POLL_MS, TimeUnit.MILLISECONDS)
            }
        } finally {
            synchronized(this) { if (pending === request) pending = null }
            service?.closePrompt()
            Notifications.cancel(context, Notifications.ID_PROMPT)
        }
        return request.answer.outcome == PersonAnswer.Outcome.Allowed && !cancelled()
    }

    /** From the overlay or a notification button: true Allow, false Refuse, null closed. */
    fun answerCurrent(allowed: Boolean?) {
        synchronized(this) { pending }?.let { answer(it, allowed) }
    }

    private fun answer(request: Pending, allowed: Boolean?) {
        when (allowed) {
            true -> request.answer.allow(SystemClock.uptimeMillis())
            false -> request.answer.refuse()
            null -> request.answer.dismissed()
        }
        request.latch.countDown()
    }

    private fun notify(context: Context, content: PromptContent) {
        val text = content.sections.joinToString("\n") { (heading, body) -> "$heading: $body" }
        val notification = NotificationCompat.Builder(context, Notifications.CHANNEL_PROMPTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(content.title)
            .setContentText(text)
            .setStyle(NotificationCompat.BigTextStyle().bigText("$text\n\n${content.footnote}"))
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setCategory(NotificationCompat.CATEGORY_ALARM)
            .setVisibility(NotificationCompat.VISIBILITY_PRIVATE)
            .setTimeoutAfter(PersonAnswer.TIMEOUT_MS)
            .setDeleteIntent(PromptAnswerReceiver.intent(context, PromptAnswerReceiver.ACTION_DISMISS))
            .addAction(0, Prompts.REFUSE, PromptAnswerReceiver.intent(context, PromptAnswerReceiver.ACTION_REFUSE))
            .addAction(0, Prompts.ALLOW, PromptAnswerReceiver.intent(context, PromptAnswerReceiver.ACTION_ALLOW))
            .build()
        Notifications.notify(context, Notifications.ID_PROMPT, notification)
    }

    private const val POLL_MS = 250L
}

/** Notification buttons: answers to a prompt, and Stop for everything using this phone. */
class PromptAnswerReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        when (intent.action) {
            ACTION_ALLOW -> AgentPrompts.answerCurrent(true)
            ACTION_REFUSE -> AgentPrompts.answerCurrent(false)
            ACTION_DISMISS -> AgentPrompts.answerCurrent(null)
            ACTION_STOP_ALL -> stopAll(context)
        }
        if (intent.action != ACTION_STOP_ALL) Notifications.cancel(context, Notifications.ID_PROMPT)
    }

    companion object {
        const val ACTION_ALLOW = "com.agenthub.android.ALLOW"
        const val ACTION_REFUSE = "com.agenthub.android.REFUSE"
        const val ACTION_DISMISS = "com.agenthub.android.DISMISS"
        const val ACTION_STOP_ALL = "com.agenthub.android.STOP_ALL"

        fun intent(context: Context, action: String): PendingIntent = PendingIntent.getBroadcast(
            context, action.hashCode(), Intent(context, PromptAnswerReceiver::class.java).setAction(action),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        fun stopAllIntent(context: Context) = intent(context, ACTION_STOP_ALL)

        /**
         * Ends every session in which another device or an agent uses this phone, and any question it is asking.
         * Agents' calls are withdrawn through the core (which also tells the server, so their approval ends too).
         */
        fun stopAll(context: Context) {
            AgentPrompts.answerCurrent(false)
            val core = context.app.connection.core.value ?: return
            core.stopAgents()
            for (session in core.hostedSessions()) core.endHostedSession(session.id)
        }
    }
}
