import os

enum Log {
    static let app = Logger(subsystem: "AgentHub", category: "app")
    static let broadcast = Logger(subsystem: "AgentHub", category: "broadcast")
}
