import CoreGraphics
import Testing
@testable import AgentHubKit

struct TwoFingerGestureTests {
    @Test func pinchingDecidesZoomAndStaysZoom() {
        var gesture = TwoFingerGesture()
        let pinched = gesture.update(scale: 1.2, translation: .zero)
        let movedAfterwards = gesture.update(scale: 1.0, translation: CGSize(width: 0, height: 200))
        #expect(pinched == .zoom && movedAfterwards == .zoom)
    }

    @Test func movingWithoutPinchingDecidesScroll() {
        var gesture = TwoFingerGesture()
        let small = gesture.update(scale: 1.01, translation: CGSize(width: 0, height: 4))
        let moved = gesture.update(scale: 1.02, translation: CGSize(width: 0, height: 30))
        let pinchedLater = gesture.update(scale: 1.5, translation: CGSize(width: 0, height: 30))
        #expect(small == .undecided && moved == .scroll && pinchedLater == .scroll)
    }
}

struct ScrollAccumulatorTests {
    @Test func fingerUpScrollsDown() {
        var scroll = ScrollAccumulator()
        let step = scroll.add(pixels: CGSize(width: 0, height: -12))
        #expect(step?.dx == 0 && step?.dy == 12)
    }

    @Test func slowMovementAddsUpInsteadOfBeingLost() {
        var scroll = ScrollAccumulator()
        var total = 0
        for _ in 0..<10 {
            if let step = scroll.add(pixels: CGSize(width: 0, height: -0.4)) { total += step.dy }
        }
        #expect(total == 4)
    }
}

struct InputBatcherTests {
    @Test func consecutiveMovesBecomeTheLastOne() {
        var batch = InputBatcher()
        batch.append(.move(RemotePoint(x: 1, y: 1)))
        batch.append(.move(RemotePoint(x: 2, y: 2)))
        batch.append(.move(RemotePoint(x: 3, y: 3)))
        #expect(batch.drain() == [.move(RemotePoint(x: 3, y: 3))])
        #expect(batch.isEmpty)
    }

    @Test func movesAroundAClickAreKept() {
        var batch = InputBatcher()
        let a = RemotePoint(x: 5, y: 5), b = RemotePoint(x: 9, y: 9)
        batch.append(.move(a))
        batch.append(.down(a, .left))
        batch.append(.move(b))
        batch.append(.move(b))
        batch.append(.up(b, .left))
        #expect(batch.drain() == [.move(a), .down(a, .left), .move(b), .up(b, .left)])
    }

    @Test func wheelStepsAddUp() {
        var batch = InputBatcher()
        let p = RemotePoint(x: 0, y: 0), q = RemotePoint(x: 1, y: 0)
        batch.append(.wheel(p, dx: 1, dy: 10))
        batch.append(.wheel(q, dx: 0, dy: 5))
        #expect(batch.drain() == [.wheel(q, dx: 1, dy: 15)])
    }
}

struct KeyTests {
    @Test func hardwareKeysUseKeyboardEventCodes() {
        #expect(HardwareKey.code(forHIDUsage: 0x04) == "KeyA")
        #expect(HardwareKey.code(forHIDUsage: 0x1D) == "KeyZ")
        #expect(HardwareKey.code(forHIDUsage: 0x1E) == "Digit1")
        #expect(HardwareKey.code(forHIDUsage: 0x27) == "Digit0")
        #expect(HardwareKey.code(forHIDUsage: 0x3A) == "F1")
        #expect(HardwareKey.code(forHIDUsage: 0x45) == "F12")
        #expect(HardwareKey.code(forHIDUsage: 0x62) == "Numpad0")
        #expect(HardwareKey.code(forHIDUsage: 0x59) == "Numpad1")
        #expect(HardwareKey.code(forHIDUsage: 0xE3) == "MetaLeft")
        #expect(HardwareKey.code(forHIDUsage: 0x52) == "ArrowUp")
        #expect(HardwareKey.code(forHIDUsage: 0x01) == nil)
    }

    @Test func typedTextStaysTextAndReturnIsAKey() {
        let events = SoftKeyboard.events(forInserted: "héllo 👋\nnext")
        #expect(events == [
            .text("héllo 👋"),
            .key(code: "Enter", down: true), .key(code: "Enter", down: false),
            .text("next"),
        ])
    }

    @Test func tabIsAKey() {
        #expect(SoftKeyboard.events(forInserted: "\t") == RemoteInput.press(code: "Tab"))
    }
}
