import Foundation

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
    case insecureNonLoopbackHTTP(String)
    case embeddedCredentialsForbidden
    case queryOrFragmentForbidden
    case invalidPort

    public var errorDescription: String? {
        switch self {
        case .empty:
            return "Enter a Bomcad server URL."
        case .invalidURL:
            return "Enter a valid URL such as https://bomcad.example.com or http://127.0.0.1:8080."
        case .unsupportedScheme(let scheme):
            return "Unsupported URL scheme '\(scheme)'. Use https:// or a local loopback http:// URL."
        case .missingHost:
            return "The server URL must include a hostname."
        case .insecureNonLoopbackHTTP(let host):
            return "Plain HTTP is only allowed for local development loopback hosts (localhost, 127.0.0.1, ::1). Use https:// for '\(host)'."
        case .embeddedCredentialsForbidden:
            return "Do not embed usernames or passwords in the server URL."
        case .queryOrFragmentForbidden:
            return "Enter the base server URL without query parameters or hash fragments."
        case .invalidPort:
            return "The server port must be between 1 and 65535."
        }
    }
}

public struct ValidatedServerURL: Equatable, Hashable, Sendable, Codable {
    /// Normalized base URL (lowercase scheme/host, no credentials, no query/fragment, no trailing slash on non-root path).
    public let baseURL: URL
    public let origin: ServerOrigin

    public init(baseURL: URL, origin: ServerOrigin) {
        self.baseURL = baseURL
        self.origin = origin
    }

    public var isLoopbackDevelopment: Bool {
        origin.scheme == "http" && origin.isLoopback
    }

    public var basePath: String {
        let path = baseURL.path
        if path.isEmpty || path == "/" { return "" }
        return path.hasSuffix("/") ? String(path.dropLast()) : path
    }
}

/// Validates and enforces strict server origin confinement for Bomcad iOS.
public enum ServerURLPolicy {
    public static func isLoopbackHost(_ host: String) -> Bool {
        var normalized = host.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        if normalized.hasPrefix("[") && normalized.hasSuffix("]") {
            normalized = String(normalized.dropFirst().dropLast())
        }
        return normalized == "localhost"
            || normalized == "127.0.0.1"
            || normalized == "::1"
            || normalized == "0:0:0:0:0:0:0:1"
    }

    /// Validates a user-provided server URL string.
    /// Allows ONLY trusted `https://` servers or local loopback `http://` servers,
    /// and strictly rejects embedded credentials, query strings, fragments, and non-loopback HTTP.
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
        if rawScheme == "http" && !isLoopbackHost(rawHost) {
            throw ServerURLValidationError.insecureNonLoopbackHTTP(rawHost)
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
        return ValidatedServerURL(baseURL: finalURL, origin: origin)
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

    /// Resolves a server-relative API or asset path (e.g. `/api/engineering`) strictly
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

        // Preserve any inline query in `path`, then append explicit query items.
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
}
