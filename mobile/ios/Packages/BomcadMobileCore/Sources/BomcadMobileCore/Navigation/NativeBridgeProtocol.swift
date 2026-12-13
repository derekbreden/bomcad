import Foundation

/// Supported barcode and 2D symbologies for warehouse bin/lot/MTR scanning & CNC travelers.
/// Matches `mobile/android/src/native-bridge.ts` (`window.bomcadNative`) 1-to-1.
public enum BomcadBarcodeFormat: String, CaseIterable, Identifiable, Equatable, Hashable, Sendable, Codable {
    case code128
    case qr
    case datamatrix
    case code39
    case ean13
    case ean8
    case upce
    case pdf417

    public var id: String { rawValue }

    public static let defaultWarehouseFormats: [BomcadBarcodeFormat] = [
        .code128,
        .qr,
        .datamatrix,
        .code39,
        .ean13,
        .ean8,
        .upce,
        .pdf417,
    ]
}

/// Source preference for `window.bomcadNative.captureReceiptPhoto(options)`.
public enum ReceiptPhotoSource: String, CaseIterable, Equatable, Hashable, Sendable, Codable {
    case camera
    case library
    case prompt
}

/// Parsed request sent from `web/app/` via `window.webkit.messageHandlers.bomcadNative.postMessage(...)`.
public enum NativeBridgeRequest: Equatable, Sendable {
    case getPlatformInfo(requestID: String)
    case scanBarcode(requestID: String, prompt: String?, formats: [BomcadBarcodeFormat])
    case captureReceiptPhoto(
        requestID: String,
        source: ReceiptPhotoSource,
        quality: Double,
        maxDimension: Int
    )

    public var requestID: String {
        switch self {
        case .getPlatformInfo(let id),
             .scanBarcode(let id, _, _),
             .captureReceiptPhoto(let id, _, _, _):
            return id
        }
    }
}

public struct NativeBridgeCapabilities: Equatable, Sendable, Codable {
    public let barcodeScanner: Bool
    public let receiptCamera: Bool
    public let photoLibrary: Bool
    public let localOCR: Bool
    public let haptics: Bool

    public init(
        barcodeScanner: Bool,
        receiptCamera: Bool,
        photoLibrary: Bool,
        localOCR: Bool,
        haptics: Bool
    ) {
        self.barcodeScanner = barcodeScanner
        self.receiptCamera = receiptCamera
        self.photoLibrary = photoLibrary
        self.localOCR = localOCR
        self.haptics = haptics
    }
}

/// Canonical JSON response for `window.bomcadNative.getPlatformInfo()`.
public struct PlatformInfoResponse: Equatable, Sendable, Codable {
    public let platform: String
    public let isNative: Bool
    public let bridgeVersion: String
    public let appVersion: String
    public let osVersion: String
    public let deviceModel: String
    public let offlinePersistentStorage: Bool
    public let capabilities: NativeBridgeCapabilities
    public let supportedBarcodeFormats: [String]

    public init(
        platform: String = "ios",
        isNative: Bool = true,
        bridgeVersion: String = NativeBridgeProtocol.bridgeVersion,
        appVersion: String,
        osVersion: String,
        deviceModel: String,
        offlinePersistentStorage: Bool = true,
        capabilities: NativeBridgeCapabilities,
        supportedBarcodeFormats: [BomcadBarcodeFormat] = BomcadBarcodeFormat.defaultWarehouseFormats
    ) {
        self.platform = platform
        self.isNative = isNative
        self.bridgeVersion = bridgeVersion
        self.appVersion = appVersion
        self.osVersion = osVersion
        self.deviceModel = deviceModel
        self.offlinePersistentStorage = offlinePersistentStorage
        self.capabilities = capabilities
        self.supportedBarcodeFormats = supportedBarcodeFormats.map(\.rawValue)
    }
}

/// Canonical JSON response for `window.bomcadNative.scanBarcode()`.
public struct BarcodeScanResponse: Equatable, Sendable, Codable {
    public let value: String
    public let format: String
    public let scannedAt: String

    public init(value: String, format: String, scannedAt: String = NativeBridgeProtocol.iso8601Now()) {
        self.value = value
        self.format = format
        self.scannedAt = scannedAt
    }
}

/// Canonical JSON response for `window.bomcadNative.captureReceiptPhoto()`.
public struct ReceiptPhotoResponse: Equatable, Sendable, Codable {
    public let filename: String
    public let mimeType: String
    public let base64: String
    public let byteLength: Int
    public let width: Int
    public let height: Int
    public let ocrText: String?
    public let capturedAt: String

    public init(
        filename: String,
        mimeType: String = "image/jpeg",
        base64: String,
        byteLength: Int,
        width: Int,
        height: Int,
        ocrText: String? = nil,
        capturedAt: String = NativeBridgeProtocol.iso8601Now()
    ) {
        self.filename = WebNavigationPolicy.sanitizeFilename(filename, mimeType: mimeType, fallbackBase: "receipt")
        self.mimeType = mimeType
        self.base64 = base64
        self.byteLength = byteLength
        self.width = width
        self.height = height
        self.ocrText = ocrText
        self.capturedAt = capturedAt
    }
}

public enum NativeBridgeError: LocalizedError, Equatable, Sendable {
    case untrustedFrameOrOrigin
    case invalidEnvelope
    case missingRequestID
    case unknownAction(String)
    case invalidJPEGData
    case photoExceedsLimit(maxBytes: Int)

    public var errorDescription: String? {
        switch self {
        case .untrustedFrameOrOrigin:
            return "Ignored native bridge call from an untrusted frame or origin."
        case .invalidEnvelope:
            return "Malformed native bridge message."
        case .missingRequestID:
            return "Native bridge message is missing a request id."
        case .unknownAction(let action):
            return "Unsupported native bridge action '\(action)'."
        case .invalidJPEGData:
            return "Captured photo could not be encoded as valid JPEG binary data."
        case .photoExceedsLimit(let maxBytes):
            let mb = maxBytes / (1024 * 1024)
            return "Captured photo exceeds the \(mb) MB bridge transfer limit."
        }
    }
}

/// Origin-confined parser & binary-safe encoder for the unified `window.bomcadNative` bridge.
public enum NativeBridgeProtocol {
    public static let handlerName = "bomcadNative"
    public static let bridgeVersion = "2.0"
    public static let maxReceiptPhotoBytes = 10 * 1024 * 1024
    public static let defaultJPEGQuality = 0.80
    public static let defaultMaxPhotoDimension = 2048

    public static func parse(
        body: [String: Any],
        isMainFrame: Bool,
        senderScheme: String,
        senderHost: String,
        senderPort: Int,
        configuredServer: ValidatedServerURL
    ) throws -> NativeBridgeRequest {
        guard isMainFrame,
              ServerURLPolicy.isSameOrigin(
                scheme: senderScheme,
                host: senderHost,
                port: senderPort,
                as: configuredServer
              )
        else {
            throw NativeBridgeError.untrustedFrameOrOrigin
        }

        guard let rawID = body["id"] as? String else {
            throw NativeBridgeError.missingRequestID
        }
        let requestID = rawID.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !requestID.isEmpty, requestID.count <= 128 else {
            throw NativeBridgeError.missingRequestID
        }

        guard let action = (body["action"] as? String)?.trimmingCharacters(in: .whitespacesAndNewlines),
              !action.isEmpty
        else {
            throw NativeBridgeError.invalidEnvelope
        }

        let options = (body["options"] as? [String: Any]) ?? [:]

        switch action {
        case "getPlatformInfo":
            return .getPlatformInfo(requestID: requestID)

        case "scanBarcode":
            let prompt = (options["prompt"] as? String)?
                .trimmingCharacters(in: .whitespacesAndNewlines)
            let parsedFormats: [BomcadBarcodeFormat]
            if let rawFormats = options["formats"] as? [String], !rawFormats.isEmpty {
                let mapped = rawFormats.compactMap { BomcadBarcodeFormat(rawValue: $0.lowercased()) }
                parsedFormats = mapped.isEmpty ? BomcadBarcodeFormat.defaultWarehouseFormats : mapped
            } else {
                parsedFormats = BomcadBarcodeFormat.defaultWarehouseFormats
            }
            return .scanBarcode(
                requestID: requestID,
                prompt: (prompt?.isEmpty == false) ? prompt : nil,
                formats: parsedFormats
            )

        case "captureReceiptPhoto":
            let sourceRaw = (options["source"] as? String)?.lowercased() ?? "prompt"
            let source = ReceiptPhotoSource(rawValue: sourceRaw) ?? .prompt
            let rawQuality = (options["quality"] as? NSNumber)?.doubleValue ?? defaultJPEGQuality
            let clampedQuality = min(1.0, max(0.1, rawQuality.isFinite ? rawQuality : defaultJPEGQuality))
            let rawMaxDim = (options["maxDimension"] as? NSNumber)?.intValue ?? defaultMaxPhotoDimension
            let clampedMaxDim = min(4096, max(256, rawMaxDim))
            return .captureReceiptPhoto(
                requestID: requestID,
                source: source,
                quality: clampedQuality,
                maxDimension: clampedMaxDim
            )

        default:
            throw NativeBridgeError.unknownAction(action)
        }
    }

    /// Validates raw JPEG bytes (magic SOI bytes `0xFF 0xD8` + byte cap) and encodes them
    /// into clean single-line RFC 4648 base64 (never inserting CR/LF or corrupting binary bytes).
    public static func encodeCleanBase64JPEG(_ data: Data) throws -> String {
        guard data.count >= 4, data[0] == 0xFF, data[1] == 0xD8 else {
            throw NativeBridgeError.invalidJPEGData
        }
        guard data.count <= maxReceiptPhotoBytes else {
            throw NativeBridgeError.photoExceedsLimit(maxBytes: maxReceiptPhotoBytes)
        }
        return data.base64EncodedString()
    }

    public static func encodeJSONPayload<T: Encodable>(_ value: T) throws -> String {
        let encoder = JSONEncoder()
        let data = try encoder.encode(value)
        guard let json = String(data: data, encoding: .utf8) else {
            throw NativeBridgeError.invalidEnvelope
        }
        return json
    }

    public static func iso8601Now() -> String {
        ISO8601DateFormatter().string(from: Date())
    }
}
