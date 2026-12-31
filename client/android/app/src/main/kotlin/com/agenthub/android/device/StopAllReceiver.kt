package com.agenthub.android.device

import android.app.PendingIntent
import android.content.BroadcastReceiver
import android.content.Context
import android.content.Intent
import com.agenthub.android.app

/** The Stop button of the indicator notification: ends everything that uses this phone. */
class StopAllReceiver : BroadcastReceiver() {
    override fun onReceive(context: Context, intent: Intent) {
        if (intent.action == ACTION_STOP_ALL) stopAll(context)
    }

    companion object {
        private const val ACTION_STOP_ALL = "com.agenthub.android.STOP_ALL"

        fun stopAllIntent(context: Context): PendingIntent = PendingIntent.getBroadcast(
            context, 0, Intent(context, StopAllReceiver::class.java).setAction(ACTION_STOP_ALL),
            PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT,
        )

        /**
         * Ends every session in which another device or an agent uses this phone, and any question it is asking.
         * Agents' calls are withdrawn through the core (which also tells the server, so their approval ends too).
         */
        fun stopAll(context: Context) {
            AgentPrompts.refuseCurrent()
            val core = context.app.connection.core.value ?: return
            core.stopAgents()
            for (session in core.hostedSessions()) core.endHostedSession(session.id)
        }
    }
}
