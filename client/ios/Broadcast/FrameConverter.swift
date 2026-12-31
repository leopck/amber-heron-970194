import AgentHubKit
import CoreMedia
import CoreVideo
import VideoToolbox

enum FrameConverterError: Error, LocalizedError {
    case session(OSStatus)
    case pool(CVReturn)
    case transfer(OSStatus)

    var errorDescription: String? {
        switch self {
        case .session(let status): "The video converter did not start (\(status))."
        case .pool(let status): "No memory for the scaled picture (\(status))."
        case .transfer(let status): "A picture could not be scaled (\(status))."
        }
    }
}

/// Scales ReplayKit's full-size 4:2:0 frames down to BGRA of at most `FrameScaling.maxLongSide` and turns them upright,
/// in hardware. Buffers come from small pools, so memory stays flat however long the broadcast runs.
final class FrameConverter {
    private let transfer: VTPixelTransferSession
    private let rotation: VTPixelRotationSession
    private var scaledPool: (size: PixelSize, pool: CVPixelBufferPool)?
    private var uprightPool: (size: PixelSize, pool: CVPixelBufferPool)?

    init() throws(FrameConverterError) {
        var transfer: VTPixelTransferSession?
        var rotation: VTPixelRotationSession?
        let made = VTPixelTransferSessionCreate(allocator: nil, pixelTransferSessionOut: &transfer)
        guard made == noErr, let transfer else { throw .session(made) }
        let rotated = VTPixelRotationSessionCreate(allocator: nil, pixelRotationSessionOut: &rotation)
        guard rotated == noErr, let rotation else { throw .session(rotated) }
        VTSessionSetProperty(transfer, key: kVTPixelTransferPropertyKey_ScalingMode, value: kVTScalingMode_Normal)
        self.transfer = transfer
        self.rotation = rotation
    }

    func convert(_ source: CVPixelBuffer, orientation: CGImagePropertyOrientation) throws(FrameConverterError) -> CVPixelBuffer {
        let full = PixelSize(width: CVPixelBufferGetWidth(source), height: CVPixelBufferGetHeight(source))
        let scaledSize = FrameScaling.scaledSize(of: full)
        let scaled = try buffer(size: scaledSize, from: &scaledPool)
        let status = VTPixelTransferSessionTransferImage(transfer, from: source, to: scaled)
        guard status == noErr else { throw .transfer(status) }
        guard let angle = Self.rotation(for: orientation) else { return scaled }
        let turned = angle == kVTRotation_180 ? scaledSize : PixelSize(width: scaledSize.height, height: scaledSize.width)
        let upright = try buffer(size: turned, from: &uprightPool)
        VTSessionSetProperty(rotation, key: kVTPixelRotationPropertyKey_Rotation, value: angle)
        let rotatedStatus = VTPixelRotationSessionRotateImage(rotation, from: scaled, to: upright)
        guard rotatedStatus == noErr else { throw .transfer(rotatedStatus) }
        return upright
    }

    /// ReplayKit marks how the screen was turned; the picture is turned back so the viewer sees it upright.
    private static func rotation(for orientation: CGImagePropertyOrientation) -> CFString? {
        switch orientation {
        case .right, .rightMirrored: kVTRotation_CW90
        case .left, .leftMirrored: kVTRotation_CCW90
        case .down, .downMirrored: kVTRotation_180
        default: nil
        }
    }

    private func buffer(size: PixelSize, from cache: inout (size: PixelSize, pool: CVPixelBufferPool)?) throws(FrameConverterError) -> CVPixelBuffer {
        if cache?.size != size {
            let attributes: [CFString: Any] = [
                kCVPixelBufferPixelFormatTypeKey: kCVPixelFormatType_32BGRA,
                kCVPixelBufferWidthKey: size.width,
                kCVPixelBufferHeightKey: size.height,
                kCVPixelBufferIOSurfacePropertiesKey: [:] as CFDictionary,
            ]
            var pool: CVPixelBufferPool?
            let status = CVPixelBufferPoolCreate(nil, [kCVPixelBufferPoolMinimumBufferCountKey: 2] as CFDictionary, attributes as CFDictionary, &pool)
            guard status == kCVReturnSuccess, let pool else { throw .pool(status) }
            cache = (size, pool)
        }
        var buffer: CVPixelBuffer?
        let status = CVPixelBufferPoolCreatePixelBuffer(nil, cache!.pool, &buffer)
        guard status == kCVReturnSuccess, let buffer else { throw .pool(status) }
        return buffer
    }
}
