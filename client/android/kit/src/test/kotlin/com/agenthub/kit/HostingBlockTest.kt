package com.agenthub.kit

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class HostingBlockTest {
    @Test
    fun `nobody uses the phone while it is locked or another user is in front`() {
        val block = HostingBlock(locked = true)
        assertEquals(HostingBlock.LOCKED, block.reason, "locked at start")
        block.unlocked()
        assertNull(block.reason)
        block.locked()
        assertEquals(HostingBlock.LOCKED, block.reason)
        block.otherUserInFront()
        block.unlocked()
        assertEquals(HostingBlock.OTHER_USER, block.reason, "unlocking into another user's session does not let anyone in")
        block.ownUserInFront()
        assertNull(block.reason)
    }
}
