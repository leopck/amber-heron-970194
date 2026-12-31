package com.agenthub.kit

import kotlin.test.Test
import kotlin.test.assertEquals

class Utf8OffsetsTest {
    @Test
    fun `byte offsets of the core land on the same characters in Kotlin`() {
        val text = "aé字😀b"
        val offsets = Utf8Offsets(text)
        // bytes: a=0, é=1..2, 字=3..5, 😀=6..9, b=10, end=11
        assertEquals(0, offsets.toUtf16(0))
        assertEquals(1, offsets.toUtf16(1))
        assertEquals(2, offsets.toUtf16(3))
        assertEquals(3, offsets.toUtf16(6))
        assertEquals(5, offsets.toUtf16(10))
        assertEquals(text.length, offsets.toUtf16(11))
        assertEquals("b", text.substring(offsets.toUtf16(10), offsets.toUtf16(11)))
    }

    @Test
    fun `an offset inside a character or past the end is clamped`() {
        val offsets = Utf8Offsets("é")
        assertEquals(0, offsets.toUtf16(1))
        assertEquals(1, offsets.toUtf16(99))
        assertEquals(0, offsets.toUtf16(-5))
    }
}
