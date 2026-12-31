package com.agenthub.kit

import com.agenthub.kit.model.ConnectionState

/**
 * Whether the app's requests get to the server (the desktop's Reach, crates/desktop/src/chat/library.rs). While they
 * do not, the core answers the lists from what this phone has stored; the app says why above them and turns sending
 * off.
 */
sealed interface Reach {
    /** Why the lists are the stored ones and sending is off; null while the server can be reached. */
    val message: String?

    data object Reachable : Reach {
        override val message: String? = null
    }

    /** No answer: no connection, or none in time. */
    data class Unreachable(override val message: String) : Reach

    /** Cloudflare's browser check stops the app: the app key is missing, or `appKeySent` and it is the wrong one. */
    data class CloudflareChallenge(val appKeySent: Boolean) : Reach {
        override val message: String get() = CloudflareCheck.explanation(appKeySent) + "."
    }

    companion object {
        /** What a failed request says: an error the server answered with means it can be reached. */
        fun of(failure: CoreException): Reach = when (failure) {
            is CloudflareChallengeException -> CloudflareChallenge(failure.appKeySent)
            is TimedOutException -> Unreachable("${failure.message ?: "The server did not answer in time"}.")
            is NoAnswerException -> Unreachable("The server cannot be reached (${failure.message}).")
            else -> Reachable
        }

        /** What the device link says, or null when it says nothing about the chat's requests (they are asked then). */
        fun of(state: ConnectionState): Reach? = when (state) {
            ConnectionState.Online -> Reachable
            is ConnectionState.CloudflareChallenge -> CloudflareChallenge(state.appKeySent)
            else -> null
        }
    }
}

/** What a list screen shows of a list the core answered, stored or the server's. */
sealed interface ListPage<out T> {
    /** The list, with `notice` above it while the server is out of reach (the list is then the stored one). */
    data class Items<T>(val items: List<T>, val notice: String?) : ListPage<T>

    /** Only the message: the server is out of reach and nothing is stored. */
    data class Message(val message: String) : ListPage<Nothing>

    companion object {
        fun <T> of(items: List<T>, reach: Reach): ListPage<T> {
            val notice = reach.message ?: return Items(items, null)
            return if (items.isEmpty()) Message(notice) else Items(items, notice)
        }
    }
}
