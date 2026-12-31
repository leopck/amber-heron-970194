package com.agenthub.kit

/**
 * Whether viewers and agents may use this phone now, from what Android reports about the screen and the user: not
 * while it is locked (someone controlling or an agent could act on the lock screen), and not while another user's
 * session is in front. `reason` is what the core tells them (`setHostingBlocked`); null lets them in again.
 */
class HostingBlock(locked: Boolean) {
    private var locked = locked
    private var otherUserInFront = false

    val reason: String?
        get() = when {
            otherUserInFront -> OTHER_USER
            locked -> LOCKED
            else -> null
        }

    /** The screen went off or the keyguard shows. */
    fun locked() {
        locked = true
    }

    /** The person unlocked the phone (`ACTION_USER_PRESENT`). */
    fun unlocked() {
        locked = false
    }

    fun otherUserInFront() {
        otherUserInFront = true
    }

    fun ownUserInFront() {
        otherUserInFront = false
    }

    companion object {
        const val LOCKED = "This phone is locked"
        const val OTHER_USER = "Another user is using this phone"
    }
}
