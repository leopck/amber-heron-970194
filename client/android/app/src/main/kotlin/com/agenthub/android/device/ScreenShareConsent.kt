package com.agenthub.android.device

import android.app.Activity
import android.content.Context
import android.content.Intent
import android.media.projection.MediaProjectionManager
import android.os.Bundle
import androidx.activity.ComponentActivity
import androidx.activity.result.contract.ActivityResultContracts
import androidx.core.app.NotificationCompat
import com.agenthub.android.R
import java.util.concurrent.CountDownLatch
import java.util.concurrent.TimeUnit

class ScreenShareRefusedException(message: String) : Exception(message)

/** Android's consent to share the screen, asked for every session; the grant is used once. */
data class ScreenShareGrant(val resultCode: Int, val data: Intent)

/**
 * Asks the person for this session's screen-sharing consent and waits for the answer. Called on a core worker
 * thread. The system dialog opens directly while the control service runs (it may start activities); otherwise a
 * notification asks the person to tap it.
 */
object ScreenShareConsent {
    private const val TIMEOUT_S = 60L
    private const val NOTIFICATION_ID = 3

    private var pending: Pending? = null

    private class Pending(val latch: CountDownLatch = CountDownLatch(1), @Volatile var grant: ScreenShareGrant? = null)

    fun request(context: Context, viewer: String): ScreenShareGrant {
        val request = synchronized(this) { Pending().also { pending = it } }
        // No agent text may stand beside Android's dialog.
        ControlService.instance?.clearMarks()
        val intent = Intent(context, ScreenShareConsentActivity::class.java).addFlags(Intent.FLAG_ACTIVITY_NEW_TASK)
        if (!ControlService.startActivity(intent)) askByNotification(context, viewer, intent)
        val answered = request.latch.await(TIMEOUT_S, TimeUnit.SECONDS)
        Notifications.cancel(context, NOTIFICATION_ID)
        synchronized(this) { if (pending === request) pending = null }
        if (!answered) throw ScreenShareRefusedException("Nobody allowed screen sharing on the phone in time")
        return request.grant ?: throw ScreenShareRefusedException("Screen sharing was not allowed on the phone")
    }

    internal fun answer(grant: ScreenShareGrant?) {
        val request = synchronized(this) { pending } ?: return
        request.grant = grant
        request.latch.countDown()
    }

    private fun askByNotification(context: Context, viewer: String, intent: Intent) {
        val tap = android.app.PendingIntent.getActivity(
            context, NOTIFICATION_ID, intent, android.app.PendingIntent.FLAG_IMMUTABLE or android.app.PendingIntent.FLAG_UPDATE_CURRENT,
        )
        val notification = NotificationCompat.Builder(context, Notifications.CHANNEL_PROMPTS)
            .setSmallIcon(R.drawable.ic_notification)
            .setContentTitle("$viewer wants to see this screen")
            .setContentText("Tap to choose whether to share it. Nothing is shared otherwise.")
            .setCategory(NotificationCompat.CATEGORY_CALL)
            .setPriority(NotificationCompat.PRIORITY_HIGH)
            .setAutoCancel(true)
            .setTimeoutAfter(TimeUnit.SECONDS.toMillis(TIMEOUT_S))
            .setContentIntent(tap)
            .build()
        Notifications.notify(context, NOTIFICATION_ID, notification)
    }
}

/** Shows Android's own screen-sharing dialog and passes the answer on; nothing of its own is drawn. */
class ScreenShareConsentActivity : ComponentActivity() {
    private val ask = registerForActivityResult(ActivityResultContracts.StartActivityForResult()) { result ->
        val data = result.data
        ScreenShareConsent.answer(if (result.resultCode == Activity.RESULT_OK && data != null) ScreenShareGrant(result.resultCode, data) else null)
        finish()
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)
        if (savedInstanceState == null) ask.launch(getSystemService(MediaProjectionManager::class.java).createScreenCaptureIntent())
    }
}
