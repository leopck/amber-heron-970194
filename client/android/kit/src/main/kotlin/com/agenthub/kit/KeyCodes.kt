package com.agenthub.kit

/**
 * Keys of a hardware keyboard on this phone, by Android key code (`KeyEvent.KEYCODE_*`), named as the web's
 * `KeyboardEvent.code`, which the controlled device understands.
 */
object HardwareKey {
    fun code(androidKeyCode: Int): String? = when (androidKeyCode) {
        in KEYCODE_A..KEYCODE_Z -> "Key" + ('A' + (androidKeyCode - KEYCODE_A))
        in KEYCODE_0..KEYCODE_9 -> "Digit" + (androidKeyCode - KEYCODE_0)
        in KEYCODE_F1..KEYCODE_F12 -> "F" + (androidKeyCode - KEYCODE_F1 + 1)
        in KEYCODE_NUMPAD_0..KEYCODE_NUMPAD_9 -> "Numpad" + (androidKeyCode - KEYCODE_NUMPAD_0)
        else -> NAMED_CODES[androidKeyCode]
    }

    /** Android's key code for a `KeyboardEvent.code`, for keys an Android text field understands. */
    fun androidKeyCode(code: String): Int? = REVERSE[code]

    private const val KEYCODE_0 = 7
    private const val KEYCODE_9 = 16
    private const val KEYCODE_A = 29
    private const val KEYCODE_Z = 54
    private const val KEYCODE_F1 = 131
    private const val KEYCODE_F12 = 142
    private const val KEYCODE_NUMPAD_0 = 144
    private const val KEYCODE_NUMPAD_9 = 153

    private val NAMED_CODES: Map<Int, String> = mapOf(
        19 to "ArrowUp", 20 to "ArrowDown", 21 to "ArrowLeft", 22 to "ArrowRight",
        55 to "Comma", 56 to "Period", 57 to "AltLeft", 58 to "AltRight", 59 to "ShiftLeft", 60 to "ShiftRight",
        61 to "Tab", 62 to "Space", 66 to "Enter", 67 to "Backspace", 68 to "Backquote", 69 to "Minus", 70 to "Equal",
        71 to "BracketLeft", 72 to "BracketRight", 73 to "Backslash", 74 to "Semicolon", 75 to "Quote", 76 to "Slash",
        92 to "PageUp", 93 to "PageDown", 111 to "Escape", 112 to "Delete", 113 to "ControlLeft", 114 to "ControlRight",
        115 to "CapsLock", 116 to "ScrollLock", 117 to "MetaLeft", 118 to "MetaRight", 120 to "PrintScreen",
        121 to "Pause", 122 to "Home", 123 to "End", 124 to "Insert", 143 to "NumLock",
        154 to "NumpadDivide", 155 to "NumpadMultiply", 156 to "NumpadSubtract", 157 to "NumpadAdd",
        158 to "NumpadDecimal", 159 to "NumpadComma", 160 to "NumpadEnter", 161 to "NumpadEqual",
    )

    private val REVERSE: Map<String, Int> = buildMap {
        for (keyCode in 0..KEYCODE_NUMPAD_9 + 20) code(keyCode)?.let { put(it, keyCode) }
    }
}

/**
 * The on-screen keyboard delivers text, not keys. Text goes over as text, so every language and emoji arrives as
 * typed; Return, Tab and Backspace are keys on the other side and are sent as such.
 */
object SoftKeyboard {
    fun events(inserted: String): List<RemoteInput> {
        val events = ArrayList<RemoteInput>()
        val run = StringBuilder()
        fun flush() {
            if (run.isNotEmpty()) events.add(RemoteInput.Text(run.toString()))
            run.clear()
        }
        var index = 0
        while (index < inserted.length) {
            when (val char = inserted[index]) {
                '\r', '\n' -> {
                    flush()
                    events += RemoteInput.press("Enter")
                    if (char == '\r' && inserted.getOrNull(index + 1) == '\n') index++
                }
                '\t' -> {
                    flush()
                    events += RemoteInput.press("Tab")
                }
                else -> run.append(char)
            }
            index++
        }
        flush()
        return events
    }

    val deleteBackward: List<RemoteInput> = RemoteInput.press("Backspace")
}
