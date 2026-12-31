import XCTest

/// Walks through the app against a running AgentHub (the stand-in in client/ci, or a local server) and keeps a
/// screenshot of every screen. The server and login come from the environment; xcodebuild passes variables prefixed
/// with TEST_RUNNER_ on to the test, e.g. TEST_RUNNER_AGENTHUB_SERVER=http://localhost:8787.
final class ScreenshotTests: XCTestCase {
    private var app: XCUIApplication!

    override func setUpWithError() throws {
        continueAfterFailure = false
        let environment = ProcessInfo.processInfo.environment
        guard let server = environment["AGENTHUB_SERVER"], let username = environment["AGENTHUB_USERNAME"],
              let password = environment["AGENTHUB_PASSWORD"] else {
            throw XCTSkip("Set TEST_RUNNER_AGENTHUB_SERVER, TEST_RUNNER_AGENTHUB_USERNAME and TEST_RUNNER_AGENTHUB_PASSWORD")
        }
        app = XCUIApplication()
        app.launchArguments = ["-AgentHubResetLogin", "YES", "-AgentHubFrameLog", "YES"]
        // After signing in, iOS offers to save the password and asks to allow notifications, at any moment and over
        // the app: decline the first, allow the second.
        addUIInterruptionMonitor(withDescription: "system alerts after signing in") { alert in
            for answer in ["Not Now", "Allow"] where alert.buttons[answer].exists {
                alert.buttons[answer].tap()
                return true
            }
            return false
        }
        app.launch()
        signIn(server: server, username: username, password: password)
    }

    func testScreens() throws {
        let projects = element("projects")
        XCTAssertTrue(projects.waitForExistence(timeout: 20), "the projects list appears after signing in")
        snapshot("1-projects")

        tapRow("Demo", opens: "Welcome")
        tapRow("Welcome")
        XCTAssertTrue(element("question-card").waitForExistence(timeout: 30),
                      "the conversation with a question shows the question card")
        snapshot("2-question")
        if UIDevice.current.userInterfaceIdiom == .pad {
            XCUIDevice.shared.orientation = .landscapeLeft
            sleep(1)
            snapshot("2-question-landscape")
            XCUIDevice.shared.orientation = .portrait
            sleep(1)
        }

        goBackToConversations()
        tapRow("Long conversation")
        let chat = app.collectionViews["chat"]
        XCTAssertTrue(chat.waitForExistence(timeout: 15))
        chat.swipeDown(velocity: .fast)
        chat.swipeDown(velocity: .fast)
        snapshot("3-long-conversation")

        app.buttons["Devices"].firstMatch.tap()
        XCTAssertTrue(app.staticTexts["Stand-in desktop"].waitForExistence(timeout: 15), "the stand-in desktop is listed")
        snapshot("4-devices")

        app.staticTexts["Stand-in desktop"].tap()
        XCTAssertTrue(element("Remote screen").waitForExistence(timeout: 15), "the remote screen opens")
        sleep(1)
        element("Remote screen").tap()
        snapshot("5-remote-screen")
    }

    /// A server behind Cloudflare's browser check: signing in is stopped and the app asks for the app key; with the
    /// key, signing in works. Runs against a stand-in started with STANDIN_APP_KEY (TEST_RUNNER_AGENTHUB_KEYED_SERVER
    /// and TEST_RUNNER_AGENTHUB_APP_KEY).
    func testSigningInPastCloudflaresBrowserCheck() throws {
        let environment = ProcessInfo.processInfo.environment
        guard let keyedServer = environment["AGENTHUB_KEYED_SERVER"], !keyedServer.isEmpty,
              let appKey = environment["AGENTHUB_APP_KEY"], !appKey.isEmpty else {
            throw XCTSkip("Set TEST_RUNNER_AGENTHUB_KEYED_SERVER and TEST_RUNNER_AGENTHUB_APP_KEY")
        }
        app.terminate()
        app.launch()
        let username = environment["AGENTHUB_USERNAME"] ?? "", password = environment["AGENTHUB_PASSWORD"] ?? ""
        fillSignIn(server: keyedServer, username: username, password: password)
        app.buttons["sign-in"].tap()
        let keyField = app.secureTextFields["app-key"]
        XCTAssertTrue(keyField.waitForExistence(timeout: 20), "the app asks for the app key")
        snapshot("7-app-key-asked")
        keyField.tap()
        keyField.typeText(appKey)
        // Address, name and password are still filled in from the first try.
        app.buttons["sign-in"].tap()
        XCTAssertTrue(element("projects").waitForExistence(timeout: 20), "signing in works with the key")
        snapshot("8-signed-in-with-app-key")
    }

    /// Flicks through the long conversation and records frame times and hitches (Xcode's scrolling metric). On a
    /// simulator the numbers show the app's own work per frame, not what a real iPhone's display would show.
    func testScrollingALongConversation() throws {
        XCTAssertTrue(element("projects").waitForExistence(timeout: 20))
        tapRow("Demo", opens: "Long conversation")
        tapRow("Long conversation")
        let chat = app.collectionViews["chat"]
        XCTAssertTrue(chat.waitForExistence(timeout: 15))
        let options = XCTMeasureOptions()
        options.iterationCount = 3
        measure(metrics: [XCTOSSignpostMetric.scrollingAndDecelerationMetric], options: options) {
            chat.swipeDown(velocity: .fast)
            chat.swipeDown(velocity: .fast)
            chat.swipeUp(velocity: .fast)
        }
        let frames = XCTAttachment(string: element("frame-stats").value as? String ?? "no frame report")
        frames.name = "frame-times"
        frames.lifetime = .keepAlways
        add(frames)
        snapshot("6-long-conversation-after-flicks")
    }

    private func signIn(server: String, username: String, password: String) {
        fillSignIn(server: server, username: username, password: password)
        snapshot("0-sign-in")
        app.buttons["sign-in"].tap()
        allowNotifications()
    }

    private func fillSignIn(server: String, username: String, password: String) {
        let serverField = app.textFields["server"]
        XCTAssertTrue(serverField.waitForExistence(timeout: 20), "the sign-in screen appears")
        serverField.tap()
        serverField.typeText(server)
        app.textFields["username"].tap()
        app.textFields["username"].typeText(username)
        app.secureTextFields["password"].tap()
        app.secureTextFields["password"].typeText(password)
    }

    /// After signing in the app asks to send notifications; the system's alert belongs to SpringBoard.
    private func allowNotifications() {
        let allow = XCUIApplication(bundleIdentifier: "com.apple.springboard").buttons["Allow"]
        if allow.waitForExistence(timeout: 10) { allow.tap() }
    }

    /// iPhone: back to the list. iPad in portrait: the conversation fills the screen, the sidebar button brings
    /// the lists back.
    private func goBackToConversations() {
        if UIDevice.current.userInterfaceIdiom == .pad {
            let sidebar = app.buttons["Show Sidebar"]
            if sidebar.exists { sidebar.tap() }
        } else {
            app.navigationBars.buttons.element(boundBy: 0).tap()
        }
        XCTAssertTrue(element("Long conversation").waitForExistence(timeout: 10), "the conversations list is back")
    }

    /// Taps the middle of a list row. XCUITest's own hit check can refuse a row while the list is still settling after
    /// a navigation; a tap on its middle is what a person does.
    /// A system alert answered by the interruption monitor swallows the tap that triggered it, so a tap whose
    /// result (`opens`) does not appear is tried once more.
    private func tapRow(_ identifier: String, opens next: String? = nil) {
        let row = element(identifier)
        XCTAssertTrue(row.waitForExistence(timeout: 15), "\(identifier) is listed")
        row.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
        guard let next, !element(next).waitForExistence(timeout: 5), row.exists else { return }
        row.coordinate(withNormalizedOffset: CGVector(dx: 0.5, dy: 0.5)).tap()
    }

    private func element(_ identifier: String) -> XCUIElement {
        app.descendants(matching: .any)[identifier].firstMatch
    }

    private func snapshot(_ name: String) {
        let attachment = XCTAttachment(screenshot: XCUIScreen.main.screenshot())
        let idiom = UIDevice.current.userInterfaceIdiom == .pad ? "ipad" : "iphone"
        let appearance = ProcessInfo.processInfo.environment["AGENTHUB_APPEARANCE"] ?? "light"
        attachment.name = "\(idiom)-\(appearance)-\(name)"
        attachment.lifetime = .keepAlways
        add(attachment)
    }
}
