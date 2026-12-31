/// The core marks styled text with UTF-8 byte offsets; UIKit's attributed strings count UTF-16 units. Converting every
/// offset in one pass over the text keeps a 200-line block at microseconds instead of one walk per span.
public enum TextOffsets {
    /// `utf8Offsets` must be in ascending order. An offset inside a character maps to the end of that character, and
    /// one past the end of the text to the text's end.
    public static func utf16Offsets(in text: String, utf8Offsets: [Int]) -> [Int] {
        var result: [Int] = []
        result.reserveCapacity(utf8Offsets.count)
        var pending = utf8Offsets.makeIterator()
        var next = pending.next()
        var utf8 = 0
        var utf16 = 0
        for scalar in text.unicodeScalars {
            while let target = next, target <= utf8 {
                result.append(utf16)
                next = pending.next()
            }
            guard next != nil else { return result }
            utf8 += scalar.utf8.count
            utf16 += scalar.utf16.count
        }
        while next != nil {
            result.append(utf16)
            next = pending.next()
        }
        return result
    }
}
