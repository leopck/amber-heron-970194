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
    @Test func addsHTTPSWhenNoSchemeIsTyped() throws {
        #expect(try ServerAddress.parse("  hub.example.invalid ") == URL(string: "https://hub.example.invalid/"))
        #expect(try ServerAddress.parse("hub.example.invalid:8443/") == URL(string: "https://hub.example.invalid:8443/"))
    }

    @Test(arguments: [
        "http://localhost:3000", "http://127.0.0.1:3000", "http://10.20.30.4", "http://172.20.0.5",
        "http://192.168.77.20:8080", "http://169.254.77.7", "http://100.64.77.7", "http://[::1]:3000",
        "http://[fd12:3456::1]", "http://[fe80::1]", "http://agenthub-test:8080", "http://agenthub-test.local",
        "http://[::ffff:192.168.77.1]",
    ])
    func allowsPlainHTTPOnPrivateNetworks(_ address: String) throws {
        #expect(try ServerAddress.parse(address).scheme == "http")
    }

    @Test(arguments: [
        "http://hub.example.invalid", "http://203.0.113.7", "http://100.128.0.1", "http://[2001:db8::1]",
        "http://172.32.0.1", "http://[::ffff:203.0.113.7]",
    ])
    func refusesPlainHTTPOnPublicAddresses(_ address: String) {
        #expect(throws: ServerAddressError.publicHTTP) { try ServerAddress.parse(address) }
    }

    @Test func refusesOtherSchemesAndAnythingBeyondTheOrigin() {
        #expect(throws: ServerAddressError.empty) { try ServerAddress.parse("") }
        #expect(throws: ServerAddressError.unsupportedScheme) { try ServerAddress.parse("ftp://hub.example.invalid") }
        #expect(throws: ServerAddressError.invalid) { try ServerAddress.parse("https://") }
        #expect(throws: ServerAddressError.notAnOrigin) { try ServerAddress.parse("https://hub.example.invalid/chat") }
        #expect(throws: ServerAddressError.notAnOrigin) { try ServerAddress.parse("https://person:secret@example.invalid") }
        #expect(throws: ServerAddressError.notAnOrigin) { try ServerAddress.parse("https://hub.example.invalid/?x=1") }
    }

    @Test func chatLinksOpenOnlyWebAddressesResolvedAgainstTheServer() throws {
        let server = try #require(URL(string: "https://hub.example.invalid/"))
        #expect(ServerAddress.linkTarget(try #require(URL(string: "/api/files/a.txt")), server: server)
            == URL(string: "https://hub.example.invalid/api/files/a.txt"))
        #expect(ServerAddress.linkTarget(try #require(URL(string: "https://other.example.invalid/x")), server: server) != nil)
        #expect(ServerAddress.linkTarget(try #require(URL(string: "javascript:alert(1)")), server: server) == nil)
        #expect(ServerAddress.linkTarget(try #require(URL(string: "tel:123")), server: server) == nil)
        #expect(ServerAddress.linkTarget(try #require(URL(string: "file:///etc/hosts")), server: server) == nil)
    }

    @Test func loginPagesLoadOverHTTPSOrOnPrivateNetworksOnly() throws {
        #expect(ServerAddress.mayLoad(try #require(URL(string: "https://team.cloudflareaccess.com/login"))))
        #expect(ServerAddress.mayLoad(try #require(URL(string: "http://192.168.1.20:3000/"))))
        #expect(!ServerAddress.mayLoad(try #require(URL(string: "http://accounts.example.invalid/login"))))
        #expect(!ServerAddress.mayLoad(try #require(URL(string: "javascript:alert(1)"))))
    }

    @Test func onlyFramesAPageWritesItselfCountAsInline() throws {
        #expect(ServerAddress.isInlineFrame(try #require(URL(string: "about:blank"))))
        #expect(ServerAddress.isInlineFrame(try #require(URL(string: "about:srcdoc"))))
        #expect(!ServerAddress.isInlineFrame(try #require(URL(string: "https://team.cloudflareaccess.com/login"))))
        #expect(!ServerAddress.isInlineFrame(try #require(URL(string: "javascript:alert(1)"))))
    }

    @Test func onlyCloudflaresOwnHostCountsAsItsCheck() throws {
        #expect(ServerAddress.isCloudflareCheck(try #require(URL(string: "https://challenges.cloudflare.com/cdn-cgi/challenge-platform/turnstile"))))
        #expect(!ServerAddress.isCloudflareCheck(try #require(URL(string: "http://challenges.cloudflare.com/"))))
        #expect(!ServerAddress.isCloudflareCheck(try #require(URL(string: "https://challenges.cloudflare.com.example.invalid/"))))
    }

    @Test func plainHTTPIsMarkedUnencrypted() throws {
        #expect(ServerAddress.isUnencrypted(try ServerAddress.parse("http://192.168.1.20:3000")))
        #expect(!ServerAddress.isUnencrypted(try ServerAddress.parse("hub.example.invalid")))
    }

    @Test func sameOriginComparesSchemeHostAndPort() throws {
        let server = try #require(URL(string: "https://hub.example.invalid/"))
        #expect(ServerAddress.isSameOrigin(try #require(URL(string: "https://hub.example.invalid:443/house/")), as: server))
        #expect(!ServerAddress.isSameOrigin(try #require(URL(string: "http://hub.example.invalid/house/")), as: server))
        #expect(!ServerAddress.isSameOrigin(try #require(URL(string: "https://evil.example.invalid/")), as: server))
        #expect(!ServerAddress.isSameOrigin(try #require(URL(string: "https://hub.example.invalid:8443/")), as: server))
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

struct AppKeyProblemTests {
    @Test func aStopWithoutAKeyAsksForOneAndWithAKeySaysItIsWrong() {
        #expect(AppKeyProblem(appKeySent: false) == .needed)
        #expect(AppKeyProblem(appKeySent: true) == .rejected)
        #expect(AppKeyProblem.rejected.explanation.contains("wrong"))
    }
}
