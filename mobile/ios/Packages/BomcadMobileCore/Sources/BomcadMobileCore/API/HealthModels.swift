import Foundation

/// Response payload inside `GET /api/v2/health` or legacy `GET /api/health` (`{ ok: true, data: ... }`).
public struct ServerHealth: Equatable, Sendable, Codable {
    public let status: String
    public let apiVersion: String?
    public let version: String?
    public let authMode: String?
    public let storageBackend: String?
    public let loopbackEnabled: Bool?
    public let workspace: String?
    public let workspaceName: String?
    public let mode: String?
    public let eventCount: Int?
    public let latestSeq: Int?
    public let companies: [CompanySummary]
    public let webERPAvailable: Bool
    public let webViewerAvailable: Bool

    public init(
        status: String,
        apiVersion: String? = nil,
        version: String? = nil,
        authMode: String? = nil,
        storageBackend: String? = nil,
        loopbackEnabled: Bool? = nil,
        workspace: String? = nil,
        workspaceName: String? = nil,
        mode: String? = nil,
        eventCount: Int? = nil,
        latestSeq: Int? = nil,
        companies: [CompanySummary] = [],
        webERPAvailable: Bool = true,
        webViewerAvailable: Bool = true
    ) {
        self.status = status
        self.apiVersion = apiVersion
        self.version = version
        self.authMode = authMode
        self.storageBackend = storageBackend
        self.loopbackEnabled = loopbackEnabled
        self.workspace = workspace
        self.workspaceName = workspaceName
        self.mode = mode
        self.eventCount = eventCount
        self.latestSeq = latestSeq
        self.companies = companies
        self.webERPAvailable = webERPAvailable
        self.webViewerAvailable = webViewerAvailable
    }

    public var isHealthy: Bool {
        let lower = status.lowercased()
        return lower == "ok" || lower == "healthy"
    }

    public var isV2: Bool {
        apiVersion?.lowercased() == "v2"
    }

    public var displayWorkspaceName: String {
        if let name = workspaceName?.trimmingCharacters(in: .whitespacesAndNewlines), !name.isEmpty {
            return name
        }
        if let ws = workspace?.trimmingCharacters(in: .whitespacesAndNewlines), !ws.isEmpty {
            return (ws as NSString).lastPathComponent
        }
        return "Bomcad Workspace"
    }

    enum CodingKeys: String, CodingKey {
        case status
        case apiVersion = "api_version"
        case version
        case authMode = "auth_mode"
        case storageBackend = "storage_backend"
        case loopbackEnabled = "loopback_enabled"
        case workspace
        case workspaceName = "workspace_name"
        case mode
        case eventCount = "event_count"
        case latestSeq = "latest_seq"
        case companies
        case webERPAvailable = "web_erp_available"
        case webViewerAvailable = "web_viewer_available"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        status = (try? c.decode(String.self, forKey: .status)) ?? "unknown"
        apiVersion = try? c.decodeIfPresent(String.self, forKey: .apiVersion)
        version = try? c.decodeIfPresent(String.self, forKey: .version)
        authMode = try? c.decodeIfPresent(String.self, forKey: .authMode)
        storageBackend = try? c.decodeIfPresent(String.self, forKey: .storageBackend)
        loopbackEnabled = try? c.decodeIfPresent(Bool.self, forKey: .loopbackEnabled)
        workspace = try? c.decodeIfPresent(String.self, forKey: .workspace)
        workspaceName = try? c.decodeIfPresent(String.self, forKey: .workspaceName)
        mode = try? c.decodeIfPresent(String.self, forKey: .mode)
        eventCount = try? c.decodeIfPresent(Int.self, forKey: .eventCount)
        latestSeq = try? c.decodeIfPresent(Int.self, forKey: .latestSeq)
        companies = (try? c.decode([CompanySummary].self, forKey: .companies)) ?? []
        webERPAvailable = (try? c.decodeIfPresent(Bool.self, forKey: .webERPAvailable)) ?? true
        webViewerAvailable = (try? c.decodeIfPresent(Bool.self, forKey: .webViewerAvailable)) ?? true
    }
}

/// Supports both plain string company codes (`"US01"`) and structured company objects.
public struct CompanySummary: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { code }
    public let code: String
    public let legalName: String?
    public let currency: String?

    public init(code: String, legalName: String? = nil, currency: String? = nil) {
        self.code = code
        self.legalName = legalName
        self.currency = currency
    }

    public var displayLabel: String {
        if let currency, !currency.isEmpty {
            return "\(code) (\(currency))"
        }
        return code
    }

    enum CodingKeys: String, CodingKey {
        case code
        case company
        case id
        case legalName = "legal_name"
        case name
        case functionalCurrency = "functional_currency"
        case currency
    }

    public init(from decoder: Decoder) throws {
        if let single = try? decoder.singleValueContainer(), let raw = try? single.decode(String.self) {
            self.code = raw
            self.legalName = nil
            self.currency = nil
            return
        }
        let c = try decoder.container(keyedBy: CodingKeys.self)
        let code = (try? c.decodeIfPresent(String.self, forKey: .code))
            ?? (try? c.decodeIfPresent(String.self, forKey: .company))
            ?? (try? c.decodeIfPresent(String.self, forKey: .id))
            ?? ""
        self.code = code
        self.legalName = (try? c.decodeIfPresent(String.self, forKey: .legalName))
            ?? (try? c.decodeIfPresent(String.self, forKey: .name))
        self.currency = (try? c.decodeIfPresent(String.self, forKey: .functionalCurrency))
            ?? (try? c.decodeIfPresent(String.self, forKey: .currency))
    }

    public func encode(to encoder: Encoder) throws {
        var c = encoder.container(keyedBy: CodingKeys.self)
        try c.encode(code, forKey: .code)
        try c.encodeIfPresent(legalName, forKey: .legalName)
        try c.encodeIfPresent(currency, forKey: .currency)
    }
}
