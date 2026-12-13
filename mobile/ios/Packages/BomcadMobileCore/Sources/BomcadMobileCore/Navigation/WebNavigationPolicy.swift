import Foundation

public enum WebNavigationDecision: Equatable, Sendable {
    case allow
    case download(URL)
    case block(reason: String)
}

/// Enforces strict configured-server confinement for `WKWebView` navigations, redirects,
/// downloads, and Blob exports.
public enum WebNavigationPolicy {
    /// Maximum decoded byte size accepted across the JS Blob export bridge (25 MiB).
    public static let maxBlobDownloadBytes: Int = 25 * 1024 * 1024

    /// Decides whether a `WKWebView` navigation request should be allowed, downloaded, or blocked.
    public static func decideNavigation(
        url: URL?,
        isMainFrame: Bool,
        isDownloadRequest: Bool = false,
        configuredServer: ValidatedServerURL
    ) -> WebNavigationDecision {
        guard let url else {
            return .block(reason: "Missing navigation URL.")
        }

        let scheme = url.scheme?.lowercased() ?? ""

        // Permit empty initial blank document only.
        if url.absoluteString == "about:blank" {
            return .allow
        }

        // Blob URLs are bridged explicitly through `WebBridgeProtocol` with size & filename checks;
        // never let a top-level navigation leave the server origin onto a blob/data/file URL.
        guard scheme == "https" || scheme == "http" else {
            return .block(reason: "Navigation scheme '\(scheme)' is blocked outside the configured server.")
        }

        guard ServerURLPolicy.isSameOrigin(url, as: configuredServer) else {
            return .block(reason: "Navigation to '\(url.host ?? url.absoluteString)' is blocked because it is outside \(configuredServer.origin.displayString).")
        }

        if isDownloadRequest || isKnownExportEndpoint(url: url, server: configuredServer) {
            return .download(url)
        }

        // Subframes are also strictly confined to the configured origin (already checked above).
        _ = isMainFrame
        return .allow
    }

    /// Returns `true` if a response should become a native iOS download handled safely via Files/QuickLook.
    public static func shouldDownloadResponse(
        url: URL?,
        mimeType: String?,
        contentDisposition: String?,
        canShowMIMEType: Bool,
        configuredServer: ValidatedServerURL
    ) -> Bool {
        guard let url, ServerURLPolicy.isSameOrigin(url, as: configuredServer) else {
            return false
        }
        if let disposition = contentDisposition?.lowercased(), disposition.contains("attachment") {
            return true
        }
        if isKnownExportEndpoint(url: url, server: configuredServer) {
            return true
        }
        if !canShowMIMEType {
            return true
        }
        if let mime = mimeType?.lowercased(),
           mime == "application/gzip"
            || mime == "application/x-gzip"
            || mime == "application/x-tar"
            || mime == "application/octet-stream"
            || mime == "text/csv"
        {
            return true
        }
        return false
    }

    /// Detects server routes whose responses are downloadable documents or backups.
    public static func isKnownExportEndpoint(url: URL, server: ValidatedServerURL) -> Bool {
        guard ServerURLPolicy.isSameOrigin(url, as: server) else { return false }
        var path = url.path
        if !server.basePath.isEmpty && path.hasPrefix(server.basePath) {
            path = String(path.dropFirst(server.basePath.count))
        }
        // `/api/v2/tenants/{tenant}/*` export & backup downloads
        if path.hasPrefix("/api/v2/tenants/") {
            if path.hasSuffix("/backup") { return true }
            if path.contains("/exports/accountant/download") { return true }
            if path.contains("/docs/") { return true }
        }
        if path.hasPrefix("/api/books/vault/download") { return true }
        if path.hasPrefix("/api/books/attachment/") { return true }
        if path.hasPrefix("/api/books/invoice/") && path.hasSuffix("/pdf") { return true }
        if path.hasPrefix("/api/docs/pdf/") { return true }
        if path.hasPrefix("/api/compliance/artifact/") && path.hasSuffix("/xml") { return true }
        if path.hasPrefix("/api/engineering/model") { return true }
        return false
    }

    /// Sanitizes any server-suggested or JS-provided download filename so it can never
    /// escape the app's sandboxed export directory, create hidden files, or contain control characters.
    public static func sanitizeFilename(
        _ rawName: String?,
        mimeType: String? = nil,
        fallbackBase: String = "bomcad-export"
    ) -> String {
        let candidate = (rawName ?? "")
            .trimmingCharacters(in: .whitespacesAndNewlines)

        // Take only the last path component across both POSIX and Windows separators.
        let lastSegment = candidate
            .replacingOccurrences(of: "\\", with: "/")
            .split(separator: "/")
            .last
            .map(String.init) ?? ""

        // Strip control characters, path traversal fragments, and disallowed filesystem chars.
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "._- ()"))
        var cleaned = String(
            lastSegment.unicodeScalars.map { scalar in
                allowed.contains(scalar) ? Character(scalar) : "_"
            }
        )
        .trimmingCharacters(in: .whitespacesAndNewlines)

        while cleaned.contains("..") {
            cleaned = cleaned.replacingOccurrences(of: "..", with: ".")
        }
        while cleaned.hasPrefix(".") {
            cleaned.removeFirst()
        }
        cleaned = cleaned.trimmingCharacters(in: .whitespacesAndNewlines)

        if cleaned.isEmpty {
            cleaned = fallbackBase
        }

        // Cap length while preserving extension.
        if cleaned.count > 120 {
            let ns = cleaned as NSString
            let ext = ns.pathExtension
            if !ext.isEmpty && ext.count <= 16 {
                let stem = String(ns.deletingPathExtension.prefix(120 - ext.count - 1))
                cleaned = "\(stem).\(ext)"
            } else {
                cleaned = String(cleaned.prefix(120))
            }
        }

        // Append a safe extension from MIME type if none is present.
        if !(cleaned as NSString).pathExtension.isEmpty {
            return cleaned
        }
        if let ext = preferredExtension(forMIMEType: mimeType) {
            return "\(cleaned).\(ext)"
        }
        return cleaned
    }

    public static func preferredExtension(forMIMEType rawMime: String?) -> String? {
        guard let mime = rawMime?.split(separator: ";").first?.trimmingCharacters(in: .whitespacesAndNewlines).lowercased(),
              !mime.isEmpty
        else {
            return nil
        }
        switch mime {
        case "application/pdf": return "pdf"
        case "application/gzip", "application/x-gzip": return "tar.gz"
        case "application/json": return "json"
        case "application/xml", "text/xml": return "xml"
        case "text/csv": return "csv"
        case "text/plain": return "txt"
        case "image/png": return "png"
        case "image/jpeg": return "jpg"
        case "image/webp": return "webp"
        case "image/svg+xml": return "svg"
        case "model/gltf-binary": return "glb"
        case "model/gltf+json": return "gltf"
        case "application/zip": return "zip"
        default: return nil
        }
    }
}
