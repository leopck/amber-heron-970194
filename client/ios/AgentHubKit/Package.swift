// swift-tools-version: 6.0
// Logic of the iPhone app that needs neither UIKit nor the Rust core, so `swift test` checks it on a Mac.
import PackageDescription

let package = Package(
    name: "AgentHubKit",
    platforms: [.iOS(.v17), .macOS(.v14)],
    products: [.library(name: "AgentHubKit", targets: ["AgentHubKit"])],
    targets: [
        .target(name: "AgentHubKit"),
        .testTarget(name: "AgentHubKitTests", dependencies: ["AgentHubKit"]),
    ]
)
