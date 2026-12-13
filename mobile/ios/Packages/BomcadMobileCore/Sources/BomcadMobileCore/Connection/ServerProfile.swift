import Foundation

/// A user-saved Bomcad server target.
/// Stores ONLY non-secret connection metadata (label, normalized base URL, explicit LAN trust flag,
/// optional last tenant slug, and timestamp). Passwords and API tokens are NEVER stored here;
/// tokens live exclusively in iOS Keychain scoped to the profile ID.
public struct ServerProfile: Identifiable, Equatable, Hashable, Sendable, Codable {
    public let id: UUID
    public var label: String
    public let baseURLString: String
    public var lastConnectedAt: Date?
    public var lanTrustConfirmed: Bool
    public var lastTenantSlug: String?

    public init(
        id: UUID = UUID(),
        label: String,
        validatedURL: ValidatedServerURL,
        lastConnectedAt: Date? = nil,
        lanTrustConfirmed: Bool = false,
        lastTenantSlug: String? = nil
    ) {
        self.id = id
        let cleanLabel = label.trimmingCharacters(in: .whitespacesAndNewlines)
        self.label = cleanLabel.isEmpty ? validatedURL.origin.host : cleanLabel
        self.baseURLString = validatedURL.baseURL.absoluteString
        self.lastConnectedAt = lastConnectedAt
        self.lanTrustConfirmed = validatedURL.requiresExplicitLANTrust ? lanTrustConfirmed : true
        let cleanTenant = lastTenantSlug?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.lastTenantSlug = (cleanTenant?.isEmpty == false) ? cleanTenant : nil
    }

    enum CodingKeys: String, CodingKey {
        case id, label, baseURLString, lastConnectedAt, lanTrustConfirmed, lastTenantSlug
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        id = try c.decode(UUID.self, forKey: .id)
        label = try c.decode(String.self, forKey: .label)
        baseURLString = try c.decode(String.self, forKey: .baseURLString)
        lastConnectedAt = try c.decodeIfPresent(Date.self, forKey: .lastConnectedAt)
        lanTrustConfirmed = (try? c.decodeIfPresent(Bool.self, forKey: .lanTrustConfirmed)) ?? false
        lastTenantSlug = try? c.decodeIfPresent(String.self, forKey: .lastTenantSlug)
    }

    public func validatedURL() throws -> ValidatedServerURL {
        try ServerURLPolicy.validate(baseURLString)
    }

    public var transportClass: ServerTransportClass {
        (try? validatedURL().transportClass) ?? .trustedHTTPS
    }

    public var isLoopback: Bool {
        transportClass == .localLoopback
    }

    public var isLocalNetworkHTTP: Bool {
        transportClass == .localNetworkHTTP
    }

    public var isPairedRelay: Bool {
        (try? validatedURL().isPairedRelay) ?? false
    }

    public var hostDisplay: String {
        (try? validatedURL().origin.displayString) ?? baseURLString
    }

    public func persistentStoreIdentifier(tenantSlug: String? = nil) -> UUID {
        let resolvedTenant = tenantSlug ?? lastTenantSlug
        if let validated = try? validatedURL() {
            return validated.persistentDataStoreIdentifier(tenantSlug: resolvedTenant)
        }
        return id
    }
}
