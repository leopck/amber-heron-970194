// What the core tells about people, projects, conversations, turns and devices (crates/core/src/api.rs and
// event.rs), as plain Kotlin values. The app's CoreBridge fills them from the UniFFI bindings, so everything above it
// can be tested without the core.
package com.agenthub.kit.model

enum class Role { Admin, Member }

data class User(
    val id: String,
    val username: String,
    val displayName: String,
    val role: Role,
    val timezone: String,
    /** Signed in with a temporary password: only changing it works until it is changed. */
    val mustChangePassword: Boolean,
)

data class Account(val id: String, val provider: String, val label: String, val model: String?, val models: List<String>)

data class Meta(
    val needsSetup: Boolean,
    val user: User?,
    val accounts: List<Account>,
    val siteName: String?,
    /** The House (`<server>/house/`) is available. */
    val house: Boolean,
    val unreadNotifications: Int,
)

data class Project(
    val id: String,
    val name: String,
    val description: String,
    val color: String,
    val updatedAtMs: Long,
    val conversationCount: Int,
)

data class Conversation(
    val id: String,
    val projectId: String,
    val title: String,
    val createdAtMs: Long,
    val updatedAtMs: Long,
    val turnCount: Int?,
    val lastPrompt: String?,
)

/** State of a turn or a response. */
sealed interface Status {
    data object Queued : Status
    data object Running : Status
    data object Done : Status
    data object Error : Status
    data object Cancelled : Status
    /** The server stopped while it ran; it can be continued. */
    data object Interrupted : Status
    data class Other(val name: String) : Status

    val isFinished: Boolean get() = this != Queued && this != Running
}

data class Attachment(
    val id: String,
    val name: String,
    val sizeBytes: Long,
    /** Server path of the file. */
    val url: String,
    /** Server path of a picture of it. */
    val previewUrl: String?,
)

sealed interface Part {
    val id: String

    data class Text(override val id: String, val text: String, val blocks: List<Block>) : Part
    data class Thinking(override val id: String, val text: String) : Part
    data class Tool(
        override val id: String,
        val name: String,
        val input: String,
        val output: String,
        val status: Status,
        /** The full output is longer than `output`. */
        val truncated: Boolean,
    ) : Part
    /** A part this client does not know; `summary` is something short to show. */
    data class Other(override val id: String, val kind: String, val summary: String) : Part
}

data class Response(
    val id: String,
    val kind: String,
    val accountId: String,
    val provider: String,
    val label: String,
    val model: String?,
    val status: Status,
    val parts: List<Part>,
    val error: String?,
    val startedAtMs: Long?,
    val finishedAtMs: Long?,
)

/** One message of the person and the answers to it. */
data class Turn(
    val id: String,
    val conversationId: String,
    val prompt: String,
    val status: Status,
    val createdAtMs: Long,
    val attachments: List<Attachment>,
    /** Workspace paths the turn created or changed. */
    val files: List<String>,
    val responses: List<Response>,
    /** The core's revision of this version: of two versions of one turn, the higher one is newer. */
    val revision: Long,
)

/** Turns of a conversation in order, oldest first, as read at `revision` (when the reading started). */
data class TurnPage(val turns: List<Turn>, val hasMore: Boolean, val revision: Long)

data class Notification(
    val id: String,
    val kind: String,
    val title: String,
    val body: String,
    val projectId: String?,
    val conversationId: String?,
    val turnId: String?,
    /** Read, answered or dismissed: nothing is waiting for the person any more. */
    val read: Boolean,
    val createdAtMs: Long,
    /** The core's revision of this version: of two versions of one notification, the higher one is newer. */
    val revision: Long,
)

data class SearchHit(
    val conversationId: String,
    val title: String,
    val projectId: String,
    val projectName: String,
    val color: String,
    val updatedAtMs: Long,
)

enum class Platform { Mac, Windows, Ios, Android, Other }

enum class Capability { Screen, Input, Elements }

/** One of the person's devices, as the server lists them. */
data class Device(
    val id: String,
    val name: String,
    val platform: Platform,
    val caps: List<Capability>,
    val online: Boolean,
    val allowControl: Boolean,
    val allowAgents: Boolean,
    val lastSeenMs: Long?,
)

/** The state of the connection to the server (the device socket, which also brings notifications). */
sealed interface ConnectionState {
    data object Connecting : ConnectionState
    data object Online : ConnectionState
    /** Lost; the core tries again by itself. */
    data class Offline(val reason: String) : ConnectionState
    /** Cloudflare Access wants a login in a web view first. */
    data class NeedsAccessLogin(val url: String) : ConnectionState
    /** Cloudflare's browser check stops the app: the server's app key is needed, or the one sent is not accepted. */
    data class CloudflareChallenge(val appKeySent: Boolean) : ConnectionState
    /** Another connection took over this device id. */
    data object Replaced : ConnectionState
    /** The server refused this device; not retried. */
    data class Refused(val reason: String) : ConnectionState
    /** The server works but offers no device link (an older server): chat works, devices and live notifications do not. */
    data class Unavailable(val reason: String) : ConnectionState
    /** The device connection is turned off, or nobody is signed in. */
    data object Disabled : ConnectionState
}

data class PartRef(val response: String, val part: String)

sealed interface TurnChange {
    data object Replaced : TurnChange
    /** These parts changed (and possibly statuses). Empty: only a status or another detail changed. */
    data class Parts(val parts: List<PartRef>) : TurnChange
    data class Finished(val status: Status) : TurnChange
}

enum class SessionKind { View, Control, Agent }

/** Someone using this device right now. */
data class SessionInfo(val id: Long, val from: String, val kind: SessionKind)

sealed interface AssistEvent {
    data class Started(val account: String, val model: String) : AssistEvent
    data class Delta(val text: String) : AssistEvent
    /** A tool the agent used; `input` is its JSON. */
    data class Action(val tool: String, val input: String) : AssistEvent
    /** Done with the instruction; it listens for the next one. */
    data class Idle(val error: String?) : AssistEvent
    data class Error(val message: String) : AssistEvent
    data class Stopped(val reason: String?) : AssistEvent
}
