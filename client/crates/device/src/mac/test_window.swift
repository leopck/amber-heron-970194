// The window that mac/live_tests.rs works against, on a disposable Mac only. It reports what reaches it as one JSON
// object per line on standard output and takes commands, one per line, on standard input.
//
// Reports: ready (with frames in global points, origin top left of the main display), down, up, rightdown, scroll,
// key, text, paneltext, send, field, flashed, painted, animating, still, panel. Commands: flash, pad 0|1|2, animate,
// animate-other, still, panel, field, focus-field, focus-pad, quit.
import AppKit
import QuartzCore

func emit(_ object: [String: Any]) {
    guard let data = try? JSONSerialization.data(withJSONObject: object), let line = String(data: data, encoding: .utf8) else { return }
    print(line)
    fflush(stdout)
}

/// A rectangle in global points with the origin at the top left of the main display, as CGEvent and AX use them.
func globalFrame(of view: NSView) -> [Double] {
    guard let window = view.window, let main = NSScreen.screens.first else { return [] }
    let onScreen = window.convertToScreen(view.convert(view.bounds, to: nil))
    return [onScreen.minX, main.frame.maxY - onScreen.maxY, onScreen.width, onScreen.height].map { Double($0) }
}

func modifiers(_ event: NSEvent) -> [String: Bool] {
    let flags = event.modifierFlags
    return ["cmd": flags.contains(.command), "shift": flags.contains(.shift), "ctrl": flags.contains(.control), "alt": flags.contains(.option)]
}

/// The pad's colours by state: a press toggles between 0 and 1, the "pad" command sets any of them.
let padColours = [NSColor.systemBlue, NSColor.systemRed, NSColor.systemGreen]

/// Clicks, drags, scrolling and keys; toggles between blue and red on every press so the capture can see input take
/// effect.
final class Pad: NSView {
    var state = 0
    var dragged = false

    override var isFlipped: Bool { true }
    override var acceptsFirstResponder: Bool { true }
    override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }

    override func draw(_ dirtyRect: NSRect) {
        padColours[state].setFill()
        bounds.fill()
    }

    /// Drawn and handed to the window server now, so a report after it means the new colour is on its way.
    func paint(_ newState: Int) {
        state = newState
        display()
        CATransaction.flush()
    }

    func location(_ event: NSEvent) -> [String: Any] {
        let point = convert(event.locationInWindow, from: nil)
        return ["x": Double(point.x), "y": Double(point.y), "clicks": event.clickCount]
    }

    override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        dragged = false
        paint(state == 1 ? 0 : 1)
        emit(["ev": "down", "state": state, "active": NSApp.isActive].merging(location(event)) { a, _ in a })
    }

    override func mouseDragged(with event: NSEvent) { dragged = true }

    override func mouseUp(with event: NSEvent) {
        emit(["ev": "up", "dragged": dragged].merging(location(event)) { a, _ in a })
    }

    override func rightMouseDown(with event: NSEvent) { emit(["ev": "rightdown"].merging(location(event)) { a, _ in a }) }

    override func scrollWheel(with event: NSEvent) {
        emit(["ev": "scroll", "dx": Double(event.scrollingDeltaX), "dy": Double(event.scrollingDeltaY),
              "inverted": event.isDirectionInvertedFromDevice])
    }

    override func keyDown(with event: NSEvent) { report(event, equivalent: false) }

    override func performKeyEquivalent(with event: NSEvent) -> Bool {
        guard window?.firstResponder === self else { return false }
        report(event, equivalent: true)
        return true
    }

    func report(_ event: NSEvent, equivalent: Bool) {
        let key: [String: Any] = ["ev": "key", "chars": event.charactersIgnoringModifiers ?? "", "code": Int(event.keyCode), "equivalent": equivalent]
        emit(key.merging(modifiers(event)) { a, _ in a })
    }
}

/// A strip that the "flash" command turns from black to white and back.
final class Strip: NSView {
    var on = false
    override func draw(_ dirtyRect: NSRect) {
        (on ? NSColor.white : NSColor.black).setFill()
        bounds.fill()
    }
}

final class Controller: NSObject, NSApplicationDelegate, NSTextFieldDelegate {
    let window = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 640, height: 420), styleMask: [.titled], backing: .buffered, defer: false)
    let pad = Pad(frame: NSRect(x: 20, y: 20, width: 300, height: 200))
    let strip = Strip(frame: NSRect(x: 340, y: 300, width: 280, height: 40))
    let field = NSTextField(frame: NSRect(x: 340, y: 240, width: 280, height: 24))
    let password = NSSecureTextField(frame: NSRect(x: 340, y: 200, width: 280, height: 24))
    let send = NSButton(title: "Send", target: nil, action: nil)
    var animation: Timer?
    /// A second window, away from the first, whose strip "animate-other" changes with every display refresh.
    let other = NSWindow(contentRect: NSRect(x: 0, y: 0, width: 200, height: 60), styleMask: [.borderless],
                         backing: .buffered, defer: false)
    let otherStrip = Strip(frame: NSRect(x: 0, y: 0, width: 200, height: 60))
    /// A panel that can take the keyboard without making this app the active one, like AgentHub's assistant bar.
    let panel = NSPanel(contentRect: NSRect(x: 0, y: 0, width: 320, height: 80), styleMask: [.titled, .nonactivatingPanel],
                        backing: .buffered, defer: false)
    let panelField = NSTextField(frame: NSRect(x: 20, y: 25, width: 280, height: 24))

    /// Keeps macOS from napping this app when another one is in front, which would hold back its drawing.
    var awake: NSObjectProtocol?

    func applicationDidFinishLaunching(_ notification: Notification) {
        awake = ProcessInfo.processInfo.beginActivity(options: [.userInitiated, .latencyCritical], reason: "device tests")
        window.title = "AgentHub device test"
        window.level = .floating
        let content = window.contentView!
        // Pad and strip use flipped coordinates of their own; the content view's origin is bottom left.
        pad.frame = NSRect(x: 20, y: 180, width: 300, height: 220)
        for view in [pad, strip, field, password, send] as [NSView] { content.addSubview(view) }
        field.placeholderString = "Name"
        field.delegate = self
        password.stringValue = "hunter2"
        password.placeholderString = "Password"
        send.frame = NSRect(x: 340, y: 150, width: 120, height: 32)
        send.bezelStyle = .rounded
        send.keyEquivalent = "\r"
        send.target = self
        send.action = #selector(sendPressed)
        window.setFrameTopLeftPoint(NSPoint(x: 120, y: (NSScreen.screens.first?.frame.maxY ?? 900) - 80))
        window.makeKeyAndOrderFront(nil)
        NSApp.activate(ignoringOtherApps: true)
        window.makeFirstResponder(field)
        DispatchQueue.main.asyncAfter(deadline: .now() + 1.0) { self.ready() }
        Thread.detachNewThread { self.readCommands() }
    }

    func ready() {
        emit([
            "ev": "ready", "window": window.windowNumber, "key": window.isKeyWindow, "active": NSApp.isActive, "scale": Double(window.backingScaleFactor),
            "pad": globalFrame(of: pad), "strip": globalFrame(of: strip), "field": globalFrame(of: field),
            "password": globalFrame(of: password), "send": globalFrame(of: send),
        ])
    }

    @objc func sendPressed() { emit(["ev": "send"]) }

    func controlTextDidChange(_ notification: Notification) {
        if (notification.object as? NSTextField) === panelField {
            emit(["ev": "paneltext", "value": panelField.stringValue])
        } else {
            emit(["ev": "text", "value": field.stringValue])
        }
    }

    func readCommands() {
        while let line = readLine() {
            DispatchQueue.main.async { self.run(line.trimmingCharacters(in: .whitespaces)) }
        }
        DispatchQueue.main.async { NSApp.terminate(nil) }
    }

    func run(_ command: String) {
        switch command {
        case "flash":
            strip.on.toggle()
            strip.needsDisplay = true
            strip.displayIfNeeded()
            CATransaction.flush()
            // Host time, the clock ScreenCaptureKit's display times use too.
            emit(["ev": "flashed", "drawn": CACurrentMediaTime()])
        case _ where command.hasPrefix("pad "):
            guard let state = Int(command.dropFirst(4)), padColours.indices.contains(state) else {
                emit(["ev": "unknown", "command": command])
                return
            }
            pad.paint(state)
            emit(["ev": "painted", "state": state])
        case "animate":
            // The strip changes with every display refresh, as a playing video would.
            animate(strip)
        case "animate-other":
            other.contentView = otherStrip
            other.level = .floating
            let bottom = NSScreen.screens.first?.frame.minY ?? 0
            other.setFrameOrigin(NSPoint(x: (NSScreen.screens.first?.frame.maxX ?? 1000) - 260, y: bottom + 60))
            other.orderFrontRegardless()
            animate(otherStrip)
        case "still":
            animation?.invalidate()
            animation = nil
            other.orderOut(nil)
            emit(["ev": "still"])
        case "panel":
            panel.becomesKeyOnlyIfNeeded = false
            panel.level = .floating
            panel.contentView?.addSubview(panelField)
            panelField.delegate = self
            panel.setFrameTopLeftPoint(NSPoint(x: 600, y: (NSScreen.screens.first?.frame.maxY ?? 900) - 80))
            panel.makeKeyAndOrderFront(nil)
            panel.makeFirstResponder(panelField)
            DispatchQueue.main.asyncAfter(deadline: .now() + 0.5) {
                emit(["ev": "panel", "panelKey": self.panel.isKeyWindow, "active": NSApp.isActive,
                      "hasKeyWindow": NSApp.keyWindow != nil])
            }
        case "field": emit(["ev": "field", "value": field.stringValue])
        case "focus-field": window.makeFirstResponder(field)
        case "focus-pad": window.makeFirstResponder(pad)
        case "quit": NSApp.terminate(nil)
        default: emit(["ev": "unknown", "command": command])
        }
    }

    /// Changes `view` with every display refresh, as a playing video would.
    func animate(_ view: Strip) {
        animation?.invalidate()
        let timer = Timer(timeInterval: 1.0 / 60.0, repeats: true) { _ in
            view.on.toggle()
            view.needsDisplay = true
        }
        RunLoop.main.add(timer, forMode: .common)
        animation = timer
        emit(["ev": "animating"])
    }
}

let app = NSApplication.shared
let controller = Controller()
app.delegate = controller
app.setActivationPolicy(.regular)
app.run()
