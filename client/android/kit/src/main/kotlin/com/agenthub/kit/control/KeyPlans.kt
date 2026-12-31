package com.agenthub.kit.control

import com.agenthub.kit.HardwareKey

class UnsupportedKeyException(keys: String) : Exception("This phone has no key \"$keys\"")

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

    private val ENTER_NAMES = setOf("enter", "return")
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
     * Whether an agent's `key` presses Enter: with or without modifiers (Ctrl+Enter sends in many apps), and Ctrl+M or
     * Ctrl+J, which terminals and many text fields take as Enter. False for a key this phone does not have.
     */
    fun isEnter(keys: String): Boolean {
        val combo = try {
            parse(keys)
        } catch (_: UnsupportedKeyException) {
            return false
        }
        return combo.name in ENTER_NAMES || (combo.meta == Meta.CTRL && (combo.name == "m" || combo.name == "j"))
    }

    fun hasLineBreak(text: String): Boolean = text.contains('\n') || text.contains('\r')

    /** An agent's `type`: the text, with every line break pressed as the keyboard's Enter, as on the desktops. */
    fun typing(text: String): List<DeviceStep> = buildList {
        text.split(LINE_BREAK).forEachIndexed { index, line ->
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
