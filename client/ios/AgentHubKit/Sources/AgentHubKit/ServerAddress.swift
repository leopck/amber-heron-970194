import Foundation

public enum ServerAddressError: Error, Equatable, LocalizedError {
    case empty
    case unsupportedScheme(String)
    case noHost

    public var errorDescription: String? {
        switch self {
        case .empty: "Enter the address of your AgentHub."
        case .unsupportedScheme(let scheme): "\(scheme):// is not a web address. Use https://."
        case .noHost: "That address has no server name."
        }
    }
}

/// Reads what a person types as their server's address. A bare name gets https; plain http is kept only when typed,
/// or for addresses that cannot have a certificate: localhost, an IP address, a `.local` name.
public enum ServerAddress {
    public static func parse(_ input: String) throws(ServerAddressError) -> URL {
        let trimmed = input.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw .empty }
        let typedScheme = trimmed.range(of: "://").map { String(trimmed[..<$0.lowerBound]).lowercased() }
        if let typedScheme, typedScheme != "http", typedScheme != "https" { throw .unsupportedScheme(typedScheme) }
        let withScheme = typedScheme == nil ? "https://\(trimmed)" : trimmed
        guard var components = URLComponents(string: withScheme), let host = components.host, !host.isEmpty else {
            throw .noHost
        }
        if typedScheme == nil, isLocal(host) { components.scheme = "http" }
        components.path = ""
        components.query = nil
        components.fragment = nil
        guard let url = components.url else { throw .noHost }
        return url
    }

    private static func isLocal(_ host: String) -> Bool {
        let lowered = host.lowercased()
        if lowered == "localhost" || lowered.hasSuffix(".local") { return true }
        if lowered.contains(":") { return true } // IPv6 literal
        return lowered.split(separator: ".").count == 4 && lowered.allSatisfy { $0.isNumber || $0 == "." }
    }
}
