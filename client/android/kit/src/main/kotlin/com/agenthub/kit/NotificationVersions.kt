package com.agenthub.kit

import com.agenthub.kit.model.Notification

/**
 * The newest version of each notification the phone acted on. The core tells about a notification along several
 * paths (the device link, the catch-up after a reconnect), which may arrive in any order; an older version arriving
 * after a newer one (an unread one after it was read) must not post it again.
 */
class NotificationVersions {
    private val revisions = HashMap<String, Long>()

    /** Notes `notification`'s version; true when it is newer than every version of it noted before. */
    @Synchronized
    fun note(notification: Notification): Boolean {
        val seen = revisions[notification.id]
        if (seen != null && seen >= notification.revision) return false
        revisions[notification.id] = notification.revision
        return true
    }
}
