package com.agenthub.kit

/**
 * Turns the core's UTF-8 byte offsets into a string's UTF-16 offsets, which Kotlin and Compose use. Built once per
 * text in one pass; an offset inside a character maps to that character's start.
 */
class Utf8Offsets(text: String) {
    // utf16At[i]: the UTF-16 index of the character that starts at or contains UTF-8 byte i; one more for the end.
    private val utf16At: IntArray

    init {
        var bytes = 0
        var index = 0
        while (index < text.length) {
            bytes += utf8Length(text.codePointAt(index))
            index += Character.charCount(text.codePointAt(index))
        }
        utf16At = IntArray(bytes + 1)
        var byte = 0
        index = 0
        while (index < text.length) {
            val codePoint = text.codePointAt(index)
            repeat(utf8Length(codePoint)) { utf16At[byte++] = index }
            index += Character.charCount(codePoint)
        }
        utf16At[byte] = text.length
    }

    fun toUtf16(utf8Offset: Int): Int = utf16At[utf8Offset.coerceIn(0, utf16At.lastIndex)]

    private fun utf8Length(codePoint: Int): Int = when {
        codePoint < 0x80 -> 1
        codePoint < 0x800 -> 2
        codePoint < 0x10000 -> 3
        else -> 4
    }
}
