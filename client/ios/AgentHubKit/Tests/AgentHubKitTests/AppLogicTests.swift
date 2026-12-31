import Foundation
import Testing
@testable import AgentHubKit

struct BroadcastLeaseTests {
    let start = Date(timeIntervalSince1970: 1_000_000)

    @Test func noHeartbeatMeansTheAppHoldsTheConnection() {
        #expect(!BroadcastLease(lastHeartbeat: nil).isHeld(at: start))
    }

    @Test func aRecentHeartbeatHoldsTheConnection() {
        #expect(BroadcastLease(lastHeartbeat: start).isHeld(at: start.addingTimeInterval(BroadcastLease.heartbeatInterval)))
    }

    @Test func aKilledExtensionLosesTheConnection() {
        #expect(!BroadcastLease(lastHeartbeat: start).isHeld(at: start.addingTimeInterval(BroadcastLease.staleAfter)))
    }

    @Test func heartbeatAndReleaseGoThroughTheSharedDefaults() throws {
        let suite = "AgentHubKitTests.\(UUID().uuidString)"
        let defaults = try #require(UserDefaults(suiteName: suite))
        defer { defaults.removePersistentDomain(forName: suite) }
        BroadcastLease.beat(at: start, in: defaults)
        #expect(BroadcastLease(defaults: defaults).isHeld(at: start.addingTimeInterval(1)))
        BroadcastLease.release(in: defaults)
        #expect(!BroadcastLease(defaults: defaults).isHeld(at: start.addingTimeInterval(1)))
    }
}

struct FrameScalingTests {
    @Test func anIPhoneScreenIsHalved() {
        #expect(FrameScaling.scaledSize(of: PixelSize(width: 1179, height: 2556)) == PixelSize(width: 590, height: 1280))
    }

    @Test func aSmallScreenKeepsItsSizeButBecomesEven() {
        #expect(FrameScaling.scaledSize(of: PixelSize(width: 641, height: 1137)) == PixelSize(width: 640, height: 1136))
    }

    @Test func landscapeIsLimitedOnItsWidth() {
        let size = FrameScaling.scaledSize(of: PixelSize(width: 2796, height: 1290))
        #expect(size.width == 1280 && size.height % 2 == 0 && abs(size.height - 590) <= 1)
    }

    @Test func throttleLetsThroughOneFramePerInterval() {
        var throttle = FrameThrottle(framesPerSecond: 20)
        let taken = stride(from: 0.0, to: 1.0, by: 1.0 / 60).filter { throttle.shouldTake(at: $0) }
        #expect(taken.count == 20)
    }

    @Test func throttleRestartsWhenTheClockGoesBack() {
        var throttle = FrameThrottle(framesPerSecond: 10)
        let first = throttle.shouldTake(at: 50)
        let afterClockReset = throttle.shouldTake(at: 1)
        #expect(first && afterClockReset)
    }
}

struct RouteTests {
    @Test func conversationPathsLeadToTheConversation() {
        #expect(AppRoute(path: "/p/abc/c/def") == .conversation(project: "abc", conversation: "def"))
    }

    @Test func houseAndUnknownPaths() {
        #expect(AppRoute(path: "/house/") == .house)
        #expect(AppRoute(path: "/") == .home)
        #expect(AppRoute(path: "/p/abc") == .home)
    }

    @Test func pushPayloadCarriesRouteAndNotification() {
        let payload = PushPayload(userInfo: ["aps": ["alert": ["title": "x"]], "url": "/p/1/c/2", "notificationId": "n9"])
        #expect(payload == PushPayload(route: .conversation(project: "1", conversation: "2"), notificationID: "n9"))
    }

    @Test func pushTokenIsLowercaseHex() {
        #expect(PushToken.hex(Data([0x00, 0xAB, 0x10, 0xFF])) == "00ab10ff")
    }
}

struct ServerAddressTests {
    @Test func aBareNameGetsHTTPS() throws {
        #expect(try ServerAddress.parse("  agenthub.example.com/p/1 ") == URL(string: "https://agenthub.example.com"))
    }

    @Test func localAddressesGetHTTP() throws {
        #expect(try ServerAddress.parse("192.168.1.20:3000") == URL(string: "http://192.168.1.20:3000"))
        #expect(try ServerAddress.parse("localhost:3000") == URL(string: "http://localhost:3000"))
        #expect(try ServerAddress.parse("studio.local") == URL(string: "http://studio.local"))
    }

    @Test func aTypedSchemeIsKept() throws {
        #expect(try ServerAddress.parse("http://agenthub.example.com/") == URL(string: "http://agenthub.example.com"))
    }

    @Test func badInputIsNamed() {
        #expect(throws: ServerAddressError.empty) { try ServerAddress.parse("   ") }
        #expect(throws: ServerAddressError.unsupportedScheme("ftp")) { try ServerAddress.parse("ftp://x") }
    }
}

struct AttachmentTrayTests {
    @Test func anEleventhFileIsRefused() throws {
        var tray = AttachmentTray()
        for index in 0..<AttachmentTray.limit { try tray.add(name: "f\(index)", sizeBytes: 1) }
        #expect(throws: AttachmentTrayError.tooMany(limit: 10)) { try tray.add(name: "one more", sizeBytes: 1) }
    }

    @Test func onlyUploadedFilesAreSentAndFailedOnesStay() throws {
        var tray = AttachmentTray()
        let a = try tray.add(name: "a", sizeBytes: 10)
        let b = try tray.add(name: "b", sizeBytes: 10)
        #expect(tray.isUploading)
        tray.progress(a, sentBytes: 5)
        tray.uploaded(a, attachmentID: "att-a")
        tray.failed(b, message: "disk full")
        tray.progress(b, sentBytes: 9)
        #expect(!tray.isUploading)
        #expect(tray.attachmentIDs == ["att-a"])
        tray.clearSent()
        #expect(tray.items.map(\.name) == ["b"])
        #expect(tray.items.first?.state == .failed(message: "disk full"))
    }
}

struct AgentApprovalTests {
    @Test func agentTextBecomesOneLineOfPlainText() {
        let text = "Claude\n\u{202E}evil\u{0007}\t  task"
        #expect(AgentApproval.plainText(text, maxLength: 100) == "Claude evil task")
    }

    @Test func longTextIsCut() {
        let text = String(repeating: "a", count: 500)
        let plain = AgentApproval.plainText(text, maxLength: AgentApproval.maxTaskLength)
        #expect(plain.count == AgentApproval.maxTaskLength && plain.hasSuffix("…"))
    }
}
