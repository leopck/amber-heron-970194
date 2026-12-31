package com.agenthub.kit

import com.agenthub.kit.model.ConnectionState
import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertNull

class ReachTest {
    private val stored = listOf("Demo", "Notes")

    @Test
    fun `stored lists stay on screen with the Cloudflare message above them when the check stops the app later`() {
        val reach = Reach.of(CloudflareChallengeException("check", appKeySent = false))
        assertEquals(ListPage.Items(stored, CloudflareCheck.explanation(appKeySent = false) + "."), ListPage.of(stored, reach))
    }

    @Test
    fun `stored lists stay on screen with the message above them when the server does not answer`() {
        assertEquals(
            ListPage.Items(stored, "The server did not answer in time."),
            ListPage.of(stored, Reach.of(TimedOutException("The server did not answer in time"))),
        )
        assertEquals(
            ListPage.Items(stored, "The server cannot be reached (network: connection refused)."),
            ListPage.of(stored, Reach.of(NoAnswerException("network: connection refused"))),
        )
    }

    @Test
    fun `with nothing stored the page shows only the message`() {
        assertEquals(
            ListPage.Message(CloudflareCheck.explanation(appKeySent = true) + "."),
            ListPage.of(emptyList<String>(), Reach.CloudflareChallenge(appKeySent = true)),
        )
    }

    @Test
    fun `an error the server answered with leaves the lists without a notice and sending on`() {
        val reach = Reach.of(CoreException("project not found"))
        assertEquals(Reach.Reachable, reach)
        assertNull(reach.message)
        assertEquals(ListPage.Items(emptyList<String>(), null), ListPage.of(emptyList(), reach))
    }

    @Test
    fun `the device link going online or meeting the check sets the reach, other states leave it to a request`() {
        assertEquals(Reach.Reachable, Reach.of(ConnectionState.Online))
        assertEquals(Reach.CloudflareChallenge(appKeySent = true), Reach.of(ConnectionState.CloudflareChallenge(appKeySent = true)))
        assertNull(Reach.of(ConnectionState.Offline("socket closed")))
        assertNull(Reach.of(ConnectionState.Disabled))
    }
}
