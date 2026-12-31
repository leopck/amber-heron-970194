import CoreGraphics

/// Where a remote screen is drawn inside a view: fitted to the view, then zoomed and moved by the person's fingers.
/// Maps view points to pixels of the remote screen and back.
public struct RemoteViewport: Equatable, Sendable {
    public static let maxZoom: CGFloat = 6

    public let screen: PixelSize
    public let bounds: CGSize
    public private(set) var zoom: CGFloat = 1
    /// How far the picture is moved from its centred position, in view points.
    public private(set) var offset: CGPoint = .zero

    public init(screen: PixelSize, bounds: CGSize) {
        self.screen = screen
        self.bounds = bounds
    }

    /// View points per remote pixel.
    public var scale: CGFloat {
        guard screen.width > 0, screen.height > 0 else { return 1 }
        return min(bounds.width / CGFloat(screen.width), bounds.height / CGFloat(screen.height)) * zoom
    }

    /// The remote picture in view coordinates.
    public var pictureFrame: CGRect {
        let size = CGSize(width: CGFloat(screen.width) * scale, height: CGFloat(screen.height) * scale)
        let origin = CGPoint(x: (bounds.width - size.width) / 2 + offset.x, y: (bounds.height - size.height) / 2 + offset.y)
        return CGRect(origin: origin, size: size)
    }

    public func contains(_ viewPoint: CGPoint) -> Bool {
        pictureFrame.contains(viewPoint)
    }

    /// The remote pixel under a view point, clamped to the screen so a drag past the edge stays on it.
    public func remotePoint(_ viewPoint: CGPoint) -> RemotePoint {
        let frame = pictureFrame
        let x = Int(((viewPoint.x - frame.minX) / scale).rounded(.down))
        let y = Int(((viewPoint.y - frame.minY) / scale).rounded(.down))
        return RemotePoint(x: x.clamped(0, screen.width - 1), y: y.clamped(0, screen.height - 1))
    }

    /// A distance in view points as remote pixels.
    public func remoteLength(_ points: CGFloat) -> CGFloat {
        points / scale
    }

    /// Zooms by `factor` keeping the remote pixel under `anchor` where it is.
    public mutating func zoom(by factor: CGFloat, around anchor: CGPoint) {
        let before = pictureFrame
        let pixelX = (anchor.x - before.minX) / scale
        let pixelY = (anchor.y - before.minY) / scale
        zoom = (zoom * factor).clamped(1, Self.maxZoom)
        let size = CGSize(width: CGFloat(screen.width) * scale, height: CGFloat(screen.height) * scale)
        offset = CGPoint(
            x: anchor.x - pixelX * scale - (bounds.width - size.width) / 2,
            y: anchor.y - pixelY * scale - (bounds.height - size.height) / 2
        )
        clampOffset()
    }

    public mutating func pan(by translation: CGSize) {
        offset = CGPoint(x: offset.x + translation.width, y: offset.y + translation.height)
        clampOffset()
    }

    /// A picture larger than the view may move until its edge reaches the view's edge; a smaller one stays centred.
    private mutating func clampOffset() {
        let size = CGSize(width: CGFloat(screen.width) * scale, height: CGFloat(screen.height) * scale)
        let slackX = max(0, (size.width - bounds.width) / 2)
        let slackY = max(0, (size.height - bounds.height) / 2)
        offset = CGPoint(x: offset.x.clamped(-slackX, slackX), y: offset.y.clamped(-slackY, slackY))
    }
}

extension Comparable {
    func clamped(_ lower: Self, _ upper: Self) -> Self {
        Swift.min(Swift.max(self, lower), upper)
    }
}
