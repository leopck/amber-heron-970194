/// Keys of a hardware keyboard, by USB HID usage (what UIKit's `UIKey.keyCode` holds), named as the web's
/// `KeyboardEvent.code`, which the controlled device understands.
public enum HardwareKey {
    public static func code(forHIDUsage usage: Int) -> String? {
        if let letter = letterCode(usage) { return letter }
        if let digit = digitCode(usage) { return digit }
        if (0x3A...0x45).contains(usage) { return "F\(usage - 0x3A + 1)" }
        if (0x59...0x61).contains(usage) { return "Numpad\(usage - 0x59 + 1)" }
        return namedCodes[usage]
    }

    private static func letterCode(_ usage: Int) -> String? {
        guard (0x04...0x1D).contains(usage), let scalar = Unicode.Scalar(UInt32(usage - 0x04) + 65) else { return nil }
        return "Key\(Character(scalar))"
    }

    private static func digitCode(_ usage: Int) -> String? {
        switch usage {
        case 0x1E...0x26: "Digit\(usage - 0x1E + 1)"
        case 0x27: "Digit0"
        default: nil
        }
    }

    private static let namedCodes: [Int: String] = [
        0x28: "Enter", 0x29: "Escape", 0x2A: "Backspace", 0x2B: "Tab", 0x2C: "Space",
        0x2D: "Minus", 0x2E: "Equal", 0x2F: "BracketLeft", 0x30: "BracketRight", 0x31: "Backslash",
        0x33: "Semicolon", 0x34: "Quote", 0x35: "Backquote", 0x36: "Comma", 0x37: "Period", 0x38: "Slash",
        0x39: "CapsLock", 0x46: "PrintScreen", 0x47: "ScrollLock", 0x48: "Pause",
        0x49: "Insert", 0x4A: "Home", 0x4B: "PageUp", 0x4C: "Delete", 0x4D: "End", 0x4E: "PageDown",
        0x4F: "ArrowRight", 0x50: "ArrowLeft", 0x51: "ArrowDown", 0x52: "ArrowUp",
        0x53: "NumLock", 0x54: "NumpadDivide", 0x55: "NumpadMultiply", 0x56: "NumpadSubtract", 0x57: "NumpadAdd",
        0x58: "NumpadEnter", 0x62: "Numpad0", 0x63: "NumpadDecimal", 0x64: "IntlBackslash", 0x67: "NumpadEqual",
        0xE0: "ControlLeft", 0xE1: "ShiftLeft", 0xE2: "AltLeft", 0xE3: "MetaLeft",
        0xE4: "ControlRight", 0xE5: "ShiftRight", 0xE6: "AltRight", 0xE7: "MetaRight",
    ]
}

/// The on-screen keyboard delivers text, not keys. Text goes over as text, so every language and emoji arrives as
/// typed; Return, Tab and Backspace are keys on the other side and are sent as such.
public enum SoftKeyboard {
    public static func events(forInserted text: String) -> [RemoteInput] {
        var events: [RemoteInput] = []
        var run = ""
        func flush() {
            if !run.isEmpty { events.append(.text(run)) }
            run = ""
        }
        for character in text {
            switch character {
            case "\n", "\r", "\r\n":
                flush()
                events += RemoteInput.press(code: "Enter")
            case "\t":
                flush()
                events += RemoteInput.press(code: "Tab")
            default:
                run.append(character)
            }
        }
        flush()
        return events
    }

    public static let deleteBackward: [RemoteInput] = RemoteInput.press(code: "Backspace")
}
