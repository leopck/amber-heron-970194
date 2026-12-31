package com.agenthub.android.core

import android.content.Context
import com.agenthub.core.CoreException as HubError
import com.agenthub.core.HubAccount
import com.agenthub.core.HubAccountChoice
import com.agenthub.core.HubAssistEvent
import com.agenthub.core.HubAttachment
import com.agenthub.core.HubClient
import com.agenthub.core.HubConfig
import com.agenthub.core.HubConnectionState
import com.agenthub.core.HubConversation
import com.agenthub.core.HubDevice
import com.agenthub.core.HubDeviceInfo
import com.agenthub.core.HubEvent
import com.agenthub.core.HubEventListener
import com.agenthub.core.HubNotification
import com.agenthub.core.HubNotificationStatus
import com.agenthub.core.HubPart
import com.agenthub.core.HubPartKind
import com.agenthub.core.HubPlatform
import com.agenthub.core.HubProgress
import com.agenthub.core.HubProject
import com.agenthub.core.HubPush
import com.agenthub.core.HubRemoteScreen
import com.agenthub.core.HubSecretStore
import com.agenthub.core.HubSessionInfo
import com.agenthub.core.HubSessionKind
import com.agenthub.core.HubStatus
import com.agenthub.core.HubTurn
import com.agenthub.core.HubTurnChange
import com.agenthub.core.HubTurnPage
import com.agenthub.core.HubUser
import com.agenthub.kit.CloudflareChallengeException
import com.agenthub.kit.CoreApi
import com.agenthub.kit.CoreEvent
import com.agenthub.kit.CoreException
import com.agenthub.kit.DecodedImage
import com.agenthub.kit.PhoneHost
import com.agenthub.kit.PixelSize
import com.agenthub.kit.RemoteInput
import com.agenthub.kit.RemoteScreen
import com.agenthub.kit.ScreenPatch
import com.agenthub.kit.ServerAddress
import com.agenthub.kit.NoAnswerException
import com.agenthub.kit.TimedOutException
import com.agenthub.kit.WebCookie
import com.agenthub.kit.model.Account
import com.agenthub.kit.model.AssistEvent
import com.agenthub.kit.model.Attachment
import com.agenthub.kit.model.Block
import com.agenthub.kit.model.Capability
import com.agenthub.kit.model.ConnectionState
import com.agenthub.kit.model.Conversation
import com.agenthub.kit.model.Device
import com.agenthub.kit.model.Meta
import com.agenthub.kit.model.Notification
import com.agenthub.kit.model.Part
import com.agenthub.kit.model.PartRef
import com.agenthub.kit.model.Platform
import com.agenthub.kit.model.Project
import com.agenthub.kit.model.Response
import com.agenthub.kit.model.Role
import com.agenthub.kit.model.SearchHit
import com.agenthub.kit.model.SessionInfo
import com.agenthub.kit.model.SessionKind
import com.agenthub.kit.model.Status
import com.agenthub.kit.model.Turn
import com.agenthub.kit.model.TurnChange
import com.agenthub.kit.model.TurnPage
import com.agenthub.kit.model.User
import java.io.File
import java.util.concurrent.CompletableFuture
import java.util.concurrent.ConcurrentHashMap
import java.util.concurrent.ExecutorService
import java.util.concurrent.Executors

/**
 * The core's HubClient (UniFFI bindings, package com.agenthub.core) behind kit's [CoreApi]. Events are turned into
 * kit values on one thread of their own, in order, never on the core's threads (which must not call back in).
 * Markdown rows stay in the core; a text part's blocks are asked for only from the first block that changed.
 */
class CoreBridge private constructor(
    private val client: HubClient,
    private val events: ExecutorService,
    private val onEvent: (CoreEvent) -> Unit,
) : CoreApi, AutoCloseable {
    /** Blocks of each text part seen, by "turn/response/part". */
    private val blocks = ConcurrentHashMap<String, List<Block>>()

    override fun isSignedIn(): Boolean = client.isSignedIn()
    override suspend fun login(username: String, password: String): User = call { client.login(username, password).toKit() }
    override suspend fun logout() = call { client.logout() }
    override suspend fun meta(): Meta = call {
        client.meta().let { m ->
            Meta(m.needsSetup, m.user?.toKit(), m.accounts.map { it.toKit() }, m.siteName, m.house, m.unreadNotifications.toInt())
        }
    }
    override suspend fun projects(): List<Project> = call { client.projects().map { it.toKit() } }
    override suspend fun createProject(name: String): Project = call { client.createProject(name).toKit() }
    override suspend fun conversations(projectId: String): List<Conversation> = call { client.conversations(projectId).map { it.toKit() } }
    override suspend fun createConversation(projectId: String): Conversation = call { client.createConversation(projectId, null).toKit() }
    override suspend fun openConversation(conversationId: String): TurnPage = call { client.openConversation(conversationId).toKit() }
    override suspend fun earlierTurns(conversationId: String, beforeTurnId: String): TurnPage =
        call { client.earlierTurns(conversationId, beforeTurnId).toKit() }
    override suspend fun send(conversationId: String, prompt: String, accounts: List<Account>, attachmentIds: List<String>): Turn =
        call {
            val choices = accounts.map { HubAccountChoice(account = it.id, model = null, effort = null) }
            client.send(conversationId, prompt, choices, attachmentIds).toKit(TurnChange.Replaced)
        }
    override suspend fun cancel(turnId: String) = call { client.cancel(turnId) }
    override suspend fun fullPart(turnId: String, partId: String): Part = call { client.fullPart(turnId, partId).toKit(turnId, "", blocksFrom = null) }
    override suspend fun upload(conversationId: String, path: String, progress: (sentBytes: Long) -> Unit): Attachment = call {
        client.upload(conversationId, path, object : HubProgress {
            override fun onProgress(sentBytes: ULong) = progress(sentBytes.toLong())
        }).toKit()
    }
    override suspend fun image(url: String, maxPx: Int): DecodedImage =
        call { client.image(url, maxPx.toUInt()).let { DecodedImage(it.width.toInt(), it.height.toInt(), it.rgba) } }
    override suspend fun markRead(notificationId: String) = call { client.readNotification(notificationId) }
    override fun refreshNotifications() = sync { client.refreshNotifications() }
    override fun setPowerSaving(saving: Boolean) = sync { client.setPowerSaving(saving) }
    override suspend fun search(query: String): List<SearchHit> = call {
        client.search(query).map { SearchHit(it.conversationId, it.title, it.projectId, it.projectName, it.color, it.updatedAt) }
    }
    override suspend fun devices(): List<Device> = call { client.devices().map { it.toKit() } }
    override fun setDevice(allowControl: Boolean, allowAgents: Boolean) = client.setDevice(allowControl, allowAgents)
    override fun endHostedSession(session: Long) = client.endHostedSession(session.toUInt())
    override fun stopAgents() = client.stopAgents()
    override fun setHostingBlocked(reason: String?) = client.setHostingBlocked(reason)
    override fun serverAllowsDeviceControl(): Boolean = client.serverAllowsDeviceControl()
    override fun hostedSessions(): List<SessionInfo> = client.hostedSessions().map { it.toKit() }
    override suspend fun openDevice(deviceId: String, control: Boolean): RemoteScreen = call { RemoteScreenBridge(client.openDevice(deviceId, control)) }
    override suspend fun assistStart(deviceId: String, text: String): String = call { client.assistStart(deviceId, null, null, text) }
    override fun assistSay(assistId: String, text: String) = sync { client.assistSay(assistId, text) }
    override fun assistStop(assistId: String) = sync { client.assistStop(assistId) }
    override fun houseUrl(): String = sync { client.houseUrl() }
    override fun webCookies(): List<WebCookie> =
        client.webCookies().map { WebCookie(it.name, it.value, it.domain, it.path, it.secure, it.httpOnly) }
    override suspend fun setAccessCookie(cookie: String) = call { client.setAccessCookie(cookie) }
    override suspend fun setAppKey(key: String?) = call { client.setAppKey(key) }
    override fun hasAppKey(): Boolean = client.hasAppKey()

    fun setDeviceConnection(enabled: Boolean) = client.setDeviceConnection(enabled)

    override fun close() {
        client.setHost(null)
        client.close()
        events.shutdown()
    }

    private suspend fun <T> call(block: suspend () -> T): T = try {
        block()
    } catch (e: HubError) {
        throw e.toKit()
    }

    private fun <T> sync(block: () -> T): T = try {
        block()
    } catch (e: HubError) {
        throw e.toKit()
    }

    // ------------------------------------------------------------ events

    private fun deliver(event: HubEvent) {
        val kit: CoreEvent = when (event) {
            is HubEvent.Connection -> CoreEvent.Connection(event.state.toKit())
            is HubEvent.Conversation -> CoreEvent.ConversationNewest(event.id, event.page.toKit())
            is HubEvent.Turn -> {
                val change = event.change.toKit()
                CoreEvent.TurnChanged(event.conversation, event.turn.toKit(change, event.change), change)
            }
            is HubEvent.Notification -> CoreEvent.NotificationArrived(event.notification.toKit())
            is HubEvent.Devices -> CoreEvent.DevicesChanged(event.devices.map { it.toKit() })
            is HubEvent.ScreenChanged -> CoreEvent.Picture(event.session.toLong())
            is HubEvent.ScreenResized -> CoreEvent.ScreenResized(event.session.toLong(), PixelSize(event.size.width.toInt(), event.size.height.toInt()))
            is HubEvent.SessionClosed -> CoreEvent.SessionClosed(event.session.toLong(), event.reason)
            is HubEvent.Hosting -> CoreEvent.Hosting(event.sessions.map { it.toKit() })
            is HubEvent.Assist -> CoreEvent.Assist(event.assist, event.event.toKit())
            HubEvent.SignedOut -> CoreEvent.SignedOut
            // More history was stored; the chat pages through earlierTurns, which reads it, so nothing to tell.
            is HubEvent.IndexGrew -> return
        }
        onEvent(kit)
    }

    // ------------------------------------------------------------ turns and their Markdown rows

    private fun HubTurnPage.toKit() = TurnPage(turns.map { it.toKit(TurnChange.Replaced) }, hasMore, revision.toLong())

    /** `hubChange` names the first changed block of each part, so only those rows are asked for again. */
    private fun HubTurn.toKit(change: TurnChange, hubChange: HubTurnChange? = null): Turn {
        val firstChanged = (hubChange as? HubTurnChange.Parts)?.parts?.associate { "${it.response}/${it.part}" to it.firstChangedBlock.toInt() }
        return Turn(
            id = id,
            conversationId = conversationId,
            prompt = prompt,
            status = status.toKit(),
            createdAtMs = createdAt,
            attachments = attachments.map { it.toKit() },
            files = files.map { it.path },
            responses = responses.map { r ->
                Response(
                    r.id, r.kind, r.accountId, r.provider, r.label, r.model, r.status.toKit(),
                    r.parts.map { p ->
                        val from = when (change) {
                            is TurnChange.Parts -> firstChanged?.get("${r.id}/${p.id}") ?: p.blockCount.toInt()
                            else -> 0
                        }
                        p.toKit(id, r.id, blocksFrom = from)
                    },
                    r.error, r.startedAt, r.finishedAt,
                )
            },
            revision = revision.toLong(),
        )
    }

    /** `blocksFrom`: the first block to ask the core for (null: none, for a part fetched on its own). */
    private fun HubPart.toKit(turnId: String, responseId: String, blocksFrom: Int?): Part = when (kind) {
        HubPartKind.TEXT -> Part.Text(id, text, if (blocksFrom == null) emptyList() else textBlocks(turnId, responseId, this, blocksFrom))
        HubPartKind.THINKING -> Part.Thinking(id, text)
        HubPartKind.TOOL -> Part.Tool(id, toolName, toolInput, text, toolStatus?.toKit() ?: Status.Done, truncated)
        HubPartKind.OTHER -> Part.Other(id, "other", text)
    }

    private fun textBlocks(turnId: String, responseId: String, part: HubPart, from: Int): List<Block> {
        val key = "$turnId/$responseId/${part.id}"
        val known = blocks[key].orEmpty()
        val count = part.blockCount.toInt()
        val start = if (known.size >= from) from else 0
        if (start >= count && known.size == count) return known
        val fresh = client.blocks(turnId, responseId, part.id, start.toUInt()).map { Markdown.toKit(it.block) }
        val merged = known.take(start) + fresh
        blocks[key] = merged
        return merged
    }

    companion object {
        fun create(
            context: Context,
            server: ServerAddress,
            device: DeviceDescription,
            secrets: KeystoreSecretStore,
            host: PhoneHost,
            onEvent: (CoreEvent) -> Unit,
        ): CoreBridge {
            val dataDir = File(context.noBackupFilesDir, "core").apply { mkdirs() }
            val events = Executors.newSingleThreadExecutor { Thread(it, "core-events") }
            val bridge = CompletableFuture<CoreBridge>()
            val listener = object : HubEventListener {
                override fun onEvent(event: HubEvent) {
                    events.execute { bridge.get().deliver(event) }
                }
            }
            val config = HubConfig(
                server = server.origin,
                dataDir = dataDir.path,
                device = HubDeviceInfo(
                    id = device.id, name = device.name, platform = HubPlatform.ANDROID, screen = true, input = true, elements = true,
                    allowControl = device.allowControl, allowAgents = device.allowAgents, push = HubPush.Keep,
                ),
            )
            val client = HubClient(config, listener, SecretStoreAdapter(secrets))
            val created = CoreBridge(client, events, onEvent)
            bridge.complete(created)
            client.setHost(HostBridge(host))
            return created
        }
    }
}

private class SecretStoreAdapter(private val store: KeystoreSecretStore) : HubSecretStore {
    override fun get(key: String): String? = guarded { store.get(key) }
    override fun set(key: String, value: String) = guarded { store.set(key, value) }
    override fun delete(key: String) = guarded { store.delete(key) }

    private fun <T> guarded(block: () -> T): T = try {
        block()
    } catch (e: SecretStoreException) {
        throw HubError.Failed(e.message ?: "The Android Keystore failed")
    }
}

private class RemoteScreenBridge(private val remote: HubRemoteScreen) : RemoteScreen {
    override val session: Long = remote.session().toLong()
    override val screen: PixelSize = remote.size().let { PixelSize(it.width.toInt(), it.height.toInt()) }
    override val control: Boolean = remote.control()

    override fun takeChanges(): List<ScreenPatch> =
        remote.takeChanges().map { ScreenPatch(it.x.toInt(), it.y.toInt(), it.width.toInt(), it.height.toInt(), it.bgra) }

    override fun presented() = remote.presented()
    override fun input(events: List<RemoteInput>) = remote.input(events.map { HostBridge.toHub(it) })
    override fun close() {
        remote.end()
        remote.close()
    }
}

// ------------------------------------------------------------ plain conversions

private fun HubUser.toKit() = User(id, username, displayName, if (admin) Role.Admin else Role.Member, timezone, mustChangePassword)
private fun HubAccount.toKit() = Account(id, provider, label, model, models.map { it.id })
private fun HubProject.toKit() = Project(id, name, description, color, updatedAt, conversationCount.toInt())
private fun HubConversation.toKit() = Conversation(id, projectId, title, createdAt, updatedAt, turnCount?.toInt(), lastPrompt)
private fun HubAttachment.toKit() = Attachment(id, name, size.toLong(), url, previewUrl)
private fun HubNotification.toKit() =
    Notification(id, kind, title, body, projectId, conversationId, turnId, read = status != HubNotificationStatus.Unread, createdAt, revision.toLong())
private fun HubSessionInfo.toKit() = SessionInfo(id.toLong(), from, when (kind) {
    HubSessionKind.VIEW -> SessionKind.View
    HubSessionKind.CONTROL -> SessionKind.Control
    HubSessionKind.AGENT -> SessionKind.Agent
})

private fun HubDevice.toKit() = Device(
    id, name,
    when (platform) { "mac" -> Platform.Mac; "windows" -> Platform.Windows; "ios" -> Platform.Ios; "android" -> Platform.Android; else -> Platform.Other },
    listOfNotNull(Capability.Screen.takeIf { screen }, Capability.Input.takeIf { input }, Capability.Elements.takeIf { elements }),
    online, allowControl, allowAgents, lastSeen,
)

internal fun HubStatus.toKit(): Status = when (this) {
    HubStatus.Queued -> Status.Queued
    HubStatus.Running -> Status.Running
    HubStatus.Done -> Status.Done
    HubStatus.Error -> Status.Error
    HubStatus.Cancelled -> Status.Cancelled
    HubStatus.Interrupted -> Status.Interrupted
    is HubStatus.Other -> Status.Other(name)
}

private fun HubTurnChange.toKit(): TurnChange = when (this) {
    HubTurnChange.Replaced -> TurnChange.Replaced
    is HubTurnChange.Parts -> TurnChange.Parts(parts.map { PartRef(it.response, it.part) })
    is HubTurnChange.Finished -> TurnChange.Finished(status.toKit())
}

/** The core's error with its plain text (uniffi's `message` is "reason=…"), a Cloudflare check and no answer as their own kinds. */
private fun HubError.toKit(): CoreException = when (this) {
    is HubError.CloudflareChallenge -> CloudflareChallengeException(reason, appKeySent, this)
    is HubError.SignedOut -> CoreException(reason, this)
    is HubError.NeedsAccessLogin -> CoreException(reason, this)
    is HubError.Failed -> CoreException(reason, this)
    is HubError.Unreachable -> NoAnswerException(reason, this)
    is HubError.TimedOut -> TimedOutException(reason, this)
}

private fun HubConnectionState.toKit(): ConnectionState = when (this) {
    HubConnectionState.Connecting -> ConnectionState.Connecting
    HubConnectionState.Online -> ConnectionState.Online
    is HubConnectionState.Offline -> ConnectionState.Offline(reason)
    is HubConnectionState.NeedsAccessLogin -> ConnectionState.NeedsAccessLogin(url)
    is HubConnectionState.CloudflareChallenge -> ConnectionState.CloudflareChallenge(appKeySent)
    HubConnectionState.Replaced -> ConnectionState.Replaced
    is HubConnectionState.Refused -> ConnectionState.Refused(reason)
    is HubConnectionState.Unavailable -> ConnectionState.Unavailable(reason)
    HubConnectionState.Disabled -> ConnectionState.Disabled
}

private fun HubAssistEvent.toKit(): AssistEvent = when (this) {
    is HubAssistEvent.Started -> AssistEvent.Started(account, model)
    is HubAssistEvent.Delta -> AssistEvent.Delta(text)
    is HubAssistEvent.Action -> AssistEvent.Action(tool, input)
    is HubAssistEvent.Idle -> AssistEvent.Idle(error)
    is HubAssistEvent.Error -> AssistEvent.Error(message)
    is HubAssistEvent.Stopped -> AssistEvent.Stopped(reason)
}
