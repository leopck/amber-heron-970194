#if DEBUG
import AgentHubKit
import UIKit

/// Records frame times while the chat list scrolls, for the scrolling UI test (launch argument
/// `-AgentHubFrameLog YES`, debug builds only). The summary is the accessibility value of a hidden element
/// `frame-stats`, which the test reads.
@MainActor
final class FrameRecorder {
    private var stats = FrameStats()
    private var link: CADisplayLink?
    private var lastTimestamp: CFTimeInterval?
    private let report = UIView()

    init(reportingIn view: UIView) {
        report.isAccessibilityElement = true
        report.accessibilityIdentifier = "frame-stats"
        report.frame = CGRect(x: 0, y: 0, width: 1, height: 1)
        report.isUserInteractionEnabled = false
        view.addSubview(report)
        publish()
    }

    func start() {
        lastTimestamp = nil
        if link == nil {
            let link = CADisplayLink(target: self, selector: #selector(tick))
            link.add(to: .main, forMode: .common)
            self.link = link
        }
        link?.isPaused = false
    }

    func pause() {
        link?.isPaused = true
        lastTimestamp = nil
        publish()
    }

    @objc private func tick(_ link: CADisplayLink) {
        if let lastTimestamp { stats.record(intervalSeconds: link.timestamp - lastTimestamp) }
        lastTimestamp = link.timestamp
    }

    private func publish() {
        let budget = 1 / Double(max(1, UIScreen.main.maximumFramesPerSecond))
        report.accessibilityValue = stats.summary(budgetSeconds: budget)
    }
}
#endif
