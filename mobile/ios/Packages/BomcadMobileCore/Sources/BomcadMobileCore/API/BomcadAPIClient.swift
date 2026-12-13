import Foundation

private struct APIEnvelope<T: Decodable>: Decodable {
    let ok: Bool
    let data: T?
    let error: String?
}

private struct ErrorOnlyEnvelope: Decodable {
    let ok: Bool?
    let error: String?
    let message: String?
}

private final class OriginLockedRedirectDelegate: NSObject, URLSessionTaskDelegate, Sendable {
    let server: ValidatedServerURL

    init(server: ValidatedServerURL) {
        self.server = server
    }

    func urlSession(
        _ session: URLSession,
        task: URLSessionTask,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        completionHandler: @escaping @Sendable (URLRequest?) -> Void
    ) {
        guard let target = request.url, ServerURLPolicy.isSameOrigin(target, as: server) else {
            completionHandler(nil)
            return
        }
        completionHandler(request)
    }
}

public struct DownloadedServerFile: Equatable, Sendable {
    public let filename: String
    public let mimeType: String
    public let data: Data

    public init(filename: String, mimeType: String, data: Data) {
        self.filename = filename
        self.mimeType = mimeType
        self.data = data
    }
}

/// Origin-confined, ephemeral HTTP client for a connected Bomcad server.
///
/// Security properties:
/// - Uses `URLSessionConfiguration.ephemeral` (no persistent cache, no persistent cookies, no stored credentials).
/// - Rejects any path or redirect escaping the configured server's origin.
/// - Never silently forges privileged role/actor/company headers; relies on the server's
///   authenticated session / gateway permissions and sends `X-Bomcad-Role` ONLY on
///   `/api/engineering/revisions` when an operator explicitly confirms a header-mode role.
public final class BomcadAPIClient: Sendable {
    public typealias CookieProvider = @Sendable (ValidatedServerURL) async -> [HTTPCookie]

    public let server: ValidatedServerURL
    private let session: URLSession
    private let redirectDelegate: OriginLockedRedirectDelegate
    private let cookieProvider: CookieProvider

    public init(
        server: ValidatedServerURL,
        protocolClasses: [AnyClass]? = nil,
        cookieProvider: @escaping CookieProvider = { _ in [] }
    ) {
        self.server = server
        self.cookieProvider = cookieProvider
        let config = URLSessionConfiguration.ephemeral
        config.urlCache = nil
        config.requestCachePolicy = .reloadIgnoringLocalAndRemoteCacheData
        config.httpShouldSetCookies = false
        config.httpCookieAcceptPolicy = .never
        config.urlCredentialStorage = nil
        config.timeoutIntervalForRequest = 20
        config.timeoutIntervalForResource = 60
        if let protocolClasses {
            config.protocolClasses = protocolClasses
        }
        let delegate = OriginLockedRedirectDelegate(server: server)
        self.redirectDelegate = delegate
        self.session = URLSession(configuration: config, delegate: delegate, delegateQueue: nil)
    }

    deinit {
        session.invalidateAndCancel()
    }

    public func fetchHealth() async throws -> ServerHealth {
        try await requestJSON(method: "GET", path: "/api/health")
    }

    public func fetchEngineeringManifest() async throws -> EngineeringManifest {
        try await requestJSON(method: "GET", path: "/api/engineering")
    }

    public func fetchEngineeringFit(part: String, a: String, b: String) async throws -> EngineeringFitResult {
        try await requestJSON(
            method: "GET",
            path: "/api/engineering/fit",
            queryItems: [
                URLQueryItem(name: "part", value: part),
                URLQueryItem(name: "a", value: a),
                URLQueryItem(name: "b", value: b),
            ]
        )
    }

    public func fetchEngineeringPrint(part: String, layer: Int) async throws -> EngineeringPrintLayer {
        try await requestJSON(
            method: "GET",
            path: "/api/engineering/print",
            queryItems: [
                URLQueryItem(name: "part", value: part),
                URLQueryItem(name: "layer", value: String(max(1, layer))),
            ]
        )
    }

    public func fetchEngineeringMaterials(part: String, quantity: Int) async throws -> EngineeringMaterialsPlan {
        try await requestJSON(
            method: "GET",
            path: "/api/engineering/materials",
            queryItems: [
                URLQueryItem(name: "part", value: part),
                URLQueryItem(name: "quantity", value: String(max(1, quantity))),
            ]
        )
    }

    public func fetchEngineeringRevisions(
        part: String? = nil,
        operatorRole: RevisionOperatorRole? = nil
    ) async throws -> EngineeringRevisionQueue {
        var queryItems: [URLQueryItem] = []
        if let trimmed = part?.trimmingCharacters(in: .whitespacesAndNewlines), !trimmed.isEmpty {
            queryItems.append(URLQueryItem(name: "part", value: trimmed))
        }
        let headers = operatorRole.map { ["X-Bomcad-Role": $0.rawValue] } ?? [:]
        return try await requestJSON(
            method: "GET",
            path: "/api/engineering/revisions",
            queryItems: queryItems,
            extraHeaders: headers
        )
    }

    public func postEngineeringRevision(
        _ payload: EngineeringRevisionActionRequest,
        operatorRole: RevisionOperatorRole? = nil
    ) async throws -> EngineeringRevisionMutation {
        let encoded = try JSONEncoder().encode(payload)
        let headers = operatorRole.map { ["X-Bomcad-Role": $0.rawValue] } ?? [:]
        return try await requestJSON(
            method: "POST",
            path: "/api/engineering/revisions",
            body: encoded,
            extraHeaders: headers
        )
    }

    public func downloadEngineeringModel(part: String) async throws -> DownloadedServerFile {
        guard let url = ServerURLPolicy.resolveEndpoint(
            path: "/api/engineering/model",
            queryItems: [URLQueryItem(name: "part", value: part)],
            against: server
        ) else {
            throw BomcadAPIError.invalidEndpoint("/api/engineering/model")
        }
        let file = try await downloadSameOriginResource(url: url, fallbackFilename: "\(part).mesh")
        return file
    }

    public func fetchBooksVaults() async throws -> BooksVaultList {
        try await requestJSON(method: "GET", path: "/api/books/vaults")
    }

    public func ingestReceipt(_ payload: BooksReceiptIngestRequest) async throws -> BooksReceiptRecord {
        let encoded = try JSONEncoder().encode(payload)
        return try await requestJSON(
            method: "POST",
            path: "/api/books/op/books.receipts.ingest",
            body: encoded
        )
    }

    public func downloadSameOriginResource(
        url: URL,
        fallbackFilename: String = "bomcad-export"
    ) async throws -> DownloadedServerFile {
        guard ServerURLPolicy.isSameOrigin(url, as: server) else {
            throw BomcadAPIError.crossOriginRedirectBlocked(url.host ?? url.absoluteString)
        }
        var request = URLRequest(url: url)
        request.httpMethod = "GET"
        request.setValue("*/*", forHTTPHeaderField: "Accept")
        await applyScopedCookies(to: &request, targetURL: url)

        let (data, httpResponse) = try await perform(request)
        try checkBinaryStatus(httpResponse: httpResponse, data: data)

        let mime = (httpResponse.value(forHTTPHeaderField: "Content-Type") ?? "application/octet-stream")
            .split(separator: ";")
            .first
            .map { String($0).trimmingCharacters(in: .whitespacesAndNewlines) } ?? "application/octet-stream"

        let suggested = Self.filenameFromContentDisposition(
            httpResponse.value(forHTTPHeaderField: "Content-Disposition")
        ) ?? httpResponse.suggestedFilename ?? fallbackFilename

        let safeName = WebNavigationPolicy.sanitizeFilename(
            suggested,
            mimeType: mime,
            fallbackBase: fallbackFilename
        )
        return DownloadedServerFile(filename: safeName, mimeType: mime, data: data)
    }

    // MARK: - Internal Transport

    private func requestJSON<T: Decodable>(
        method: String,
        path: String,
        queryItems: [URLQueryItem] = [],
        body: Data? = nil,
        extraHeaders: [String: String] = [:]
    ) async throws -> T {
        guard let url = ServerURLPolicy.resolveEndpoint(path: path, queryItems: queryItems, against: server) else {
            throw BomcadAPIError.invalidEndpoint(path)
        }
        var request = URLRequest(url: url)
        request.httpMethod = method
        request.setValue("application/json", forHTTPHeaderField: "Accept")
        for (field, value) in extraHeaders {
            request.setValue(value, forHTTPHeaderField: field)
        }
        if let body {
            request.httpBody = body
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
        }
        await applyScopedCookies(to: &request, targetURL: url)

        let (data, httpResponse) = try await perform(request)

        let contentType = (httpResponse.value(forHTTPHeaderField: "Content-Type") ?? "").lowercased()
        let status = httpResponse.statusCode

        // Detect reverse-proxy login pages returned as HTML (200 or 3xx/401).
        if contentType.contains("text/html") && !looksLikeJSON(data) {
            if status == 401 {
                throw BomcadAPIError.authenticationRequired("Sign in on your Bomcad server to continue.")
            }
            if status == 403 {
                throw BomcadAPIError.permissionDenied("Access denied by the server.")
            }
            throw BomcadAPIError.unexpectedHTMLResponse(statusCode: status)
        }

        // First check standard `{ ok: false, error: "..." }` envelope.
        if let errEnvelope = try? JSONDecoder().decode(ErrorOnlyEnvelope.self, from: data),
           errEnvelope.ok == false
        {
            let msg = errEnvelope.error ?? errEnvelope.message ?? "Server error (\(status))."
            throw mapStatusError(status: status, message: msg)
        }

        if !(200...299).contains(status) {
            let errMessage = extractErrorMessage(from: data) ?? "HTTP \(status)"
            throw mapStatusError(status: status, message: errMessage)
        }

        // Unwrap `{ ok: true, data: T }` first; fall back to direct `T` if unwrapped.
        let decoder = JSONDecoder()
        if let envelope = try? decoder.decode(APIEnvelope<T>.self, from: data) {
            if envelope.ok, let payload = envelope.data {
                return payload
            }
            if !envelope.ok {
                throw mapStatusError(status: status, message: envelope.error ?? "Request failed.")
            }
        }

        do {
            return try decoder.decode(T.self, from: data)
        } catch {
            throw BomcadAPIError.decodingFailed(error.localizedDescription)
        }
    }

    private func perform(_ request: URLRequest) async throws -> (Data, HTTPURLResponse) {
        let data: Data
        let response: URLResponse
        do {
            (data, response) = try await session.data(for: request)
        } catch {
            throw BomcadAPIError.networkFailure(error.localizedDescription)
        }
        guard let http = response as? HTTPURLResponse else {
            throw BomcadAPIError.networkFailure("Invalid HTTP response.")
        }
        if let finalURL = http.url, !ServerURLPolicy.isSameOrigin(finalURL, as: server) {
            throw BomcadAPIError.crossOriginRedirectBlocked(finalURL.host ?? finalURL.absoluteString)
        }
        // If our redirect delegate cancelled a cross-origin redirect, URLSession returns the 3xx directly.
        if (300...399).contains(http.statusCode),
           let loc = http.value(forHTTPHeaderField: "Location"),
           let target = URL(string: loc, relativeTo: request.url)?.absoluteURL,
           !ServerURLPolicy.isSameOrigin(target, as: server)
        {
            throw BomcadAPIError.crossOriginRedirectBlocked(target.host ?? target.absoluteString)
        }
        return (data, http)
    }

    private func applyScopedCookies(to request: inout URLRequest, targetURL: URL) async {
        guard ServerURLPolicy.isSameOrigin(targetURL, as: server) else { return }
        let cookies = await cookieProvider(server)
        let matching = cookies.filter { cookie in
            Self.cookieMatches(cookie, url: targetURL)
        }
        guard !matching.isEmpty else { return }
        let headers = HTTPCookie.requestHeaderFields(with: matching)
        if let cookieHeader = headers["Cookie"], !cookieHeader.isEmpty {
            request.setValue(cookieHeader, forHTTPHeaderField: "Cookie")
        }
    }

    private static func cookieMatches(_ cookie: HTTPCookie, url: URL) -> Bool {
        if let expires = cookie.expiresDate, expires <= Date() {
            return false
        }
        if cookie.isSecure && url.scheme?.lowercased() != "https" {
            return false
        }
        guard let host = url.host?.lowercased() else { return false }
        let domain = cookie.domain.lowercased()
        let hostMatches: Bool
        if domain.hasPrefix(".") {
            let bare = String(domain.dropFirst())
            hostMatches = host == bare || host.hasSuffix(domain)
        } else {
            hostMatches = host == domain
        }
        guard hostMatches else { return false }
        let path = url.path.isEmpty ? "/" : url.path
        return path.hasPrefix(cookie.path)
    }

    private func checkBinaryStatus(httpResponse: HTTPURLResponse, data: Data) throws {
        let status = httpResponse.statusCode
        guard (200...299).contains(status) else {
            let msg = extractErrorMessage(from: data) ?? "HTTP \(status)"
            throw mapStatusError(status: status, message: msg)
        }
    }

    private func mapStatusError(status: Int, message: String) -> BomcadAPIError {
        switch status {
        case 401:
            return .authenticationRequired(message)
        case 403:
            return .permissionDenied(message)
        case 404:
            return .notFound(message)
        default:
            return .serverError(statusCode: status, message: message)
        }
    }

    private func extractErrorMessage(from data: Data) -> String? {
        if let err = try? JSONDecoder().decode(ErrorOnlyEnvelope.self, from: data) {
            if let m = err.error, !m.isEmpty { return m }
            if let m = err.message, !m.isEmpty { return m }
        }
        if let text = String(data: data, encoding: .utf8)?.trimmingCharacters(in: .whitespacesAndNewlines),
           !text.isEmpty,
           !text.lowercased().hasPrefix("<!doctype"),
           !text.lowercased().hasPrefix("<html")
        {
            return String(text.prefix(240))
        }
        return nil
    }

    private func looksLikeJSON(_ data: Data) -> Bool {
        guard let str = String(data: data.prefix(32), encoding: .utf8)?
            .trimmingCharacters(in: .whitespacesAndNewlines)
        else { return false }
        return str.hasPrefix("{") || str.hasPrefix("[")
    }

    static func filenameFromContentDisposition(_ header: String?) -> String? {
        guard let header, !header.isEmpty else { return nil }
        // Parse `filename="..."` or `filename=...`
        for segment in header.split(separator: ";") {
            let trimmed = segment.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.lowercased().hasPrefix("filename*=") {
                let raw = String(trimmed.dropFirst("filename*=".count))
                if let lastQuote = raw.range(of: "''") {
                    let encoded = String(raw[lastQuote.upperBound...]).trimmingCharacters(in: CharacterSet(charactersIn: "\""))
                    if let decoded = encoded.removingPercentEncoding, !decoded.isEmpty {
                        return decoded
                    }
                }
            } else if trimmed.lowercased().hasPrefix("filename=") {
                let raw = String(trimmed.dropFirst("filename=".count))
                    .trimmingCharacters(in: CharacterSet(charactersIn: "\""))
                if !raw.isEmpty {
                    return raw
                }
            }
        }
        return nil
    }
}
