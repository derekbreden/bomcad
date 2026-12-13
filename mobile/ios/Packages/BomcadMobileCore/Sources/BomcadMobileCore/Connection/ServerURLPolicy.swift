import CryptoKit
import Foundation

/// Transport security classification for a validated Bomcad server URL.
public enum ServerTransportClass: String, Equatable, Hashable, Sendable, Codable {
    /// Standard encrypted `https://` server (including E2EE paired relay at `https://bomcad.com/remote`).
    case trustedHTTPS
    /// Local device loopback (`http://localhost`, `http://127.0.0.1`, `http://[::1]`).
    case localLoopback
    /// Private LAN / mDNS HTTP server (`http://192.168.x.x:3480`, `http://10.x.x.x:3480`,
    /// `http://172.16-31.x.x:3480`, `http://*.local:3480`) requiring explicit user trust confirmation
    /// AND bearer token authentication before connecting.
    case localNetworkHTTP
}

/// Canonical web origin (`scheme://host[:port]`) used for strict confinement of
/// API calls, `WKWebView` navigations, redirects, script bridge messages, and downloads.
public struct ServerOrigin: Equatable, Hashable, Sendable, Codable {
    public let scheme: String
    public let host: String
    public let port: Int

    public init(scheme: String, host: String, port: Int) {
        self.scheme = scheme.lowercased()
        self.host = Self.normalizeHost(host)
        self.port = port
    }

    public init?(url: URL) {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: true),
              let rawScheme = components.scheme?.lowercased(),
              rawScheme == "https" || rawScheme == "http",
              let rawHost = components.host, !rawHost.isEmpty
        else {
            return nil
        }
        let defaultPort = rawScheme == "https" ? 443 : 80
        let resolvedPort = components.port ?? defaultPort
        guard (1...65535).contains(resolvedPort) else { return nil }
        self.init(scheme: rawScheme, host: rawHost, port: resolvedPort)
    }

    public var isLoopback: Bool {
        ServerURLPolicy.isLoopbackHost(host)
    }

    public var isLocalNetworkHost: Bool {
        ServerURLPolicy.isLocalNetworkHost(host)
    }

    public var displayString: String {
        let defaultPort = scheme == "https" ? 443 : 80
        let formattedHost = host.contains(":") && !host.hasPrefix("[") ? "[\(host)]" : host
        if port == defaultPort {
            return "\(scheme)://\(formattedHost)"
        }
        return "\(scheme)://\(formattedHost):\(port)"
    }

    private static func normalizeHost(_ raw: String) -> String {
        var cleaned = raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if cleaned.hasPrefix("[") && cleaned.hasSuffix("]") {
            cleaned = String(cleaned.dropFirst().dropLast())
        }
        return cleaned
    }
}

public enum ServerURLValidationError: LocalizedError, Equatable, Sendable {
    case empty
    case invalidURL
    case unsupportedScheme(String)
    case missingHost
    case insecurePublicHTTP(String)
    case embeddedCredentialsForbidden
    case queryOrFragmentForbidden
    case invalidPort

    public var errorDescription: String? {
        switch self {
        case .empty:
            return "Enter a Bomcad server URL."
        case .invalidURL:
            return "Enter a valid URL such as https://bomcad.example.com, https://bomcad.com/remote, or http://192.168.1.25:3480."
        case .unsupportedScheme(let scheme):
            return "Unsupported URL scheme '\(scheme)'. Use https:// or a local/LAN http:// URL."
        case .missingHost:
            return "The server URL must include a hostname."
        case .insecurePublicHTTP(let host):
            return "Plain HTTP is only allowed for loopback or private LAN/mDNS servers (192.168.x.x, 10.x.x.x, 172.16-31.x.x, *.local). Use https:// for '\(host)'."
        case .embeddedCredentialsForbidden:
            return "Do not embed usernames or passwords in the server URL."
        case .queryOrFragmentForbidden:
            return "Enter the base server URL without query parameters or hash fragments."
        case .invalidPort:
            return "The server port must be between 1 and 65535."
        }
    }
}

public enum ServerConnectionTrustError: LocalizedError, Equatable, Sendable {
    case lanTrustNotConfirmed(String)
    case lanAuthTokenRequired(String)

    public var errorDescription: String? {
        switch self {
        case .lanTrustNotConfirmed(let origin):
            return "Explicitly confirm that you trust the local network before connecting over plain HTTP to \(origin)."
        case .lanAuthTokenRequired(let origin):
            return "An authentication token is required when connecting to local LAN server \(origin)."
        }
    }
}

public struct ValidatedServerURL: Equatable, Hashable, Sendable, Codable {
    /// Normalized base URL (lowercase scheme/host, no credentials, no query/fragment, no trailing slash on non-root path).
    public let baseURL: URL
    public let origin: ServerOrigin
    public let transportClass: ServerTransportClass

    public init(baseURL: URL, origin: ServerOrigin, transportClass: ServerTransportClass? = nil) {
        self.baseURL = baseURL
        self.origin = origin
        if let transportClass {
            self.transportClass = transportClass
        } else if origin.scheme == "https" {
            self.transportClass = .trustedHTTPS
        } else if origin.isLoopback {
            self.transportClass = .localLoopback
        } else {
            self.transportClass = .localNetworkHTTP
        }
    }

    public var isLoopbackDevelopment: Bool {
        transportClass == .localLoopback
    }

    public var isLocalNetworkHTTP: Bool {
        transportClass == .localNetworkHTTP
    }

    public var requiresExplicitLANTrust: Bool {
        transportClass == .localNetworkHTTP
    }

    public var isPairedRelay: Bool {
        guard origin.scheme == "https" else { return false }
        let isBomcadDomain = origin.host == "bomcad.com" || origin.host.hasSuffix(".bomcad.com")
        return isBomcadDomain && (basePath == "/remote" || basePath.hasPrefix("/remote/"))
    }

    public var basePath: String {
        let path = baseURL.path
        if path.isEmpty || path == "/" { return "" }
        return path.hasSuffix("/") ? String(path.dropLast()) : path
    }

    /// Stable, deterministic UUID for iOS 17+ `WKWebsiteDataStore(forIdentifier:)` isolation.
    /// Guarantees IndexedDB offline queues and Service Worker caches survive app restarts and
    /// airplane mode while remaining isolated per server origin and optional tenant slug.
    public func persistentDataStoreIdentifier(tenantSlug: String? = nil) -> UUID {
        let normalizedTenant = tenantSlug?
            .trimmingCharacters(in: .whitespacesAndNewlines)
            .lowercased()
        let scope = (normalizedTenant?.isEmpty == false) ? normalizedTenant! : "default"
        let seed = "bomcad.mobile.datastore.v2|\(origin.displayString)|\(basePath)|\(scope)"
        let digest = Array(SHA256.hash(data: Data(seed.utf8)))
        var bytes = Array(digest.prefix(16))
        // Stamp RFC 4122 version 5 / variant bits so the UUID is always canonical.
        bytes[6] = (bytes[6] & 0x0F) | 0x50
        bytes[8] = (bytes[8] & 0x3F) | 0x80
        let tuple: uuid_t = (
            bytes[0], bytes[1], bytes[2], bytes[3],
            bytes[4], bytes[5], bytes[6], bytes[7],
            bytes[8], bytes[9], bytes[10], bytes[11],
            bytes[12], bytes[13], bytes[14], bytes[15]
        )
        return UUID(uuid: tuple)
    }
}

/// Validates and enforces server transport and origin confinement policies for Bomcad Mobile.
public enum ServerURLPolicy {
    public static let pairedRelayURLString = "https://bomcad.com/remote"

    public static func isLoopbackHost(_ host: String) -> Bool {
        let normalized = stripBrackets(host)
        return normalized == "localhost"
            || normalized == "127.0.0.1"
            || normalized == "::1"
            || normalized == "0:0:0:0:0:0:0:1"
    }

    /// Returns `true` for private RFC 1918 / RFC 3927 / CGNAT IPv4 addresses, IPv6 ULA/link-local
    /// addresses, and local mDNS hostnames (`*.local`, `*.lan`, `*.home.arpa`).
    /// Never matches public internet hosts, `0.0.0.0`, or spoofed suffixes like `localhost.evil.com`.
    public static func isLocalNetworkHost(_ host: String) -> Bool {
        let normalized = stripBrackets(host)
        guard !normalized.isEmpty, !isLoopbackHost(normalized) else { return false }

        if let octets = parseIPv4Octets(normalized) {
            // Reject unspecified 0.0.0.0 and broadcast.
            if octets == [0, 0, 0, 0] || octets == [255, 255, 255, 255] {
                return false
            }
            // RFC 1918: 10.0.0.0/8
            if octets[0] == 10 { return true }
            // RFC 1918: 172.16.0.0/12
            if octets[0] == 172 && (16...31).contains(octets[1]) { return true }
            // RFC 1918: 192.168.0.0/16
            if octets[0] == 192 && octets[1] == 168 { return true }
            // RFC 3927 link-local: 169.254.0.0/16
            if octets[0] == 169 && octets[1] == 254 { return true }
            // RFC 6598 / Tailscale private overlay: 100.64.0.0/10
            if octets[0] == 100 && (64...127).contains(octets[1]) { return true }
            return false
        }

        // IPv6 Unique Local (fc00::/7) or link-local (fe80::/10)
        if normalized.contains(":") {
            let firstSegment = normalized.split(separator: ":", maxSplits: 1, omittingEmptySubsequences: false).first.map(String.init) ?? ""
            if let value = UInt16(firstSegment, radix: 16) {
                if (value & 0xFE00) == 0xFC00 { return true } // fc00::/7
                if (value & 0xFFC0) == 0xFE80 { return true } // fe80::/10
            }
            return false
        }

        // mDNS / Bonjour / local LAN domain suffixes (must have a valid non-empty host label)
        let trimmedDot = normalized.hasSuffix(".") ? String(normalized.dropLast()) : normalized
        let allowedSuffixes = [".local", ".lan", ".home.arpa"]
        for suffix in allowedSuffixes {
            if trimmedDot.hasSuffix(suffix) {
                let prefix = String(trimmedDot.dropLast(suffix.count))
                if !prefix.isEmpty,
                   !prefix.hasPrefix("."),
                   !prefix.hasSuffix("."),
                   !prefix.contains("..")
                {
                    return true
                }
            }
        }
        return false
    }

    /// Validates a user-provided server URL string.
    /// Allows:
    /// - Trusted `https://` servers (including E2EE paired relay `https://bomcad.com/remote`)
    /// - Local loopback `http://` servers (`localhost`, `127.0.0.1`, `::1`)
    /// - Private LAN / mDNS `http://` servers (`192.168.x.x`, `10.x.x.x`, `172.16-31.x.x`, `*.local`)
    ///   which MUST pass `authorizeConnection(to:lanTrustConfirmed:bearerToken:)` before connecting.
    /// Strictly rejects plain public HTTP, embedded credentials, query strings, fragments, and unsafe schemes.
    public static func validate(_ rawInput: String) throws -> ValidatedServerURL {
        let trimmed = rawInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else {
            throw ServerURLValidationError.empty
        }
        guard !trimmed.contains(where: { $0.isWhitespace || $0.isNewline }) else {
            throw ServerURLValidationError.invalidURL
        }
        guard let components = URLComponents(string: trimmed) else {
            throw ServerURLValidationError.invalidURL
        }
        guard let rawScheme = components.scheme?.lowercased(), !rawScheme.isEmpty else {
            throw ServerURLValidationError.invalidURL
        }
        guard rawScheme == "https" || rawScheme == "http" else {
            throw ServerURLValidationError.unsupportedScheme(rawScheme)
        }
        if components.user != nil || components.password != nil || components.percentEncodedUser != nil || components.percentEncodedPassword != nil {
            throw ServerURLValidationError.embeddedCredentialsForbidden
        }
        if components.query != nil || components.fragment != nil || components.percentEncodedQuery != nil || components.percentEncodedFragment != nil {
            throw ServerURLValidationError.queryOrFragmentForbidden
        }
        guard let rawHost = components.host, !rawHost.isEmpty else {
            throw ServerURLValidationError.missingHost
        }

        let transportClass: ServerTransportClass
        if rawScheme == "https" {
            transportClass = .trustedHTTPS
        } else if isLoopbackHost(rawHost) {
            transportClass = .localLoopback
        } else if isLocalNetworkHost(rawHost) {
            transportClass = .localNetworkHTTP
        } else {
            throw ServerURLValidationError.insecurePublicHTTP(rawHost)
        }

        if let port = components.port, !(1...65535).contains(port) {
            throw ServerURLValidationError.invalidPort
        }

        var normalized = URLComponents()
        normalized.scheme = rawScheme
        normalized.host = rawHost.lowercased()
        let defaultPort = rawScheme == "https" ? 443 : 80
        if let port = components.port, port != defaultPort {
            normalized.port = port
        }

        // Normalize path: collapse duplicate slashes, drop trailing slash for subpath mounts.
        var cleanPath = components.path
        while cleanPath.contains("//") {
            cleanPath = cleanPath.replacingOccurrences(of: "//", with: "/")
        }
        while cleanPath.count > 1 && cleanPath.hasSuffix("/") {
            cleanPath.removeLast()
        }
        if cleanPath == "/" {
            cleanPath = ""
        }
        normalized.path = cleanPath

        guard let finalURL = normalized.url,
              let origin = ServerOrigin(url: finalURL)
        else {
            throw ServerURLValidationError.invalidURL
        }
        return ValidatedServerURL(baseURL: finalURL, origin: origin, transportClass: transportClass)
    }

    /// Enforces explicit user trust confirmation AND token authentication before connecting to
    /// any plain-HTTP LAN server (`http://192.168.x.x:3480`, `http://*.local:3480`, etc.).
    public static func authorizeConnection(
        to server: ValidatedServerURL,
        lanTrustConfirmed: Bool,
        bearerToken: String?
    ) throws {
        guard server.requiresExplicitLANTrust else { return }
        guard lanTrustConfirmed else {
            throw ServerConnectionTrustError.lanTrustNotConfirmed(server.origin.displayString)
        }
        let trimmedToken = bearerToken?.trimmingCharacters(in: .whitespacesAndNewlines) ?? ""
        guard !trimmedToken.isEmpty else {
            throw ServerConnectionTrustError.lanAuthTokenRequired(server.origin.displayString)
        }
    }

    /// Returns `true` iff `candidate` shares the exact scheme, host, and effective port as `server`.
    public static func isSameOrigin(_ candidate: URL, as server: ValidatedServerURL) -> Bool {
        guard let candidateOrigin = ServerOrigin(url: candidate) else {
            return false
        }
        return candidateOrigin == server.origin
    }

    /// Origin verification helper for `WKSecurityOrigin` values (protocol, host, port).
    /// Note: WebKit passes `port == 0` for default protocol ports.
    public static func isSameOrigin(
        scheme: String,
        host: String,
        port: Int,
        as server: ValidatedServerURL
    ) -> Bool {
        let lowerScheme = scheme.lowercased()
        guard lowerScheme == "https" || lowerScheme == "http" else { return false }
        let defaultPort = lowerScheme == "https" ? 443 : 80
        let effectivePort = port == 0 ? defaultPort : port
        let candidate = ServerOrigin(scheme: lowerScheme, host: host, port: effectivePort)
        return candidate == server.origin
    }

    /// Resolves a server-relative API or asset path (e.g. `/api/v2/health`) strictly
    /// within the configured server's origin and optional mount prefix.
    /// Rejects scheme-relative (`//evil.com`), cross-origin URLs, or credentialed URLs.
    public static func resolveEndpoint(
        path: String,
        queryItems: [URLQueryItem] = [],
        against server: ValidatedServerURL
    ) -> URL? {
        let trimmed = path.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty,
              !trimmed.hasPrefix("//"),
              !trimmed.contains("://")
        else {
            return nil
        }

        let normalizedPath = trimmed.hasPrefix("/") ? trimmed : "/\(trimmed)"
        let fullPath: String
        if server.basePath.isEmpty {
            fullPath = normalizedPath
        } else if normalizedPath.hasPrefix(server.basePath + "/") || normalizedPath == server.basePath {
            fullPath = normalizedPath
        } else {
            fullPath = server.basePath + normalizedPath
        }

        guard var components = URLComponents(url: server.baseURL, resolvingAgainstBaseURL: false) else {
            return nil
        }

        if let qIdx = fullPath.firstIndex(of: "?") {
            let pathOnly = String(fullPath[..<qIdx])
            let existingQuery = String(fullPath[fullPath.index(after: qIdx)...])
            components.path = pathOnly
            var parsed = URLComponents()
            parsed.percentEncodedQuery = existingQuery
            let merged = (parsed.queryItems ?? []) + queryItems
            components.queryItems = merged.isEmpty ? nil : merged
        } else {
            components.path = fullPath
            components.queryItems = queryItems.isEmpty ? nil : queryItems
        }

        guard let resolved = components.url,
              resolved.user == nil,
              resolved.password == nil,
              isSameOrigin(resolved, as: server)
        else {
            return nil
        }
        return resolved
    }

    /// Builds a navigable URL for the configured server's web workbench with a `#hash` destination.
    public static func workbenchURL(forHash hash: String, on server: ValidatedServerURL) -> URL? {
        guard var components = URLComponents(url: server.baseURL, resolvingAgainstBaseURL: false) else {
            return nil
        }
        components.path = server.basePath.isEmpty ? "/" : server.basePath + "/"
        let cleanHash = hash.hasPrefix("#") ? String(hash.dropFirst()) : hash
        components.fragment = cleanHash.isEmpty ? nil : cleanHash
        guard let url = components.url, isSameOrigin(url, as: server) else {
            return nil
        }
        return url
    }

    private static func stripBrackets(_ host: String) -> String {
        var normalized = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if normalized.hasPrefix("[") && normalized.hasSuffix("]") {
            normalized = String(normalized.dropFirst().dropLast())
        }
        return normalized
    }

    private static func parseIPv4Octets(_ host: String) -> [Int]? {
        let parts = host.split(separator: ".", omittingEmptySubsequences: false)
        guard parts.count == 4 else { return nil }
        var octets: [Int] = []
        octets.reserveCapacity(4)
        for part in parts {
            guard !part.isEmpty, part.count <= 3, part.allSatisfy(\.isASCII), part.allSatisfy(\.isNumber) else {
                return nil
            }
            guard let value = Int(part), (0...255).contains(value) else { return nil }
            octets.append(value)
        }
        return octets
    }
}
