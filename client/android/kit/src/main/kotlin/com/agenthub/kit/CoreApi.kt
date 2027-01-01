// What the app needs of crates/core's Client, in kit's plain types. The app's CoreBridge implements these over the
// UniFFI bindings; view models depend only on these, so their logic is tested with fakes.
package com.agenthub.kit

import com.agenthub.kit.control.Call
import com.agenthub.kit.model.Account
import com.agenthub.kit.model.AssistEvent
import com.agenthub.kit.model.Attachment
import com.agenthub.kit.model.ConnectionState
import com.agenthub.kit.model.Conversation
import com.agenthub.kit.model.Device
import com.agenthub.kit.model.Meta
import com.agenthub.kit.model.Notification
import com.agenthub.kit.model.Part
import com.agenthub.kit.model.Project
import com.agenthub.kit.model.SearchHit
import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.Turn
import com.agenthub.kit.model.TurnChange
import com.agenthub.kit.model.TurnPage
import com.agenthub.kit.model.User

/** What the core tells the app; delivered on the core's threads. */
sealed interface CoreEvent {
    data class Connection(val state: ConnectionState) : CoreEvent
    /** The server's newest turns, replacing what openConversation returned from the local store. */
    data class ConversationNewest(val conversationId: String, val page: TurnPage) : CoreEvent
    data class TurnChanged(val conversationId: String, val turn: Turn, val change: TurnChange) : CoreEvent
    data class NotificationArrived(val notification: Notification) : CoreEvent
    data class DevicesChanged(val devices: List<Device>) : CoreEvent
    /** A viewed screen has new pictures. */
    data class Picture(val session: Long) : CoreEvent
    data class ScreenResized(val session: Long, val screen: PixelSize) : CoreEvent
    data class SessionClosed(val session: Long, val reason: String) : CoreEvent
    /** Who uses this phone now. */
    data class Hosting(val sessions: List<SessionInfo>) : CoreEvent
    data class Assist(val assist: String, val event: AssistEvent) : CoreEvent
    data object SignedOut : CoreEvent
}

/** A failure the core reports, with a message a person can read. */
open class CoreException(message: String, cause: Throwable? = null) : Exception(message, cause)

/**
 * Cloudflare's browser check stands in front of the server and stops the app; the server's app key lets it through
 * ([CoreApi.setAppKey]). `appKeySent`: a key was sent and not accepted.
 */
class CloudflareChallengeException(message: String, val appKeySent: Boolean, cause: Throwable? = null) : CoreException(message, cause)

/** No answer came: the network is gone, or the connection died or stalled (the core's `Error::is_no_answer`). */
open class NoAnswerException(message: String, cause: Throwable? = null) : CoreException(message, cause)

/** The server did not answer within the core's limit (20 s for an ordinary request). */
class TimedOutException(message: String, cause: Throwable? = null) : NoAnswerException(message, cause)

/** What the person reads when Cloudflare's browser check stops the app; the core's wording (crates/core/src/error.rs). */
object CloudflareCheck {
    fun explanation(appKeySent: Boolean): String = if (appKeySent) {
        "Cloudflare still asks for a browser check although the app key was sent: the key is not the one in the " +
            "server's Cloudflare rule, or the check comes from a setting a rule cannot skip (Bot Fight Mode)"
    } else {
        "Cloudflare in front of this server asks for a browser check, which an app cannot pass. Enter this " +
            "server's app key (its Cloudflare rule lets requests with the key through)"
    }
}

/** A decoded picture at display size: premultiplied RGBA, rows packed. */
class DecodedImage(val width: Int, val height: Int, val rgba: ByteArray)

/** Another device's screen, viewed (and maybe controlled) from this phone. */
interface RemoteScreen {
    val session: Long
    val screen: PixelSize
    val control: Boolean

    /** The rectangles that changed since the last call, oldest first; empty when nothing did. */
    fun takeChanges(): List<ScreenPatch>
    /** The changes taken are on the screen now: the next picture may come (the viewer's `ack`). */
    fun presented()
    fun input(events: List<RemoteInput>)
    fun close()
}

/** A changed rectangle of a remote screen, in its pixels, as BGRA rows of `width * 4` bytes. */
class ScreenPatch(val x: Int, val y: Int, val width: Int, val height: Int, val bgra: ByteArray)

interface CoreApi {
    /** A saved login was restored or the person signed in. */
    fun isSignedIn(): Boolean
    suspend fun login(username: String, password: String): User
    suspend fun logout()
    suspend fun meta(): Meta
    suspend fun projects(): List<Project>
    suspend fun conversations(projectId: String): List<Conversation>
    suspend fun createConversation(projectId: String): Conversation
    /** The newest turns from the local store at once; the server's follow as [CoreEvent.ConversationNewest]. */
    suspend fun openConversation(conversationId: String): TurnPage
    suspend fun earlierTurns(conversationId: String, beforeTurnId: String): TurnPage
    suspend fun send(conversationId: String, prompt: String, accounts: List<Account>, attachmentIds: List<String>): Turn
    suspend fun cancel(turnId: String)
    suspend fun fullPart(turnId: String, partId: String): Part
    suspend fun upload(conversationId: String, path: String, progress: (sentBytes: Long) -> Unit): Attachment
    suspend fun createProject(name: String): Project
    suspend fun image(url: String, maxPx: Int): DecodedImage
    /** Reads notifications from the server now (the app came to the front). */
    fun refreshNotifications()
    /** Battery saver: without the device link the core reads notifications every 5 minutes instead of every minute. */
    fun setPowerSaving(saving: Boolean)
    suspend fun markRead(notificationId: String)
    suspend fun search(query: String): List<SearchHit>
    suspend fun devices(): List<Device>
    fun setDevice(allowControl: Boolean, allowAgents: Boolean)
    /** Ends one session in which another device or an agent uses this phone. */
    fun endHostedSession(session: Long)
    /**
     * A person stopped the agents: calls under way here end, and the server cancels its calls and refuses every run
     * approved on this phone for good (`agents.stop`).
     */
    fun stopAgents()
    /** While set, viewers and agents are refused with `reason` and those using the phone now are ended; null lifts it. */
    fun setHostingBlocked(reason: String?)
    fun hostedSessions(): List<SessionInfo>
    /** The server allows viewing, agents' calls and the assistant (DEVICE_CONTROL); false until it said so. */
    fun serverAllowsDeviceControl(): Boolean
    suspend fun openDevice(deviceId: String, control: Boolean): RemoteScreen
    suspend fun assistStart(deviceId: String, text: String): String
    fun assistSay(assistId: String, text: String)
    fun assistStop(assistId: String)
    /** The address of the House on this server. */
    fun houseUrl(): String
    /** Cookies the House web view needs (the login, and a Cloudflare Access cookie when there is one). */
    fun webCookies(): List<WebCookie>
    suspend fun setAccessCookie(cookie: String)
    /**
     * Keeps the server's app key (null forgets it), sent only to this server over https; requests and the device
     * link are tried again with it.
     */
    suspend fun setAppKey(key: String?)
    fun hasAppKey(): Boolean
}

data class WebCookie(val name: String, val value: String, val domain: String, val path: String, val secure: Boolean, val httpOnly: Boolean)

/** What this phone offers to its owner's other devices and agents; the core calls it on its worker threads. */
interface PhoneHost {
    fun screen(): PixelSize
    fun startCapture(sink: FrameSink)
    fun stopCapture()
    fun input(events: List<RemoteInput>)
    /** Blocking; `cancelled` turns true when the call is withdrawn. */
    fun call(call: Call, cancelled: () -> Boolean): CallAnswer
    fun sessionChanged(sessions: List<SessionInfo>)
}

/** Where captured frames go: BGRA rows of `stride` bytes. The newest frame wins; `bgra` may be reused afterwards. */
fun interface FrameSink {
    fun push(width: Int, height: Int, stride: Int, bgra: ByteArray)
}

/** An element: top left corner and size in pixels of the reported screen. */
data class AnswerElement(
    val id: Int,
    val role: String,
    val label: String?,
    val value: String?,
    val focused: Boolean,
    val x: Int,
    val y: Int,
    val w: Int,
    val h: Int,
)

/** A JPEG of the screen, its longest side at most the call's `edge`. */
class Picture(val width: Int, val height: Int, val jpeg: ByteArray)

sealed interface CallAnswer {
    /** The answer to look and act. */
    class Screen(
        val app: String?,
        val title: String?,
        val screen: PixelSize,
        val elements: List<AnswerElement>,
        val note: String?,
        val picture: Picture,
    ) : CallAnswer

    /** The answer to show. */
    data object Shown : CallAnswer

    /** The answer to approve. */
    data class Approval(val allowed: Boolean) : CallAnswer
}
