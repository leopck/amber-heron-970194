import CoreGraphics

/// Two fingers either scroll the remote screen or zoom and move the local picture. The first clear movement
/// decides, and the decision holds until the fingers lift, so a scroll never turns into a zoom halfway.
public struct TwoFingerGesture: Sendable {
    public enum Intent: Equatable, Sendable {
        case undecided
        case scroll
        case zoom
    }

    static let zoomThreshold: CGFloat = 0.08
    static let scrollThresholdPoints: CGFloat = 10

    public private(set) var intent: Intent = .undecided

    public init() {}

    /// `scale` and `translation` are measured from the start of the gesture.
    public mutating func update(scale: CGFloat, translation: CGSize) -> Intent {
        guard intent == .undecided else { return intent }
        if abs(scale - 1) > Self.zoomThreshold {
            intent = .zoom
        } else if hypot(translation.width, translation.height) > Self.scrollThresholdPoints {
            intent = .scroll
        }
        return intent
    }
}

/// Turns finger movement into whole-pixel wheel steps without losing the fractions of slow movements.
public struct ScrollAccumulator: Sendable {
    private var pendingX: CGFloat = 0
    private var pendingY: CGFloat = 0

    public init() {}

    /// `pixels` is the finger movement since the last call, in remote pixels. Content follows the finger, as in any
    /// iPhone list: moving the finger up scrolls down, which is a positive wheel delta.
    public mutating func add(pixels: CGSize) -> (dx: Int, dy: Int)? {
        pendingX -= pixels.width
        pendingY -= pixels.height
        let dx = Int(pendingX.rounded(.towardZero))
        let dy = Int(pendingY.rounded(.towardZero))
        guard dx != 0 || dy != 0 else { return nil }
        pendingX -= CGFloat(dx)
        pendingY -= CGFloat(dy)
        return (dx, dy)
    }
}

/// Collects input between two display frames. Pointer moves and wheel steps that follow each other are merged, so a
/// fast finger sends one event per frame instead of one per touch sample; clicks, keys and text are kept in order.
public struct InputBatcher: Sendable {
    private var events: [RemoteInput] = []

    public init() {}

    public var isEmpty: Bool { events.isEmpty }

    public mutating func append(_ event: RemoteInput) {
        switch (events.last, event) {
        case (.move, .move):
            events[events.count - 1] = event
        case let (.wheel(_, dx: oldX, dy: oldY), .wheel(point, dx: newX, dy: newY)):
            events[events.count - 1] = .wheel(point, dx: oldX + newX, dy: oldY + newY)
        default:
            events.append(event)
        }
    }

    public mutating func append(contentsOf newEvents: [RemoteInput]) {
        for event in newEvents { append(event) }
    }

    /// The events gathered so far, oldest first; the batcher is empty afterwards.
    public mutating func drain() -> [RemoteInput] {
        defer { events.removeAll(keepingCapacity: true) }
        return events
    }
}
