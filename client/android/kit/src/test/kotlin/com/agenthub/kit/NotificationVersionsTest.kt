package com.agenthub.kit

import com.agenthub.kit.model.Notification
import kotlin.test.Test
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class NotificationVersionsTest {
    private fun question(read: Boolean, revision: Long) =
        Notification("n1", "question", "Demo", "Which database?", "p", "c", "t", read, createdAtMs = 1, revision = revision)

    @Test
    fun `an unread version arriving after the read one is not posted again`() {
        val versions = NotificationVersions()
        assertTrue(versions.note(question(read = false, revision = 2)))
        assertTrue(versions.note(question(read = true, revision = 6)), "read elsewhere: the phone removes it")
        assertFalse(versions.note(question(read = false, revision = 4)), "the catch-up's older copy")
        assertFalse(versions.note(question(read = true, revision = 6)), "the same version twice")
    }
}
