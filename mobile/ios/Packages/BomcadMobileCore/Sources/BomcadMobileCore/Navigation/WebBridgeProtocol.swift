import Foundation

/// Typed messages received from the origin-constrained `WKWebView` user script.
public enum WebBridgeIncomingMessage: Equatable, Sendable {
    case bridgeReady(hash: String, title: String)
    case routeChanged(hash: String, title: String)
    case booksCompanyChanged(companySlug: String, companyName: String?)
    case entityFilterChanged(companyCode: String)
    case openEngineeringPart(partID: String, section: EngineeringSection, mode: EngineeringPartMode)
    case blobDownload(BlobDownloadPayload)
    case blobDownloadRejected(reason: String)
}

public struct BlobDownloadPayload: Equatable, Sendable {
    public let filename: String
    public let mimeType: String
    public let data: Data

    public init(filename: String, mimeType: String, data: Data) {
        self.filename = filename
        self.mimeType = mimeType
        self.data = data
    }
}

public enum WebBridgeError: LocalizedError, Equatable, Sendable {
    case untrustedFrameOrOrigin
    case invalidEnvelope
    case unknownMessageType(String)
    case invalidBlobEncoding
    case blobExceedsLimit(maxBytes: Int)

    public var errorDescription: String? {
        switch self {
        case .untrustedFrameOrOrigin:
            return "Ignored bridge message from an untrusted frame or origin."
        case .invalidEnvelope:
            return "Ignored malformed bridge message."
        case .unknownMessageType(let kind):
            return "Unsupported bridge message type '\(kind)'."
        case .invalidBlobEncoding:
            return "Exported file data could not be decoded."
        case .blobExceedsLimit(let maxBytes):
            let mb = maxBytes / (1024 * 1024)
            return "Exported file exceeds the \(mb) MB in-app transfer limit."
        }
    }
}

/// Validates origin & frame trust and decodes `WKScriptMessage` payloads safely.
public enum WebBridgeProtocol {
    public static let handlerName = "bomcadBridge"

    public static func parse(
        body: [String: Any],
        isMainFrame: Bool,
        senderScheme: String,
        senderHost: String,
        senderPort: Int,
        configuredServer: ValidatedServerURL
    ) throws -> WebBridgeIncomingMessage {
        guard isMainFrame,
              ServerURLPolicy.isSameOrigin(
                scheme: senderScheme,
                host: senderHost,
                port: senderPort,
                as: configuredServer
              )
        else {
            throw WebBridgeError.untrustedFrameOrOrigin
        }

        guard let type = body["type"] as? String else {
            throw WebBridgeError.invalidEnvelope
        }

        switch type {
        case "bridgeReady":
            let hash = (body["hash"] as? String) ?? ""
            let title = (body["title"] as? String) ?? ""
            return .bridgeReady(hash: hash, title: title)

        case "routeChanged":
            let hash = (body["hash"] as? String) ?? ""
            let title = (body["title"] as? String) ?? ""
            return .routeChanged(hash: hash, title: title)

        case "booksCompanyChanged":
            let slug = ((body["companySlug"] as? String) ?? (body["slug"] as? String) ?? "")
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let name = (body["company"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines)
            return .booksCompanyChanged(companySlug: slug, companyName: name?.isEmpty == true ? nil : name)

        case "entityFilterChanged":
            let code = ((body["entity"] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            return .entityFilterChanged(companyCode: code)

        case "openEngineeringPart":
            let partID = ((body["part"] as? String) ?? "").trimmingCharacters(in: .whitespacesAndNewlines)
            guard !partID.isEmpty else { throw WebBridgeError.invalidEnvelope }
            let section = (body["section"] as? String).flatMap(EngineeringSection.init(rawValue:)) ?? .parts
            let mode = (body["mode"] as? String).flatMap(EngineeringPartMode.init(rawValue:)) ?? .threeD
            return .openEngineeringPart(partID: partID, section: section, mode: mode)

        case "blobDownload":
            let rawName = body["filename"] as? String
            let rawMime = ((body["mimeType"] as? String) ?? "application/octet-stream")
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let base64 = (body["base64"] as? String) ?? ""
            // Pre-check encoded length before allocating decode buffer.
            let maxEncodedLength = ((WebNavigationPolicy.maxBlobDownloadBytes + 2) / 3) * 4 + 16
            guard base64.utf8.count <= maxEncodedLength else {
                throw WebBridgeError.blobExceedsLimit(maxBytes: WebNavigationPolicy.maxBlobDownloadBytes)
            }
            guard let decoded = Data(base64Encoded: base64, options: .ignoreUnknownCharacters) else {
                throw WebBridgeError.invalidBlobEncoding
            }
            guard decoded.count <= WebNavigationPolicy.maxBlobDownloadBytes else {
                throw WebBridgeError.blobExceedsLimit(maxBytes: WebNavigationPolicy.maxBlobDownloadBytes)
            }
            let safeName = WebNavigationPolicy.sanitizeFilename(rawName, mimeType: rawMime)
            return .blobDownload(
                BlobDownloadPayload(
                    filename: safeName,
                    mimeType: rawMime.isEmpty ? "application/octet-stream" : rawMime,
                    data: decoded
                )
            )

        case "blobDownloadRejected":
            let reason = (body["reason"] as? String) ?? "Download could not be bridged."
            return .blobDownloadRejected(reason: reason)

        default:
            throw WebBridgeError.unknownMessageType(type)
        }
    }
}
