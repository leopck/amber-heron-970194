import AgentHubKit
import MetalKit
import UIKit

/// Shows another device's screen and, when control was granted, turns fingers, a trackpad or mouse and a keyboard into
/// its input:
/// - tap: click; long press: right click; drag with one finger: drag with the left button
/// - two fingers: scroll the remote screen, or pinch to zoom and move the picture here
/// - pointer (iPad): moves the remote pointer; secondary click: right click; trackpad or wheel scrolling: scroll
/// - hardware keyboard: every key goes over as a key; the on-screen keyboard sends text
@MainActor
final class RemoteScreenView: UIView, UIGestureRecognizerDelegate, UIPointerInteractionDelegate {
    let metalView = MTKView(frame: .zero)
    let renderer: RemoteScreenRenderer
    /// Without control the person can only zoom and move the picture.
    var controls: Bool {
        didSet { updateRecognizers() }
    }
    var onInput: (([RemoteInput]) -> Void)?

    private let keyboardSink = SoftKeyboardSink()
    private var batch = InputBatcher()
    private var flushLink: CADisplayLink?
    private var twoFinger = TwoFingerGesture()
    private var scroll = ScrollAccumulator()
    private var pinchScale: CGFloat = 1
    private var twoFingerTranslation: CGPoint = .zero
    private var pointerScrollTranslation: CGPoint = .zero
    private var heldKeys: Set<String> = []

    private lazy var tap = UITapGestureRecognizer(target: self, action: #selector(tapped))
    private lazy var secondaryTap = UITapGestureRecognizer(target: self, action: #selector(secondaryTapped))
    private lazy var longPress = UILongPressGestureRecognizer(target: self, action: #selector(longPressed))
    private lazy var drag = UIPanGestureRecognizer(target: self, action: #selector(dragged))
    private lazy var twoFingerPan = UIPanGestureRecognizer(target: self, action: #selector(twoFingersMoved))
    private lazy var pointerScroll = UIPanGestureRecognizer(target: self, action: #selector(pointerScrolled))
    private lazy var pinch = UIPinchGestureRecognizer(target: self, action: #selector(pinched))
    private lazy var hover = UIHoverGestureRecognizer(target: self, action: #selector(hovered))

    init(screen: PixelSize, controls: Bool) throws(RemoteScreenRendererError) {
        self.controls = controls
        metalView.colorPixelFormat = .bgra8Unorm
        renderer = try RemoteScreenRenderer(view: metalView, screen: screen)
        super.init(frame: .zero)
        backgroundColor = .black
        metalView.translatesAutoresizingMaskIntoConstraints = false
        addSubview(metalView)
        addSubview(keyboardSink)
        NSLayoutConstraint.activate([
            metalView.leadingAnchor.constraint(equalTo: leadingAnchor),
            metalView.trailingAnchor.constraint(equalTo: trailingAnchor),
            metalView.topAnchor.constraint(equalTo: topAnchor),
            metalView.bottomAnchor.constraint(equalTo: bottomAnchor),
        ])
        keyboardSink.onInput = { [weak self] events in self?.send(events) }
        configureRecognizers()
        addInteraction(UIPointerInteraction(delegate: self))
        isAccessibilityElement = true
        accessibilityLabel = String(localized: "Remote screen")
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("RemoteScreenView is made in code") }

    override var canBecomeFirstResponder: Bool { controls }

    /// Shows or hides the on-screen keyboard.
    func toggleSoftKeyboard() {
        if keyboardSink.isFirstResponder {
            keyboardSink.resignFirstResponder()
            becomeFirstResponder()
        } else {
            keyboardSink.becomeFirstResponder()
        }
    }

    // MARK: Recognizers

    private func configureRecognizers() {
        let fingersAndPointer = [UITouch.TouchType.direct, .indirectPointer].map { NSNumber(value: $0.rawValue) }
        tap.allowedTouchTypes = fingersAndPointer
        secondaryTap.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.indirectPointer.rawValue)]
        secondaryTap.buttonMaskRequired = .secondary
        longPress.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.direct.rawValue)]
        drag.allowedTouchTypes = fingersAndPointer
        drag.maximumNumberOfTouches = 1
        twoFingerPan.allowedTouchTypes = [NSNumber(value: UITouch.TouchType.direct.rawValue)]
        twoFingerPan.minimumNumberOfTouches = 2
        twoFingerPan.maximumNumberOfTouches = 2
        pointerScroll.allowedTouchTypes = []
        pointerScroll.allowedScrollTypesMask = .all
        for recognizer in [tap, secondaryTap, longPress, drag, twoFingerPan, pointerScroll, pinch, hover] as [UIGestureRecognizer] {
            recognizer.delegate = self
            addGestureRecognizer(recognizer)
        }
        updateRecognizers()
    }

    private func updateRecognizers() {
        for recognizer in [tap, secondaryTap, longPress, pointerScroll, hover] as [UIGestureRecognizer] {
            recognizer.isEnabled = controls
        }
        if !controls, keyboardSink.isFirstResponder { keyboardSink.resignFirstResponder() }
    }

    nonisolated func gestureRecognizer(_ first: UIGestureRecognizer, shouldRecognizeSimultaneouslyWith other: UIGestureRecognizer) -> Bool {
        MainActor.assumeIsolated {
            let pair: Set<UIGestureRecognizer> = [first, other]
            return pair == [pinch, twoFingerPan] || pair.contains(hover)
        }
    }

    @objc private func tapped(_ gesture: UITapGestureRecognizer) {
        let location = gesture.location(in: self)
        guard renderer.viewport.contains(location) else { return }
        send(RemoteInput.click(at: renderer.viewport.remotePoint(location)))
    }

    @objc private func secondaryTapped(_ gesture: UITapGestureRecognizer) {
        let location = gesture.location(in: self)
        guard renderer.viewport.contains(location) else { return }
        send(RemoteInput.click(at: renderer.viewport.remotePoint(location), button: .right))
    }

    @objc private func longPressed(_ gesture: UILongPressGestureRecognizer) {
        let location = gesture.location(in: self)
        guard gesture.state == .began, renderer.viewport.contains(location) else { return }
        send(RemoteInput.click(at: renderer.viewport.remotePoint(location), button: .right))
    }

    @objc private func dragged(_ gesture: UIPanGestureRecognizer) {
        guard controls else { return movePicture(gesture) }
        let point = renderer.viewport.remotePoint(gesture.location(in: self))
        switch gesture.state {
        case .began: send([.move(point), .down(point, .left)])
        case .changed: send([.move(point)])
        case .ended: send([.move(point), .up(point, .left)])
        case .cancelled, .failed: send([.up(point, .left)])
        default: break
        }
    }

    private func movePicture(_ gesture: UIPanGestureRecognizer) {
        let translation = gesture.translation(in: self)
        renderer.viewport.pan(by: CGSize(width: translation.x, height: translation.y))
        gesture.setTranslation(.zero, in: self)
        metalView.setNeedsDisplay()
    }

    @objc private func twoFingersMoved(_ gesture: UIPanGestureRecognizer) {
        switch gesture.state {
        case .began:
            twoFinger = TwoFingerGesture()
            scroll = ScrollAccumulator()
            twoFingerTranslation = .zero
        case .changed:
            let translation = gesture.translation(in: self)
            let delta = CGSize(width: translation.x - twoFingerTranslation.x, height: translation.y - twoFingerTranslation.y)
            twoFingerTranslation = translation
            let intent = twoFinger.update(scale: pinchScale, translation: CGSize(width: translation.x, height: translation.y))
            if intent == .scroll && controls {
                wheel(points: delta, at: gesture.location(in: self))
            } else if intent != .undecided {
                renderer.viewport.pan(by: delta)
                metalView.setNeedsDisplay()
            }
        default:
            break
        }
    }

    @objc private func pinched(_ gesture: UIPinchGestureRecognizer) {
        switch gesture.state {
        case .began:
            pinchScale = 1
        case .changed:
            let factor = gesture.scale / pinchScale
            pinchScale = gesture.scale
            let intent = twoFinger.update(scale: gesture.scale, translation: CGSize(width: twoFingerTranslation.x, height: twoFingerTranslation.y))
            // A trackpad pinch comes without the two-finger pan, so it is always a zoom.
            guard intent != .scroll || gesture.numberOfTouches == 0 else { return }
            renderer.viewport.zoom(by: factor, around: gesture.location(in: self))
            metalView.setNeedsDisplay()
        default:
            pinchScale = 1
        }
    }

    @objc private func pointerScrolled(_ gesture: UIPanGestureRecognizer) {
        switch gesture.state {
        case .began:
            scroll = ScrollAccumulator()
            pointerScrollTranslation = .zero
        case .changed:
            let translation = gesture.translation(in: self)
            let delta = CGSize(width: translation.x - pointerScrollTranslation.x, height: translation.y - pointerScrollTranslation.y)
            pointerScrollTranslation = translation
            wheel(points: delta, at: gesture.location(in: self))
        default:
            break
        }
    }

    private func wheel(points delta: CGSize, at location: CGPoint) {
        let pixels = CGSize(width: renderer.viewport.remoteLength(delta.width), height: renderer.viewport.remoteLength(delta.height))
        guard let step = scroll.add(pixels: pixels) else { return }
        send([.wheel(renderer.viewport.remotePoint(location), dx: step.dx, dy: step.dy)])
    }

    @objc private func hovered(_ gesture: UIHoverGestureRecognizer) {
        let location = gesture.location(in: self)
        guard gesture.state == .changed || gesture.state == .began, renderer.viewport.contains(location) else { return }
        send([.move(renderer.viewport.remotePoint(location))])
    }

    // MARK: Pointer

    /// The remote screen draws its own pointer, so the iPad's is hidden over it while controlling.
    nonisolated func pointerInteraction(_ interaction: UIPointerInteraction, styleFor region: UIPointerRegion) -> UIPointerStyle? {
        MainActor.assumeIsolated { controls ? UIPointerStyle.hidden() : nil }
    }

    // MARK: Hardware keys

    override func pressesBegan(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        let codes = keyCodes(presses)
        guard controls, !codes.isEmpty else { return super.pressesBegan(presses, with: event) }
        heldKeys.formUnion(codes)
        send(codes.map { .key(code: $0, down: true) })
    }

    override func pressesEnded(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        releaseKeys(presses, event: event)
    }

    override func pressesCancelled(_ presses: Set<UIPress>, with event: UIPressesEvent?) {
        releaseKeys(presses, event: event)
    }

    private func releaseKeys(_ presses: Set<UIPress>, event: UIPressesEvent?) {
        let codes = keyCodes(presses).filter { heldKeys.contains($0) }
        guard !codes.isEmpty else { return super.pressesEnded(presses, with: event) }
        heldKeys.subtract(codes)
        send(codes.map { .key(code: $0, down: false) })
    }

    private func keyCodes(_ presses: Set<UIPress>) -> [String] {
        presses.compactMap { press in press.key.flatMap { HardwareKey.code(forHIDUsage: $0.keyCode.rawValue) } }
    }

    // MARK: Sending

    private func send(_ events: [RemoteInput]) {
        guard controls else { return }
        batch.append(contentsOf: events)
        if flushLink == nil {
            let link = CADisplayLink(target: self, selector: #selector(flush))
            link.add(to: .main, forMode: .common)
            flushLink = link
        }
        flushLink?.isPaused = false
    }

    /// One batch per display frame: a fast finger sends its newest position, not every touch sample.
    @objc private func flush() {
        flushLink?.isPaused = true
        guard !batch.isEmpty else { return }
        onInput?(batch.drain())
    }

    /// Lets go of every held key, so nothing stays pressed on the other device when this view goes away.
    func releaseHeldKeys() {
        guard !heldKeys.isEmpty else { return }
        let events = heldKeys.sorted().map { RemoteInput.key(code: $0, down: false) }
        heldKeys.removeAll()
        batch.append(contentsOf: events)
        flush()
    }

    func stopSending() {
        releaseHeldKeys()
        flushLink?.invalidate()
        flushLink = nil
    }
}

/// Receives the on-screen keyboard. It is a separate responder so the keyboard appears only when asked for, while the
/// remote screen view itself takes hardware keys.
@MainActor
private final class SoftKeyboardSink: UIView, UIKeyInput {
    var onInput: (([RemoteInput]) -> Void)?

    override var canBecomeFirstResponder: Bool { true }
    var hasText: Bool { true }
    var autocorrectionType: UITextAutocorrectionType = .no
    var autocapitalizationType: UITextAutocapitalizationType = .none
    var spellCheckingType: UITextSpellCheckingType = .no
    var smartQuotesType: UITextSmartQuotesType = .no
    var smartDashesType: UITextSmartDashesType = .no
    var smartInsertDeleteType: UITextSmartInsertDeleteType = .no

    func insertText(_ text: String) {
        onInput?(SoftKeyboard.events(forInserted: text))
    }

    func deleteBackward() {
        onInput?(SoftKeyboard.deleteBackward)
    }
}
