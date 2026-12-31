package com.agenthub.kit

/**
 * A place in the app that a notification can lead to. Notifications carry the website's path (`url` in
 * `GET /api/notifications`), so the app reads the same paths.
 */
sealed interface AppRoute {
    data class Conversation(val project: String, val conversation: String) : AppRoute
    data object House : AppRoute
    data object Home : AppRoute

    companion object {
        /** `/p/<project>/c/<conversation>` or `/house/`; anything else leads home. */
        fun parse(path: String): AppRoute {
            val pieces = path.substringBefore('?').substringBefore('#').split('/').filter { it.isNotEmpty() }
            return when {
                pieces.size == 4 && pieces[0] == "p" && pieces[2] == "c" -> Conversation(pieces[1], pieces[3])
                pieces.firstOrNull() == "house" -> House
                else -> Home
            }
        }
    }
}
