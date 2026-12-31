import UIKit

enum ImageLoaderError: Error, LocalizedError {
    case unusablePixels(width: UInt32, height: UInt32)

    var errorDescription: String? {
        switch self {
        case .unusablePixels(let width, let height): "The picture (\(width)×\(height)) could not be shown."
        }
    }
}

/// Pictures in answers and attachment previews. The core fetches and decodes them off the main thread at the size
/// they are shown, so the main thread only wraps the pixels.
@MainActor
final class ImageLoader {
    private let client: Client
    private let cache = NSCache<NSString, UIImage>()
    private var loading: [NSString: Task<UIImage, Error>] = [:]

    init(client: Client) {
        self.client = client
        cache.totalCostLimit = 64 * 1024 * 1024
    }

    func cached(_ url: String, maxPixels: UInt32) -> UIImage? {
        cache.object(forKey: Self.key(url, maxPixels))
    }

    func image(_ url: String, maxPixels: UInt32) async throws -> UIImage {
        let key = Self.key(url, maxPixels)
        if let image = cache.object(forKey: key) { return image }
        if let running = loading[key] { return try await running.value }
        let client = client
        let task = Task.detached(priority: .userInitiated) {
            try Self.uiImage(try await client.image(url: url, maxPx: maxPixels))
        }
        loading[key] = task
        defer { loading[key] = nil }
        let image = try await task.value
        cache.setObject(image, forKey: key, cost: Int(image.size.width * image.size.height * image.scale * image.scale * 4))
        return image
    }

    private static func key(_ url: String, _ maxPixels: UInt32) -> NSString {
        "\(maxPixels)@\(url)" as NSString
    }

    private nonisolated static func uiImage(_ decoded: DecodedImage) throws -> UIImage {
        let width = Int(decoded.width), height = Int(decoded.height)
        let order: CGBitmapInfo = decoded.format == .bgra
            ? [.byteOrder32Little, CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedFirst.rawValue)]
            : [.byteOrder32Big, CGBitmapInfo(rawValue: CGImageAlphaInfo.premultipliedLast.rawValue)]
        guard decoded.pixels.count == width * height * 4, let provider = CGDataProvider(data: decoded.pixels as CFData),
              let image = CGImage(width: width, height: height, bitsPerComponent: 8, bitsPerPixel: 32, bytesPerRow: width * 4,
                                  space: CGColorSpace(name: CGColorSpace.sRGB)!, bitmapInfo: order, provider: provider,
                                  decode: nil, shouldInterpolate: true, intent: .defaultIntent) else {
            throw ImageLoaderError.unusablePixels(width: decoded.width, height: decoded.height)
        }
        return UIImage(cgImage: image, scale: 1, orientation: .up)
    }
}
