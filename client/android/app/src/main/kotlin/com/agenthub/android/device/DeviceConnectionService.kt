package com.agenthub.android.device

import android.app.ForegroundServiceStartNotAllowedException
import android.app.Notification
import android.content.Context
import android.content.Intent
import android.content.pm.ServiceInfo
import android.media.projection.MediaProjection
import android.media.projection.MediaProjectionManager
import android.os.Build
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.ServiceCompat
import androidx.core.content.ContextCompat
import androidx.lifecycle.LifecycleService
import com.agenthub.android.R
import com.agenthub.android.app
import com.agenthub.kit.control.HostingIndicator

/**
 * Keeps the app, and with it the core's device connection, alive in the background: notifications arrive from the
 * owner's own server (no Google push), and the owner's other devices can reach this phone. Its notification says
 * plainly when this screen is seen or used, with a button that stops it.
 *
 * Type `specialUse`: a permanent connection fits no other type (`dataSync` is cut off after 6 hours a day since
 * Android 15). `mediaProjection` is added only while a screen-sharing session runs, after the person agreed.
 */
class DeviceConnectionService : LifecycleService() {
    /** A screen-sharing projection runs: the service is a `mediaProjection` service. Read on the main thread too. */
    @Volatile
    private var projecting = false

    override fun onCreate() {
        super.onCreate()
        instance = this
        enterForeground()
    }

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        super.onStartCommand(intent, flags, startId)
        enterForeground()
        return START_STICKY
    }

    override fun onDestroy() {
        instance = null
        super.onDestroy()
    }

    private fun enterForeground() {
        val notification = notification(app.connection.hosting.value)
        if (projecting) {
            try {
                ServiceCompat.startForeground(
                    this, Notifications.ID_CONNECTION, notification,
                    ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE or ServiceInfo.FOREGROUND_SERVICE_TYPE_MEDIA_PROJECTION,
                )
                return
            } catch (e: SecurityException) {
                // Android refuses the type once the projection is over; it can end (the person's own controls, the
                // screen locking) before ScreenCapture's onStop reaches endProjection.
                Log.i("AgentHub", "Screen sharing has ended; the connection stays without it: ${e.message}")
                projecting = false
            }
        }
        ServiceCompat.startForeground(this, Notifications.ID_CONNECTION, notification, ServiceInfo.FOREGROUND_SERVICE_TYPE_SPECIAL_USE)
    }

    private fun notification(hosting: HostingIndicator): Notification {
        val (channel, title) = when (hosting) {
            HostingIndicator.Nobody -> Notifications.CHANNEL_CONNECTION to "Connected to AgentHub"
            is HostingIndicator.Watched -> Notifications.CHANNEL_SHARING to "${hosting.by.joinToString()} can see this screen"
            is HostingIndicator.Controlled -> Notifications.CHANNEL_SHARING to "${hosting.by.joinToString()} is controlling this phone"
            is HostingIndicator.AgentWorking -> Notifications.CHANNEL_SHARING to "An agent is using this phone"
        }
        val builder = NotificationCompat.Builder(this, channel)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle(title)
            .setOngoing(true)
            .setGroup(Notifications.GROUP_CONNECTION)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .setContentIntent(Notifications.openApp(this, null, Notifications.ID_CONNECTION))
        if (hosting != HostingIndicator.Nobody) {
            // Public: Android hides private notification content on the lock screen and while the screen is shared,
            // and this one (who uses the phone, and Stop) is meant for exactly then.
            builder.setContentText("Touch the screen or tap Stop to end it.")
                .setVisibility(NotificationCompat.VISIBILITY_PUBLIC)
                .addAction(0, "Stop", StopAllReceiver.stopAllIntent(this))
        }
        return builder.build()
    }

    companion object {
        @Volatile
        private var instance: DeviceConnectionService? = null

        fun start(context: Context) {
            try {
                ContextCompat.startForegroundService(context, Intent(context, DeviceConnectionService::class.java))
            } catch (e: IllegalStateException) {
                // Started while the app is in the background (a restart by the system): it starts when the app is opened.
                if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S && e is ForegroundServiceStartNotAllowedException) {
                    Log.i("AgentHub", "Connection service waits for the app to be opened: ${e.message}")
                } else {
                    throw e
                }
            }
        }

        fun stop(context: Context) {
            context.stopService(Intent(context, DeviceConnectionService::class.java))
        }

        /** The notification follows who uses this phone. */
        fun update(context: Context) {
            instance?.let { service -> service.mainExecutor().execute { service.enterForeground() } }
                ?: if (context.app.connection.hosting.value != HostingIndicator.Nobody) start(context) else Unit
        }

        /** Turns a consent into a MediaProjection; the service is a `mediaProjection` service from then on. */
        fun beginProjection(context: Context, grant: ScreenShareGrant): MediaProjection {
            val service = instance ?: throw ScreenShareRefusedException("AgentHub's connection is not running; open the app")
            service.projecting = true
            service.enterForeground()
            return context.getSystemService(MediaProjectionManager::class.java).getMediaProjection(grant.resultCode, grant.data)
                ?: throw ScreenShareRefusedException("Android did not start screen sharing")
        }

        fun endProjection() {
            instance?.let { service ->
                service.projecting = false
                service.mainExecutor().execute { service.enterForeground() }
            }
        }

        private fun Context.mainExecutor() = ContextCompat.getMainExecutor(this)
    }
}
