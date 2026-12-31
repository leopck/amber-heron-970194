package com.agenthub.kit

import kotlin.test.Test
import kotlin.test.assertEquals
import kotlin.test.assertFailsWith
import kotlin.test.assertFalse
import kotlin.test.assertTrue

class ServerAddressTest {
    @Test
    fun `a bare public name gets https`() {
        assertEquals("https://agenthub.example.invalid", ServerAddress.parse("  agenthub.example.invalid/some/path ").origin)
    }

    @Test
    fun `plain http is refused for a public address`() {
        val error = assertFailsWith<ServerAddressException> { ServerAddress.parse("http://agenthub.example.invalid") }
        assertEquals(ServerAddressException.Reason.PlainHttpOnPublicAddress, error.reason)
        assertFailsWith<ServerAddressException> { ServerAddress.parse("http://192.0.2.10") }
    }

    @Test
    fun `plain http is kept for private addresses the person typed`() {
        assertEquals("http://10.20.30.40:3000", ServerAddress.parse("http://10.20.30.40:3000").origin)
        assertEquals("http://172.20.1.2", ServerAddress.parse("http://172.20.1.2").origin)
        assertEquals("http://192.168.77.1:8080", ServerAddress.parse("http://192.168.77.1:8080").origin)
        assertEquals("http://100.100.1.2", ServerAddress.parse("http://100.100.1.2").origin)
        assertEquals("http://house.local", ServerAddress.parse("http://house.local").origin)
        assertEquals("http://[fd12:3456::1]:3000", ServerAddress.parse("http://[fd12:3456::1]:3000").origin)
    }

    @Test
    fun `a bare private address gets plain http because it cannot have a certificate`() {
        assertEquals("http://192.168.77.1:3000", ServerAddress.parse("192.168.77.1:3000").origin)
        assertEquals("http://localhost:8787", ServerAddress.parse("localhost:8787").origin)
    }

    @Test
    fun `addresses just outside the private ranges count as public`() {
        assertFalse(PrivateAddress.isPrivate("172.32.0.1"))
        assertFalse(PrivateAddress.isPrivate("100.128.0.1"))
        assertFalse(PrivateAddress.isPrivate("11.0.0.1"))
        assertFalse(PrivateAddress.isPrivate("2001:db8::1"))
        assertFalse(PrivateAddress.isPrivate("localhost.example.invalid"))
        assertTrue(PrivateAddress.isPrivate("fe80::1"))
    }

    @Test
    fun `other schemes and empty input are refused`() {
        assertEquals(ServerAddressException.Reason.UnsupportedScheme, assertFailsWith<ServerAddressException> { ServerAddress.parse("ftp://x.example.invalid") }.reason)
        assertEquals(ServerAddressException.Reason.Empty, assertFailsWith<ServerAddressException> { ServerAddress.parse("   ") }.reason)
    }

    @Test
    fun `same origin needs scheme, host and port to match`() {
        val server = ServerAddress.parse("https://agenthub.example.invalid")
        assertTrue(server.isSameOrigin("https://agenthub.example.invalid/house/"))
        assertTrue(server.isSameOrigin("https://AGENTHUB.example.invalid:443/house/x"))
        assertFalse(server.isSameOrigin("http://agenthub.example.invalid/house/"))
        assertFalse(server.isSameOrigin("https://agenthub.example.invalid:8443/"))
        assertFalse(server.isSameOrigin("https://evil.example.invalid/?agenthub.example.invalid"))
        assertFalse(server.isSameOrigin("not a url"))
    }
}
