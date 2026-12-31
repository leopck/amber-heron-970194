package com.agenthub.kit.control

import com.agenthub.kit.HardwareKey

class UnsupportedKeyException(keys: String) : Exception("This phone has no key \"$keys\"")

/**
 * An agent's `type` holds a control character, which a terminal takes as a key (Ctrl+C, an Esc sequence, Ctrl+O)
 * that the questions before keys would not see. Same text as client/crates/device's `DeviceError::ControlCharacter`.
 */
class ControlCharacterException(character: Char) :
    Exception("cannot type the control character ${rustDebug(character)}: only text, line breaks and tabs can be typed; send keys with `key`") {
    private companion object {
        /** The character as Rust's `{:?}` writes a control character: `'\0'`, otherwise `'\u{1b}'`. */
        fun rustDebug(character: Char): String =
            if (character == '\u0000') "'\\0'" else "'\\u{${character.code.toString(16)}}'"
    }
}

/** Keys that run what is typed or put text into a terminal, by the rules of client/crates/device/src/plan.rs. */
enum class SubmitKey {
    /** Enter with any modifiers, and exactly Ctrl+M or Ctrl+J, the control characters Enter sends. */
    Enter,

    /** Exactly Ctrl+O or Ctrl+X: they run the typed line in a terminal's shell but are ordinary keys elsewhere. */
    RunLine,

    /** V with Ctrl or Meta held, Shift+Insert. In a terminal the pasted text may hold a line break, which runs it. */
    Paste,
    ;

    /** Whether the key ends the line, so the text typed so far is what runs. */
    val endsLine: Boolean get() = this == Enter || this == RunLine
}

/** Keys as agents name them (`enter`, `back`, `ctrl+a`) and as viewers send them (`KeyboardEvent.code`). */
object KeyPlans {
    private val GLOBAL_BY_NAME = mapOf(
        "back" to GlobalAction.Back, "escape" to GlobalAction.Back, "esc" to GlobalAction.Back,
        "home" to GlobalAction.Home,
        "recents" to GlobalAction.Recents, "overview" to GlobalAction.Recents, "app_switch" to GlobalAction.Recents,
        "notifications" to GlobalAction.Notifications, "quick_settings" to GlobalAction.QuickSettings,
        "lock" to GlobalAction.LockScreen,
    )

    private val CODE_BY_NAME = mapOf(
        "tab" to "Tab", "backspace" to "Backspace", "delete" to "Delete", "del" to "Delete", "space" to "Space",
        "up" to "ArrowUp", "down" to "ArrowDown", "left" to "ArrowLeft", "right" to "ArrowRight",
        "pageup" to "PageUp", "pagedown" to "PageDown", "end" to "End", "insert" to "Insert",
    )

    private val MODIFIERS = mapOf(
        "ctrl" to Meta.CTRL, "control" to Meta.CTRL,
        // Android's shortcuts use Ctrl where a Mac uses Command; agents trained on desktops say cmd.
        "cmd" to Meta.CTRL, "command" to Meta.CTRL,
        "shift" to Meta.SHIFT, "alt" to Meta.ALT, "option" to Meta.ALT, "meta" to Meta.META, "win" to Meta.META,
    )

    private val ENTER_NAMES = setOf("enter", "return", "numpadenter")
    private val LINE_BREAK = Regex("\r\n|\r|\n")

    /** An agent's key combination: the key's name and the `KeyEvent.META_*` flags of its modifiers. */
    private data class Combo(val name: String, val meta: Int)

    private fun parse(keys: String): Combo {
        val pieces = keys.lowercase().split('+').map(String::trim).filter(String::isNotEmpty)
        val name = pieces.lastOrNull() ?: throw UnsupportedKeyException(keys)
        val meta = pieces.dropLast(1).fold(0) { acc, modifier -> acc or (MODIFIERS[modifier] ?: throw UnsupportedKeyException(keys)) }
        return Combo(name, meta)
    }

    /**
     * What an agent's `key` may do that needs the person (see [SubmitKey]); null for other keys and for a key this
     * phone does not have. "cmd" is Ctrl here, so cmd+o sends Ctrl+O and counts as one.
     */
    fun submitKey(keys: String): SubmitKey? {
        val (name, meta) = try {
            parse(keys)
        } catch (_: UnsupportedKeyException) {
            return null
        }
        return when {
            name in ENTER_NAMES -> SubmitKey.Enter
            meta == Meta.CTRL && (name == "m" || name == "j") -> SubmitKey.Enter
            meta == Meta.CTRL && (name == "o" || name == "x") -> SubmitKey.RunLine
            name == "v" && meta and (Meta.CTRL or Meta.META) != 0 -> SubmitKey.Paste
            name == "insert" && meta and Meta.SHIFT != 0 -> SubmitKey.Paste
            else -> null
        }
    }

    /** The lines of a typed text: one more than it has line breaks (`\r\n`, `\r` or `\n`). */
    fun lines(text: String): List<String> = text.split(LINE_BREAK)

    /**
     * An agent's `type`: the text, with every line break pressed as the keyboard's Enter, as on the desktops. Throws
     * [ControlCharacterException] for a control character other than a line break or a tab.
     */
    fun typing(text: String): List<DeviceStep> = buildList {
        text.firstOrNull { Character.isISOControl(it) && it != '\n' && it != '\r' && it != '\t' }?.let { throw ControlCharacterException(it) }
        lines(text).forEachIndexed { index, line ->
            if (index > 0) add(DeviceStep.ImeEnter)
            if (line.isNotEmpty()) add(DeviceStep.TypeText(line))
        }
    }

    /** An agent's `key` action. Throws [UnsupportedKeyException] for a key this phone does not have. */
    fun forAgent(keys: String): DeviceStep {
        val (name, meta) = parse(keys)
        if (meta == 0) {
            GLOBAL_BY_NAME[name]?.let { return DeviceStep.Global(it) }
            if (name in ENTER_NAMES) return DeviceStep.ImeEnter
        }
        val code = CODE_BY_NAME[name] ?: when {
            name in ENTER_NAMES -> "Enter"
            name.length == 1 && name[0] in 'a'..'z' -> "Key" + name.uppercase()
            name.length == 1 && name[0] in '0'..'9' -> "Digit$name"
            name.matches(Regex("f([1-9]|1[0-2])")) -> name.uppercase()
            else -> throw UnsupportedKeyException(keys)
        }
        return DeviceStep.EditorKey(HardwareKey.androidKeyCode(code) ?: throw UnsupportedKeyException(keys), meta)
    }

    /** A viewer's key press (`KeyboardEvent.code`) with the modifiers held; null for keys a phone cannot use. */
    fun forViewer(code: String, meta: Int): DeviceStep? = when (code) {
        "Escape", "BrowserBack" -> DeviceStep.Global(GlobalAction.Back)
        "BrowserHome" -> DeviceStep.Global(GlobalAction.Home)
        "Enter", "NumpadEnter" -> if (meta == 0) DeviceStep.ImeEnter else HardwareKey.androidKeyCode("Enter")?.let { DeviceStep.EditorKey(it, meta) }
        else -> HardwareKey.androidKeyCode(code)?.let { DeviceStep.EditorKey(it, meta) }
    }

    /** The `KeyEvent.META_*` flag a modifier key sets, or null for other keys. */
    fun modifierOf(code: String): Int? = when (code) {
        "ShiftLeft", "ShiftRight" -> Meta.SHIFT
        "ControlLeft", "ControlRight" -> Meta.CTRL
        "AltLeft", "AltRight" -> Meta.ALT
        "MetaLeft", "MetaRight" -> Meta.META
        else -> null
    }
}
