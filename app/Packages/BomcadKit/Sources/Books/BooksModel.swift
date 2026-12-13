import AppKit
import Design
import Engine
import Foundation
import Observation

/// Thin native Books window state hosting the unified `web/app` bundle against a private
/// per-company `/api/v2` vault folder with macOS App Sandbox bookmark persistence.
@MainActor
@Observable
public final class BooksModel {
    public let projectRoot: String
    public let isStandalone: Bool
    public private(set) var availableProjectRoot: String?
    @ObservationIgnored private var selectionID = UUID()
    @ObservationIgnored public var requests: Requests
    @ObservationIgnored private let registry: BooksVaultRegistry
    @ObservationIgnored private let defaults: UserDefaults

    public var vaultPath: String? {
        didSet { if oldValue != vaultPath { clearCompany() } }
    }
    public var section: BooksSection = .review
    public var reloadToken = 0
    public var showingSetup = false

    public var density: BooksDensity {
        didSet { defaults.set(density.rawValue, forKey: BooksDensity.booksDefaultsKey) }
    }

    public var appearance: BooksAppearance {
        didSet { defaults.set(appearance.rawValue, forKey: BooksAppearance.booksDefaultsKey) }
    }

    public private(set) var vaultSummary: Loadable<BooksVaultSummary>?
    public private(set) var isRefreshing = false
    public var statusBanner: String?
    public var errorBanner: String?

    public init(
        projectRoot: String,
        requests: Requests,
        registry: BooksVaultRegistry = .shared,
        defaults: UserDefaults = .standard,
        isStandalone: Bool = false,
        linkedProjectRoot: String? = nil,
        initialVaultPath: String? = nil
    ) {
        let root = FolderPath.standard(projectRoot)
        self.projectRoot = root
        self.isStandalone = isStandalone
        self.requests = requests
        self.registry = registry
        self.defaults = defaults
        self.density = BooksDensity(rawValue: defaults.string(forKey: BooksDensity.booksDefaultsKey) ?? "") ?? .comfortable
        self.appearance = BooksAppearance(rawValue: defaults.string(forKey: BooksAppearance.booksDefaultsKey) ?? "") ?? .system
        self.vaultPath = initialVaultPath
            ?? linkedProjectRoot.flatMap { registry.linkedVaultPath(forProjectRoot: $0) }
            ?? registry.linkedVaultPath(forProjectRoot: root)
        setAvailableProjectRoot(linkedProjectRoot ?? (isStandalone ? nil : root))
    }

    public func setAvailableProjectRoot(_ path: String?) {
        guard let path, path.hasPrefix("/"), !(isStandalone && FolderPath.standard(path) == projectRoot),
              !Self.isInternalFolder(path)
        else {
            availableProjectRoot = nil
            return
        }
        availableProjectRoot = FolderPath.standard(path)
    }

    private static func isInternalFolder(_ path: String) -> Bool {
        FolderPath.standard(path).hasSuffix("/Application Support/Bomcad/BooksWorkspace")
    }

    public var linkedProjectRoot: String? {
        guard let path = vaultSummary?.value?.meta.linkedCadProject, path.hasPrefix("/"),
              !Self.isInternalFolder(path)
        else { return nil }
        let root = FolderPath.standard(path)
        guard !isStandalone || root != projectRoot else { return nil }
        return root
    }

    public var currency: String {
        vaultSummary?.value?.meta.currency ?? "USD"
    }

    public var tenantSlug: String? {
        vaultSummary?.value?.meta.tenantSlug
    }

    public var recentVaults: [BooksVaultRegistry.SavedVault] {
        registry.recentVaults()
    }

    public func createCompanyVault(
        at url: URL,
        companyCode: String,
        legalName: String,
        currency: String = "USD",
        fiscalStartMonth: Int = 1,
        linkCurrentProject: Bool = true
    ) async throws {
        let stdPath = FolderPath.standard(url.path(percentEncoded: false))
        let accessing = url.startAccessingSecurityScopedResource()
        defer { if accessing { url.stopAccessingSecurityScopedResource() } }

        let cleanName = legalName.trimmingCharacters(in: .whitespacesAndNewlines)
        let cleanCode = companyCode.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        let cleanCurrency = currency.trimmingCharacters(in: .whitespacesAndNewlines).uppercased()
        guard !cleanName.isEmpty, !cleanCode.isEmpty else {
            throw EngineError(code: "bad_request", message: "Enter a company name and code.")
        }

        try FileManager.default.createDirectory(at: url, withIntermediateDirectories: true)
        try? FileManager.default.setAttributes([.posixPermissions: 0o700], ofItemAtPath: stdPath)

        let slug = Self.slugify(cleanCode.isEmpty ? cleanName : "\(cleanCode)-\(cleanName)")
        let payload: [String: Any] = [
            "slug": slug,
            "legal_name": cleanName,
            "company_code": cleanCode,
            "business_profile": "smb_general",
            "currency": cleanCurrency.isEmpty ? "USD" : cleanCurrency,
            "fiscal_year_start_month": fiscalStartMonth,
            "country_iso2": "US",
        ]
        let bodyData = try JSONSerialization.data(withJSONObject: payload)
        let bodyText = String(decoding: bodyData, as: UTF8.self)

        struct BridgeReply: Decodable {
            let status: Int
            let body: String
        }

        let reply: BridgeReply = try await requests.call(
            "v2.request",
            [
                "data_dir": .string(stdPath),
                "method": .string("POST"),
                "path": .string("/api/v2/tenants"),
                "body": .string(bodyText),
                "use_local_owner": .bool(true),
            ]
        )
        guard reply.status == 201 || reply.status == 200 || reply.status == 409 else {
            let detail = Data(base64Encoded: reply.body).flatMap { String(data: $0, encoding: .utf8) } ?? "HTTP \(reply.status)"
            throw EngineError(code: "internal", message: "Couldn’t create company vault: \(detail)")
        }

        let link = linkCurrentProject ? availableProjectRoot : nil
        let meta = BooksCompanyMeta(
            tenantSlug: slug,
            companyCode: cleanCode,
            legalName: cleanName,
            currency: cleanCurrency.isEmpty ? "USD" : cleanCurrency,
            fiscalYearStartMonth: fiscalStartMonth,
            linkedCadProject: link
        )
        let marker = url.appending(path: "books-company.json")
        let encoded = try JSONEncoder().encode(meta)
        try encoded.write(to: marker, options: .atomic)

        let summary = BooksVaultSummary(vaultPath: stdPath, meta: meta, eventCount: 0)
        vaultPath = stdPath
        remember(summary, at: url)
        if let link, link != projectRoot {
            registry.link(vaultPath: stdPath, toProjectRoot: link)
        }
        statusBanner = "Created books for \(cleanName)."
        reloadToken += 1
    }

    public func openVault(at url: URL) async {
        registry.grantAccess(to: url)
        await openVault(path: url.path(percentEncoded: false))
    }

    public func openVault(path: String) async {
        let accessible = registry.ensureAccessible(path: path)
        let folder = URL(fileURLWithPath: accessible, isDirectory: true)
        vaultPath = accessible
        let currentSelection = selectionID
        isRefreshing = true
        errorBanner = nil
        statusBanner = nil
        defer { if selectionID == currentSelection { isRefreshing = false } }

        guard FolderPath.isCompanyFolder(folder) else {
            vaultSummary = .failed(EngineError(code: "not_found", message: "This folder does not contain a Bomcad Books company."))
            errorBanner = "Choose an existing Books company folder or create a new company."
            return
        }

        do {
            let meta = try readCompanyMeta(in: folder)
            let eventCount = await fetchTenantEventCount(dataDir: accessible, slug: meta.tenantSlug)
            guard selectionID == currentSelection else { return }
            let summary = BooksVaultSummary(vaultPath: accessible, meta: meta, eventCount: eventCount)
            remember(summary, at: folder)
            reloadToken += 1
        } catch {
            guard selectionID == currentSelection else { return }
            vaultSummary = .failed(EngineError(error))
            errorBanner = "Couldn’t open company records: \(error.localizedDescription)"
        }
    }

    public func detachVault() {
        vaultPath = nil
        registry.unlinkProjectRoot(projectRoot)
    }

    public func reloadWebApp() {
        reloadToken += 1
        if let path = vaultPath {
            Task { await openVault(path: path) }
        }
    }

    public func syncRoute(_ route: String) {
        let clean = route.hasPrefix("/") ? String(route.dropFirst()) : route
        if let target = BooksSection.allCases.first(where: { $0.route == clean || $0.rawValue == clean }) {
            section = target
        }
    }

    private func remember(_ summary: BooksVaultSummary, at url: URL) {
        vaultSummary = .loaded(summary)
        registry.record(
            vaultURL: url,
            companyName: summary.meta.legalName,
            companyCode: summary.meta.companyCode,
            currency: summary.meta.currency
        )
        registry.link(vaultPath: summary.vaultPath, toProjectRoot: projectRoot)
        showingSetup = false
    }

    private func clearCompany() {
        selectionID = UUID()
        vaultSummary = nil
        isRefreshing = false
        statusBanner = nil
        errorBanner = nil
    }

    private func readCompanyMeta(in folder: URL) throws -> BooksCompanyMeta {
        let v2Marker = folder.appending(path: "books-company.json")
        if let data = try? Data(contentsOf: v2Marker),
           let meta = try? JSONDecoder().decode(BooksCompanyMeta.self, from: data)
        {
            return meta
        }
        // Support reading metadata from a legacy vault.json so existing companies remain accessible.
        let legacy = folder.appending(path: "vault.json")
        let data = try Data(contentsOf: legacy)
        struct LegacyVaultMeta: Decodable {
            let company_code: String
            let legal_name: String
            let currency: String
            let fiscal_year_start_month: Int?
            let linked_cad_project: String?
        }
        let decoded = try JSONDecoder().decode(LegacyVaultMeta.self, from: data)
        return BooksCompanyMeta(
            tenantSlug: Self.slugify(decoded.company_code),
            companyCode: decoded.company_code,
            legalName: decoded.legal_name,
            currency: decoded.currency,
            fiscalYearStartMonth: decoded.fiscal_year_start_month ?? 1,
            linkedCadProject: decoded.linked_cad_project
        )
    }

    private func fetchTenantEventCount(dataDir: String, slug: String) async -> Int {
        struct BridgeReply: Decodable {
            let status: Int
            let body: String
        }
        struct TenantEnvelope: Decodable {
            struct DataBody: Decodable {
                let event_count: Int?
            }
            let data: DataBody
        }
        guard let reply: BridgeReply = try? await requests.call(
            "v2.request",
            [
                "data_dir": .string(dataDir),
                "method": .string("GET"),
                "path": .string("/api/v2/tenants/\(slug)"),
                "use_local_owner": .bool(true),
            ]
        ),
            reply.status == 200,
            let raw = Data(base64Encoded: reply.body),
            let decoded = try? JSONDecoder().decode(TenantEnvelope.self, from: raw)
        else { return 0 }
        return decoded.data.event_count ?? 0
    }

    static func slugify(_ raw: String) -> String {
        let lower = raw.lowercased()
        let mapped = lower.map { ($0.isASCII && ($0.isLetter || $0.isNumber)) ? $0 : "-" }
        let collapsed = String(mapped)
            .split(separator: "-", omittingEmptySubsequences: true)
            .joined(separator: "-")
        let trimmed = String(collapsed.prefix(40))
        return trimmed.isEmpty ? "company" : trimmed
    }
}
