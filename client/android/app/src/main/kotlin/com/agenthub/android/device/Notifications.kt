package com.agenthub.android.device

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.os.Build
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.agenthub.android.R
import com.agenthub.android.ui.MainActivity
import com.agenthub.kit.model.Notification as HubNotification

object Notifications {
    const val CHANNEL_MESSAGES = "messages"
    const val CHANNEL_CONNECTION = "connection"
    const val CHANNEL_SHARING = "sharing"
    const val CHANNEL_PROMPTS = "prompts"

    const val ID_CONNECTION = 1
    /**
     * The connection notification's own group: Android bundles an app's ungrouped notifications into one collapsed
     * group, where its Stop button would not show.
     */
    const val GROUP_CONNECTION = "connection"

    /** The extra on MainActivity's intent: a website path such as `/p/<project>/c/<conversation>`. */
    const val EXTRA_PATH = "path"

    fun createChannels(context: Context) {
        val manager = context.getSystemService(NotificationManager::class.java)
        manager.createNotificationChannels(
            listOf(
                NotificationChannel(CHANNEL_MESSAGES, "Questions from agents", NotificationManager.IMPORTANCE_HIGH),
                NotificationChannel(CHANNEL_CONNECTION, "Connection to AgentHub", NotificationManager.IMPORTANCE_MIN).apply {
                    description = "Shown while AgentHub stays connected in the background. You may hide it."
                },
                NotificationChannel(CHANNEL_SHARING, "Screen shared or controlled", NotificationManager.IMPORTANCE_DEFAULT).apply {
                    description = "Shown the whole time another device or an agent sees or uses this phone."
                },
                NotificationChannel(CHANNEL_PROMPTS, "Agent permission requests", NotificationManager.IMPORTANCE_HIGH),
            ),
        )
    }

    fun canPost(context: Context): Boolean =
        NotificationManagerCompat.from(context).areNotificationsEnabled() &&
            (Build.VERSION.SDK_INT < Build.VERSION_CODES.TIRAMISU ||
                ContextCompat.checkSelfPermission(context, Manifest.permission.POST_NOTIFICATIONS) == PackageManager.PERMISSION_GRANTED)

    fun openApp(context: Context, path: String?, requestCode: Int): PendingIntent {
        val intent = Intent(context, MainActivity::class.java)
            .addFlags(Intent.FLAG_ACTIVITY_NEW_TASK or Intent.FLAG_ACTIVITY_CLEAR_TOP)
            .putExtra(EXTRA_PATH, path)
        return PendingIntent.getActivity(context, requestCode, intent, PendingIntent.FLAG_IMMUTABLE or PendingIntent.FLAG_UPDATE_CURRENT)
    }

    /** A notification from the server, leading to its conversation. */
    fun post(context: Context, notification: HubNotification) {
        if (!canPost(context)) return
        val path = if (notification.projectId != null && notification.conversationId != null) {
            "/p/${notification.projectId}/c/${notification.conversationId}"
        } else if (notification.kind == "house") "/house/" else "/"
        val shown = NotificationCompat.Builder(context, CHANNEL_MESSAGES)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(notification.title)
            .setContentText(notification.body)
            .setStyle(NotificationCompat.BigTextStyle().bigText(notification.body))
            .setCategory(NotificationCompat.CATEGORY_MESSAGE)
            .setAutoCancel(true)
            .setContentIntent(openApp(context, path, notification.id.hashCode()))
            .build()
        notify(context, notification.id.hashCode(), shown)
    }

    fun notify(context: Context, id: Int, notification: Notification) {
        if (!canPost(context)) return
        try {
            NotificationManagerCompat.from(context).notify(id, notification)
        } catch (e: SecurityException) {
            // The permission was withdrawn between the check and the call; nothing is shown, as the person chose.
            android.util.Log.i("AgentHub", "Notification not shown: ${e.message}")
        }
    }

    fun cancel(context: Context, id: Int) = NotificationManagerCompat.from(context).cancel(id)
}
