import Foundation

/// `/api/v2/auth/*` and `/api/v2/tenants` wire models matching `contracts/openapi_v2.yaml`.

public struct V2UserRecord: Equatable, Hashable, Sendable, Codable {
    public let userID: String
    public let email: String
    public let displayName: String
    public let isActive: Bool

    public init(userID: String, email: String, displayName: String, isActive: Bool = true) {
        self.userID = userID
        self.email = email
        self.displayName = displayName
        self.isActive = isActive
    }

    enum CodingKeys: String, CodingKey {
        case userID = "user_id"
        case email
        case displayName = "display_name"
        case isActive = "is_active"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        userID = (try? c.decode(String.self, forKey: .userID)) ?? ""
        email = (try? c.decode(String.self, forKey: .email)) ?? ""
        displayName = (try? c.decode(String.self, forKey: .displayName)) ?? ""
        isActive = (try? c.decodeIfPresent(Bool.self, forKey: .isActive)) ?? true
    }
}

public struct V2TenantMembership: Equatable, Hashable, Sendable, Codable {
    public let tenantSlug: String
    public let roles: [String]
    public let allowedCompanies: [String]
    public let allowedPlants: [String]

    enum CodingKeys: String, CodingKey {
        case tenantSlug = "tenant_slug"
        case roles
        case allowedCompanies = "allowed_companies"
        case allowedPlants = "allowed_plants"
    }

    public init(
        tenantSlug: String,
        roles: [String] = [],
        allowedCompanies: [String] = [],
        allowedPlants: [String] = []
    ) {
        self.tenantSlug = tenantSlug
        self.roles = roles
        self.allowedCompanies = allowedCompanies
        self.allowedPlants = allowedPlants
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        tenantSlug = (try? c.decode(String.self, forKey: .tenantSlug)) ?? ""
        roles = (try? c.decode([String].self, forKey: .roles)) ?? []
        allowedCompanies = (try? c.decode([String].self, forKey: .allowedCompanies)) ?? []
        allowedPlants = (try? c.decode([String].self, forKey: .allowedPlants)) ?? []
    }
}

/// Response payload of `GET /api/v2/auth/me`.
public struct V2AuthMeResponse: Equatable, Sendable, Codable {
    public let user: V2UserRecord?
    public let userID: String
    public let email: String
    public let displayName: String
    public let isAgent: Bool
    public let tenants: [String]
    public let memberships: [V2TenantMembership]

    public init(
        user: V2UserRecord? = nil,
        userID: String,
        email: String,
        displayName: String,
        isAgent: Bool = false,
        tenants: [String] = [],
        memberships: [V2TenantMembership] = []
    ) {
        self.user = user
        self.userID = userID
        self.email = email
        self.displayName = displayName
        self.isAgent = isAgent
        self.tenants = tenants
        self.memberships = memberships
    }

    enum CodingKeys: String, CodingKey {
        case user
        case userID = "user_id"
        case email
        case displayName = "display_name"
        case isAgent = "is_agent"
        case tenants
        case memberships
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        user = try? c.decodeIfPresent(V2UserRecord.self, forKey: .user)
        userID = (try? c.decodeIfPresent(String.self, forKey: .userID)) ?? user?.userID ?? ""
        email = (try? c.decodeIfPresent(String.self, forKey: .email)) ?? user?.email ?? ""
        displayName = (try? c.decodeIfPresent(String.self, forKey: .displayName)) ?? user?.displayName ?? ""
        isAgent = (try? c.decodeIfPresent(Bool.self, forKey: .isAgent)) ?? false
        tenants = (try? c.decode([String].self, forKey: .tenants)) ?? []
        memberships = (try? c.decode([V2TenantMembership].self, forKey: .memberships)) ?? []
    }
}

/// Response payload of `POST /api/v2/auth/loopback-exchange` and `POST /api/v2/auth/login`.
public struct V2AuthSessionResponse: Equatable, Sendable, Codable {
    public let user: V2UserRecord?
    public let tenants: [String]
    public let expiresAt: String?
    public let authMode: String?

    enum CodingKeys: String, CodingKey {
        case user, tenants
        case expiresAt = "expires_at"
        case authMode = "auth_mode"
    }

    public init(
        user: V2UserRecord? = nil,
        tenants: [String] = [],
        expiresAt: String? = nil,
        authMode: String? = nil
    ) {
        self.user = user
        self.tenants = tenants
        self.expiresAt = expiresAt
        self.authMode = authMode
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        user = try? c.decodeIfPresent(V2UserRecord.self, forKey: .user)
        tenants = (try? c.decode([String].self, forKey: .tenants)) ?? []
        expiresAt = try? c.decodeIfPresent(String.self, forKey: .expiresAt)
        authMode = try? c.decodeIfPresent(String.self, forKey: .authMode)
    }
}

/// Single tenant entry from `GET /api/v2/tenants`.
public struct V2TenantSummary: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { slug }
    public let slug: String
    public let businessProfile: String?
    public let schemaVersion: Int?
    public let lastSeq: Int?
    public let eventCount: Int?
    public let companies: [CompanySummary]
    public let walMode: Bool?

    public init(
        slug: String,
        businessProfile: String? = nil,
        schemaVersion: Int? = nil,
        lastSeq: Int? = nil,
        eventCount: Int? = nil,
        companies: [CompanySummary] = [],
        walMode: Bool? = nil
    ) {
        self.slug = slug
        self.businessProfile = businessProfile
        self.schemaVersion = schemaVersion
        self.lastSeq = lastSeq
        self.eventCount = eventCount
        self.companies = companies
        self.walMode = walMode
    }

    public var asBooksVaultEntry: BooksVaultEntry {
        let primaryCompany = companies.first
        return BooksVaultEntry(
            slug: slug,
            summary: BooksVaultSummary(
                meta: nil,
                legalName: primaryCompany?.legalName ?? slug,
                companyCode: primaryCompany?.code,
                currency: primaryCompany?.currency
            )
        )
    }

    enum CodingKeys: String, CodingKey {
        case slug
        case businessProfile = "business_profile"
        case schemaVersion = "schema_version"
        case lastSeq = "last_seq"
        case eventCount = "event_count"
        case companies
        case walMode = "wal_mode"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        slug = try c.decode(String.self, forKey: .slug)
        businessProfile = try? c.decodeIfPresent(String.self, forKey: .businessProfile)
        schemaVersion = try? c.decodeIfPresent(Int.self, forKey: .schemaVersion)
        lastSeq = try? c.decodeIfPresent(Int.self, forKey: .lastSeq)
        eventCount = try? c.decodeIfPresent(Int.self, forKey: .eventCount)
        companies = (try? c.decode([CompanySummary].self, forKey: .companies)) ?? []
        walMode = try? c.decodeIfPresent(Bool.self, forKey: .walMode)
    }
}

/// Response payload of `GET /api/v2/tenants`.
public struct V2TenantListResponse: Equatable, Sendable, Codable {
    public let tenants: [V2TenantSummary]

    public init(tenants: [V2TenantSummary]) {
        self.tenants = tenants
    }
}
