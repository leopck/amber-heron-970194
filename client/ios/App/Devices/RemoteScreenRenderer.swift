import AgentHubKit
import Metal
import MetalKit

enum RemoteScreenRendererError: Error, LocalizedError {
    case noMetal
    case shader(String)
    case texture(width: Int, height: Int)

    var errorDescription: String? {
        switch self {
        case .noMetal: "This device has no Metal GPU."
        case .shader(let message): "The screen shader did not compile: \(message)"
        case .texture(let width, let height): "No room for a \(width)×\(height) screen picture."
        }
    }
}

/// A changed rectangle of the remote screen, BGRA with rows packed.
struct ScreenPatchPixels {
    let x: Int
    let y: Int
    let width: Int
    let height: Int
    let bgra: Data
}

/// Draws the remote screen with Metal. Changed rectangles are copied into one texture as they arrive, and the view is
/// drawn only when something changed (the MTKView is paused and redrawn on demand).
@MainActor
final class RemoteScreenRenderer: NSObject, MTKViewDelegate {
    private let device: MTLDevice
    private let queue: MTLCommandQueue
    private let pipeline: MTLRenderPipelineState
    private var texture: MTLTexture
    private var mipmapsStale = true
    var viewport: RemoteViewport
    /// Called once a changed picture is on the display (on a simulator: once it is drawn); the core then acknowledges
    /// it to the remote device.
    var onPresented: (@Sendable () -> Void)?
    private var acknowledgeNextDraw = false

    init(view: MTKView, screen: PixelSize) throws(RemoteScreenRendererError) {
        guard let device = MTLCreateSystemDefaultDevice(), let queue = device.makeCommandQueue() else { throw .noMetal }
        self.device = device
        self.queue = queue
        pipeline = try Self.makePipeline(device: device, format: view.colorPixelFormat)
        texture = try Self.makeTexture(device: device, screen: screen)
        viewport = RemoteViewport(screen: screen, bounds: view.bounds.size)
        super.init()
        view.device = device
        view.delegate = self
        view.isPaused = true
        view.enableSetNeedsDisplay = true
        view.framebufferOnly = true
        view.clearColor = MTLClearColor(red: 0, green: 0, blue: 0, alpha: 1)
    }

    /// The remote screen changed its size: start over with a black picture of the new size.
    func resize(to screen: PixelSize, in view: MTKView) throws(RemoteScreenRendererError) {
        texture = try Self.makeTexture(device: device, screen: screen)
        viewport = RemoteViewport(screen: screen, bounds: view.bounds.size)
        mipmapsStale = true
        view.setNeedsDisplay()
    }

    func apply(_ patches: [ScreenPatchPixels], in view: MTKView) {
        guard !patches.isEmpty else { return }
        // A patch drawn for the previous size can arrive just after a resize; it is left out, and the device sends the
        // whole new screen anyway.
        for patch in patches where patch.x + patch.width <= texture.width && patch.y + patch.height <= texture.height {
            patch.bgra.withUnsafeBytes { bytes in
                guard let base = bytes.baseAddress else { return }
                texture.replace(region: MTLRegionMake2D(patch.x, patch.y, patch.width, patch.height),
                                mipmapLevel: 0, withBytes: base, bytesPerRow: patch.width * 4)
            }
        }
        mipmapsStale = true
        acknowledgeNextDraw = true
        view.setNeedsDisplay()
    }

    func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        viewport = RemoteViewport(screen: viewport.screen, bounds: view.bounds.size)
        view.setNeedsDisplay()
    }

    func draw(in view: MTKView) {
        render(in: view)
    }

    private func render(in view: MTKView) {
        guard let pass = view.currentRenderPassDescriptor, let drawable = view.currentDrawable,
              let commands = queue.makeCommandBuffer() else { return }
        if mipmapsStale, let blit = commands.makeBlitCommandEncoder() {
            blit.generateMipmaps(for: texture)
            blit.endEncoding()
            mipmapsStale = false
        }
        guard let encoder = commands.makeRenderCommandEncoder(descriptor: pass) else { return }
        var corners = clipCorners(bounds: view.bounds.size)
        encoder.setRenderPipelineState(pipeline)
        encoder.setVertexBytes(&corners, length: MemoryLayout<SIMD4<Float>>.size, index: 0)
        encoder.setFragmentTexture(texture, index: 0)
        encoder.drawPrimitives(type: .triangleStrip, vertexStart: 0, vertexCount: 4)
        encoder.endEncoding()
        if acknowledgeNextDraw, let onPresented {
            #if targetEnvironment(simulator)
            // The simulator's Metal has no presented handlers: there the picture counts once it is drawn.
            commands.addCompletedHandler { _ in onPresented() }
            #else
            drawable.addPresentedHandler { _ in onPresented() }
            #endif
            acknowledgeNextDraw = false
        }
        commands.present(drawable)
        commands.commit()
    }

    /// The picture's frame in clip space: left, top, right, bottom.
    private func clipCorners(bounds: CGSize) -> SIMD4<Float> {
        let frame = viewport.pictureFrame
        guard bounds.width > 0, bounds.height > 0 else { return .zero }
        return SIMD4(
            Float(frame.minX / bounds.width * 2 - 1),
            Float(1 - frame.minY / bounds.height * 2),
            Float(frame.maxX / bounds.width * 2 - 1),
            Float(1 - frame.maxY / bounds.height * 2)
        )
    }

    private static func makeTexture(device: MTLDevice, screen: PixelSize) throws(RemoteScreenRendererError) -> MTLTexture {
        let descriptor = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm, width: screen.width, height: screen.height, mipmapped: true)
        descriptor.usage = .shaderRead
        descriptor.storageMode = .shared
        guard let texture = device.makeTexture(descriptor: descriptor) else {
            throw .texture(width: screen.width, height: screen.height)
        }
        return texture
    }

    // Compiled at run time from source: the app needs no Metal toolchain at build time.
    private static let shaderSource = """
    #include <metal_stdlib>
    using namespace metal;
    struct Corner { float4 position [[position]]; float2 uv; };
    vertex Corner screen_vertex(uint id [[vertex_id]], constant float4 &frame [[buffer(0)]]) {
        float2 c = float2(id & 1, id >> 1);
        Corner out;
        out.position = float4(mix(frame.x, frame.z, c.x), mix(frame.y, frame.w, c.y), 0, 1);
        out.uv = c;
        return out;
    }
    fragment float4 screen_fragment(Corner in [[stage_in]], texture2d<float> picture [[texture(0)]]) {
        constexpr sampler smooth(filter::linear, mip_filter::linear, address::clamp_to_edge);
        return picture.sample(smooth, in.uv);
    }
    """

    private static func makePipeline(device: MTLDevice, format: MTLPixelFormat) throws(RemoteScreenRendererError) -> MTLRenderPipelineState {
        do {
            let library = try device.makeLibrary(source: shaderSource, options: nil)
            let descriptor = MTLRenderPipelineDescriptor()
            descriptor.vertexFunction = library.makeFunction(name: "screen_vertex")
            descriptor.fragmentFunction = library.makeFunction(name: "screen_fragment")
            descriptor.colorAttachments[0].pixelFormat = format
            return try device.makeRenderPipelineState(descriptor: descriptor)
        } catch {
            throw .shader(error.localizedDescription)
        }
    }
}
