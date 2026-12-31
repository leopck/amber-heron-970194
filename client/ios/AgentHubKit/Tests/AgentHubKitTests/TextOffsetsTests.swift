import Foundation
import Testing
@testable import AgentHubKit

struct TextOffsetsTests {
    @Test func asciiOffsetsStayTheSame() {
        #expect(TextOffsets.utf16Offsets(in: "hello world", utf8Offsets: [0, 5, 6, 11]) == [0, 5, 6, 11])
    }

    @Test func accentsEmojiAndCJKAreCountedInUTF16() {
        // "é" is 2 UTF-8 bytes and 1 UTF-16 unit, "👋" 4 bytes and 2 units, "漢" 3 bytes and 1 unit.
        let text = "é👋漢x"
        let offsets = TextOffsets.utf16Offsets(in: text, utf8Offsets: [0, 2, 6, 9, 10])
        #expect(offsets == [0, 1, 3, 4, 5])
        let ns = text as NSString
        #expect(ns.substring(with: NSRange(location: offsets[1], length: offsets[2] - offsets[1])) == "👋")
    }

    @Test func anOffsetInsideACharacterMovesToItsEnd() {
        #expect(TextOffsets.utf16Offsets(in: "👋a", utf8Offsets: [1, 4]) == [2, 2])
    }

    @Test func offsetsPastTheEndClampToTheEnd() {
        #expect(TextOffsets.utf16Offsets(in: "ab", utf8Offsets: [2, 7]) == [2, 2])
    }
}
