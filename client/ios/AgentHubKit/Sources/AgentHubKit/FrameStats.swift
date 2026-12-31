import Foundation

/// Frame times while a list scrolls: the intervals between display refreshes the main thread kept up with. A frame
/// longer than the display's interval means one or more refreshes were missed.
public struct FrameStats: Equatable, Sendable {
    private var intervals: [Double] = []

    public init() {}

    public mutating func record(intervalSeconds: Double) {
        intervals.append(intervalSeconds)
    }

    public var count: Int { intervals.count }

    /// One line for a test report, times in milliseconds; `budget` is the display's frame interval.
    public func summary(budgetSeconds: Double) -> String {
        guard !intervals.isEmpty else { return "no frames" }
        let sorted = intervals.sorted()
        let late = intervals.filter { $0 > budgetSeconds * 1.5 }.count
        func ms(_ value: Double) -> String { String(format: "%.1f", value * 1000) }
        return "frames \(sorted.count), median \(ms(percentile(sorted, 0.5))) ms, p95 \(ms(percentile(sorted, 0.95))) ms, "
            + "max \(ms(sorted[sorted.count - 1])) ms, over 1.5x budget \(late)"
    }

    private func percentile(_ sorted: [Double], _ fraction: Double) -> Double {
        sorted[min(sorted.count - 1, Int((Double(sorted.count - 1) * fraction).rounded()))]
    }
}
