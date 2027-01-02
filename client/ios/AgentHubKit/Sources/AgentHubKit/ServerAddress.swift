import Foundation

public enum ServerAddressError: Error, Equatable, LocalizedError {
    case empty
    case invalid
    case unsupportedScheme
    case publicHTTP
    case notAnOrigin

    public var errorDescription: String? {
        switch self {
        case .empty: "Enter the server's address."
        case .invalid: "This is not a web address."
        case .unsupportedScheme: "The address must start with https:// (or http:// on a private network)."
        case .publicHTTP: "Plain http:// is only allowed for addresses on a private network; use https://."
        case .notAnOrigin: "Enter only the server's address, without a page, query or login in it."
        }
    }
}

/// The server address typed on the sign-in screen, by the same rule as the desktop and Android apps: https is
/// required, except on addresses only a private network reaches, where plain http is allowed (the password then
/// crosses that network unencrypted).
public enum ServerAddress {
    public static func parse(_ typed: String) throws(ServerAddressError) -> URL {
        let trimmed = typed.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { throw .empty }
        let withScheme = trimmed.contains("://") ? trimmed : "https://\(trimmed)"
        guard let components = URLComponents(string: withScheme), let host = components.host, !host.isEmpty else {
            throw .invalid
        }
        switch components.scheme?.lowercased() {
        case "https": break
        case "http" where isPrivate(host: host): break
        case "http": throw .publicHTTP
        default: throw .unsupportedScheme
        }
        let hasExtras = components.user != nil || components.password != nil || components.query != nil
            || components.fragment != nil || !["", "/"].contains(components.path)
        guard !hasExtras else { throw .notAnOrigin }
        var origin = components
        origin.path = "/"
        guard let url = origin.url else { throw .invalid }
        return url
    }

    /// Loopback, private and link-local ranges, the shared address space 100.64.0.0/10 (carrier NAT, Tailscale),
    /// unique-local IPv6, `localhost`, mDNS names (`*.local`) and single-label names, which no public DNS answers.
    static func isPrivate(host rawHost: String) -> Bool {
        let host = rawHost.trimmingCharacters(in: CharacterSet(charactersIn: "[]")).lowercased()
        if let v4 = ipv4(host) { return isPrivate(v4) }
        if host.contains(":") { return isPrivateV6(host) }
        let name = host.hasSuffix(".") ? String(host.dropLast()) : host
        return name == "localhost" || name.hasSuffix(".localhost") || name.hasSuffix(".local") || !name.contains(".")
    }

    private static func ipv4(_ text: String) -> [UInt8]? {
        let parts = text.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4 else { return nil }
        let octets = parts.compactMap { UInt8($0) }
        return octets.count == 4 ? octets : nil
    }

    private static func isPrivate(_ ip: [UInt8]) -> Bool {
        let (a, b) = (ip[0], ip[1])
        return a == 127 || a == 10 || (a == 172 && (16...31).contains(b)) || (a == 192 && b == 168)
            || (a == 169 && b == 254) || (a == 100 && (64...127).contains(b))
    }

    private static func isPrivateV6(_ host: String) -> Bool {
        var address = in6_addr()
        guard inet_pton(AF_INET6, host, &address) == 1 else { return false }
        let bytes = withUnsafeBytes(of: address) { Array($0) }
        if bytes[0..<10].allSatisfy({ $0 == 0 }) && bytes[10] == 0xff && bytes[11] == 0xff {
            return isPrivate(Array(bytes[12..<16]))
        }
        let isLoopback = bytes[0..<15].allSatisfy { $0 == 0 } && bytes[15] == 1
        return isLoopback || (bytes[0] & 0xfe) == 0xfc || (bytes[0] == 0xfe && (bytes[1] & 0xc0) == 0x80)
    }

    /// Whether a page may be loaded: https anywhere, plain http only on a private network (a login page over plain
    /// http on the internet could be read or changed on the way).
    public static func mayLoad(_ url: URL) -> Bool {
        switch url.scheme?.lowercased() {
        case "https": true
        case "http": url.host().map { isPrivate(host: $0) } ?? false
        default: false
        }
    }

    /// Frames a page writes itself: about:blank and about:srcdoc load nothing from the network. Sign-in pages and
    /// Cloudflare's browser check are built from them.
    public static func isInlineFrame(_ url: URL) -> Bool {
        ["about:blank", "about:srcdoc"].contains(url.absoluteString.lowercased())
    }

    /// The frame of Cloudflare's browser check, which may stand in front of the server's pages.
    public static func isCloudflareCheck(_ url: URL) -> Bool {
        url.scheme?.lowercased() == "https" && url.host()?.lowercased() == "challenges.cloudflare.com"
    }

    /// The password and login travel unencrypted to this address.
    public static func isUnencrypted(_ url: URL) -> Bool {
        url.scheme?.lowercased() == "http"
    }

    /// Where a link in a chat answer may lead: http(s) only, relative links resolved against the server.
    public static func linkTarget(_ link: URL, server: URL) -> URL? {
        let resolved = URL(string: link.relativeString, relativeTo: server)?.absoluteURL
        guard let resolved, ["http", "https"].contains(resolved.scheme?.lowercased() ?? "") else { return nil }
        return resolved
    }

    /// Whether `url` has the server's origin (scheme, host, port).
    public static func isSameOrigin(_ url: URL, as server: URL) -> Bool {
        url.scheme?.lowercased() == server.scheme?.lowercased() && url.host()?.lowercased() == server.host()?.lowercased()
            && effectivePort(url) == effectivePort(server)
    }

    private static func effectivePort(_ url: URL) -> Int? {
        url.port ?? (url.scheme?.lowercased() == "https" ? 443 : url.scheme?.lowercased() == "http" ? 80 : nil)
    }
}
