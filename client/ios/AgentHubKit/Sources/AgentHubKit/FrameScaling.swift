import Foundation

/// The broadcast extension may use about 50 MB. A full iPhone screen is 12 MB per frame in BGRA, and the encoder keeps
/// a previous frame, so pictures are scaled down before they reach the encoder.
public enum FrameScaling {
    public static let maxLongSide = 1280

    /// The size to scale a captured frame to: aspect kept, the long side at most `maxLongSide`, both sides even
    /// (ReplayKit delivers 4:2:0 frames, whose colour planes have half the size; an odd side has no whole colour pixel).
    public static func scaledSize(of size: PixelSize, maxLongSide: Int = maxLongSide) -> PixelSize {
        let longSide = max(size.width, size.height)
        guard longSide > maxLongSide else { return PixelSize(width: even(size.width), height: even(size.height)) }
        let factor = Double(maxLongSide) / Double(longSide)
        return PixelSize(width: even(Int(Double(size.width) * factor)), height: even(Int(Double(size.height) * factor)))
    }

    private static func even(_ value: Int) -> Int {
        max(2, value & ~1)
    }
}

/// Lets through at most one frame per interval. ReplayKit delivers up to 60 frames a second; the viewer sees no
/// difference above about 20 and the extension's CPU and memory stay low.
public struct FrameThrottle: Sendable {
    /// Frames come on display refreshes with some jitter; a frame up to half a 120 Hz refresh early still counts as
    /// on time, or 20 fps from a 60 Hz display would come out as 15.
    static let earlyTolerance: TimeInterval = 0.004

    public let minInterval: TimeInterval
    private var lastTaken: TimeInterval?

    public init(framesPerSecond: Double) {
        minInterval = 1 / framesPerSecond
    }

    /// `time` is a monotonic timestamp in seconds, such as a sample buffer's presentation time.
    public mutating func shouldTake(at time: TimeInterval) -> Bool {
        if let lastTaken, time >= lastTaken, time - lastTaken < minInterval - Self.earlyTolerance { return false }
        lastTaken = time
        return true
    }
}
