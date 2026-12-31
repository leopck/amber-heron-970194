// Input for a remote device, as the `input` frame of docs/DEVICES.md describes it. The app turns these into the
// core's InputEvent values; keeping them here lets the gesture logic be tested without the core.

/// A size in pixels of the controlled screen.
public struct PixelSize: Equatable, Hashable, Sendable {
    public let width: Int
    public let height: Int

    public init(width: Int, height: Int) {
        self.width = width
        self.height = height
    }
}

/// A pixel of the controlled screen, origin top left.
public struct RemotePoint: Equatable, Hashable, Sendable {
    public let x: Int
    public let y: Int

    public init(x: Int, y: Int) {
        self.x = x
        self.y = y
    }
}

public enum MouseButton: Int, Sendable {
    case left = 0
    case middle = 1
    case right = 2
}

public enum RemoteInput: Equatable, Sendable {
    case move(RemotePoint)
    case down(RemotePoint, MouseButton)
    case up(RemotePoint, MouseButton)
    case wheel(RemotePoint, dx: Int, dy: Int)
    /// `code` as in the web's `KeyboardEvent.code`.
    case key(code: String, down: Bool)
    case text(String)
}

extension RemoteInput {
    /// A tap: the pointer goes there first, so hover effects and focus happen as with a real mouse.
    public static func click(at point: RemotePoint, button: MouseButton = .left) -> [RemoteInput] {
        [.move(point), .down(point, button), .up(point, button)]
    }

    public static func press(code: String) -> [RemoteInput] {
        [.key(code: code, down: true), .key(code: code, down: false)]
    }
}
