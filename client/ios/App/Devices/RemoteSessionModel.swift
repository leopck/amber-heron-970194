import AgentHubKit
import Foundation
import Observation

/// One open view of another device's screen. Pictures are pulled from the core off the main thread when it says new
/// ones are there, applied to the view's texture on the main thread, and acknowledged once they are on the display;
/// the device sends at most two pictures ahead of that, so the picture is always recent.
@MainActor
@Observable
final class RemoteSessionModel {
    enum State: Equatable {
        case opening
        case open(screen: PixelSize, control: Bool)
        case ended(reason: String)
    }

    let device: Device
    let wantsControl: Bool
    private(set) var state: State = .opening
    @ObservationIgnored weak var view: RemoteScreenView?
    @ObservationIgnored private var screen: RemoteScreen?
    @ObservationIgnored private var pulling = false
    @ObservationIgnored private var pullAgain = false
    private let client: Client

    init(device: Device, control: Bool, client: Client) {
        self.device = device
        self.wantsControl = control
        self.client = client
    }

    func open() async {
        do {
            let screen = try await client.openDevice(id: device.id, control: wantsControl)
            self.screen = screen
            let size = screen.size()
            state = .open(screen: PixelSize(width: Int(size.width), height: Int(size.height)), control: screen.control())
            pull()
        } catch {
            state = .ended(reason: error.localizedDescription)
        }
    }

    func handle(_ event: SessionEvent) {
        guard let screen else { return }
        switch event {
        case .picture(let session) where session == screen.session():
            pull()
        case .resized(let session, let size) where session == screen.session():
            let pixels = PixelSize(width: Int(size.width), height: Int(size.height))
            if case .open(_, let control) = state { state = .open(screen: pixels, control: control) }
            if let view {
                do { try view.renderer.resize(to: pixels, in: view.metalView) } catch { end(error.localizedDescription) }
            }
        case .closed(let session, let reason) where session == screen.session():
            end(reason)
        default:
            break
        }
    }

    /// Wires a view that just appeared: its input goes to the device, its drawn pictures are acknowledged.
    func attach(_ view: RemoteScreenView) {
        self.view = view
        view.onInput = { [weak self] events in self?.send(events) }
        let screen = self.screen
        view.renderer.onPresented = { screen?.presented() }
        pull()
    }

    func send(_ events: [RemoteInput]) {
        guard let screen else { return }
        do { try screen.input(events: events.map(InputEvent.init)) } catch { end(error.localizedDescription) }
    }

    func close() {
        view?.stopSending()
        screen?.close()
        screen = nil
        if case .ended = state { return }
        state = .ended(reason: String(localized: "Closed"))
    }

    private func end(_ reason: String) {
        view?.stopSending()
        screen = nil
        state = .ended(reason: reason)
    }

    private func pull() {
        guard let screen, view != nil else { return }
        guard !pulling else { pullAgain = true; return }
        pulling = true
        Task {
            let patches = await Task.detached(priority: .userInitiated) { screen.takeChanges() }.value
            pulling = false
            if let view {
                view.renderer.apply(patches.map(ScreenPatchPixels.init), in: view.metalView)
            }
            if pullAgain {
                pullAgain = false
                pull()
            }
        }
    }
}

extension ScreenPatchPixels {
    init(_ patch: ScreenPatch) {
        self.init(x: Int(patch.rect.x), y: Int(patch.rect.y), width: Int(patch.rect.w), height: Int(patch.rect.h), bgra: patch.bgra)
    }
}

extension InputEvent {
    init(_ input: RemoteInput) {
        switch input {
        case .move(let p): self = .move(x: Int32(p.x), y: Int32(p.y))
        case .down(let p, let button): self = .down(x: Int32(p.x), y: Int32(p.y), button: MouseButton(button))
        case .up(let p, let button): self = .up(x: Int32(p.x), y: Int32(p.y), button: MouseButton(button))
        case .wheel(let p, let dx, let dy): self = .wheel(x: Int32(p.x), y: Int32(p.y), dx: Double(dx), dy: Double(dy))
        case .key(let code, let down): self = .key(code: code, down: down)
        case .text(let text): self = .text(text: text)
        }
    }
}

extension MouseButton {
    init(_ button: AgentHubKit.MouseButton) {
        switch button {
        case .left: self = .left
        case .middle: self = .middle
        case .right: self = .right
        }
    }
}
