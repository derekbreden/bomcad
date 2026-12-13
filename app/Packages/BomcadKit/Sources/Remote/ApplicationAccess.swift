import Foundation

struct ApplicationAccess: Decodable, Hashable, Sendable {
    let deviceID: String
    let connectionID: String
    let project: String
    let scope: ApplicationScope

    enum CodingKeys: String, CodingKey {
        case deviceID = "device_id"
        case connectionID = "connection_id"
        case project, scope
    }

    func arguments(for device: RemoteDevice, grant: Bool) -> [String: Any]? {
        guard device.id == deviceID, device.status == .connected, device.connectionID == connectionID,
            !connectionID.isEmpty, !project.isEmpty else { return nil }
        var arguments: [String: Any] = ["device_id": deviceID, "connection_id": connectionID, "project": project]
        if grant { arguments["scope"] = scope.arguments }
        return arguments
    }
}

struct ApplicationScope: Decodable, Hashable, Sendable {
    let operations: String?
    let books: String?
    let vault: String?
    let companies: [String]
    let plants: [String]

    init(operations: String?, books: String?, vault: String?, companies: [String], plants: [String]) {
        self.operations = operations
        self.books = books
        self.vault = vault
        self.companies = companies
        self.plants = plants
    }

    enum CodingKeys: String, CodingKey { case operations, books, vault, companies, plants }

    init(from decoder: Decoder) throws {
        let keys = try decoder.container(keyedBy: CodingKeys.self)
        operations = try keys.decodeIfPresent(String.self, forKey: .operations)
        books = try keys.decodeIfPresent(String.self, forKey: .books)
        vault = try keys.decodeIfPresent(String.self, forKey: .vault)
        companies = try keys.decodeIfPresent([String].self, forKey: .companies) ?? []
        plants = try keys.decodeIfPresent([String].self, forKey: .plants) ?? []
    }

    var arguments: [String: Any] {
        var args: [String: Any] = ["companies": companies, "plants": plants]
        args["operations"] = operations
        args["books"] = books
        args["vault"] = vault
        return args
    }

    var description: String {
        var lines: [String] = []
        if let operations {
            let role = ApplicationRole(rawValue: operations)?.name ?? operations
            let companies = companies.isEmpty ? "All companies" : companies.joined(separator: ", ")
            let plants = plants.isEmpty ? "All plants" : plants.joined(separator: ", ")
            lines.append("Operations · \(role) · \(companies) · \(plants)")
        }
        if let books {
            let role = ApplicationRole(rawValue: books)?.name ?? books
            lines.append("Books · \(role) · \(vault ?? "Unknown file")")
        }
        return lines.joined(separator: "\n")
    }
}

struct ApplicationOptions: Decodable, Sendable {
    struct Vault: Decodable, Hashable, Sendable {
        let slug: String
        let companyName: String
        let companyCode: String
        let currency: String

        enum CodingKeys: String, CodingKey {
            case slug, currency
            case companyName = "company_name"
            case companyCode = "company_code"
        }

        var label: String { "\(companyName) · \(companyCode) · \(currency)" }
    }

    struct Company: Decodable, Hashable, Sendable {
        let code: String
        let name: String
    }

    struct Plant: Decodable, Hashable, Sendable {
        let id: String
        let name: String
        let company: String
    }

    let vaults: [Vault]
    let companies: [Company]
    let plants: [Plant]
}

enum ApplicationRole: String, CaseIterable, Sendable {
    case auditor, buyer, warehouse, shopFloor = "shop_floor", planner, sales, engineer, quality, accountant

    var name: String {
        switch self {
        case .auditor: "Auditor (read only)"
        case .shopFloor: "Shop floor"
        default: rawValue.capitalized
        }
    }

    var operationsExample: String? {
        switch self {
        case .auditor: nil
        case .buyer: "creating and approving purchase orders"
        case .warehouse: "receiving goods and posting stock movements"
        case .shopFloor: "recording production and posting stock movements"
        case .planner: "drafting purchase orders and updating production"
        case .sales, .engineer: "creating proposals for review"
        case .quality: "recording inspections and posting stock movements"
        case .accountant: "posting and reversing journal entries"
        }
    }
}

struct AccessDraft: Equatable {
    enum Limit: Hashable {
        case company(String)
        case plant(String)
        case project
    }

    var operations: ApplicationRole?
    var limit: Limit?
    var books: ApplicationRole?
    var vault: String?

    var changes: String {
        var lines: [String] = []
        if let example = operations?.operationsExample {
            lines.append("This device can make changes in Operations, including \(example).")
        }
        if books == .accountant {
            lines.append("This device can confirm and post transactions, reconcile accounts and close periods in Books.")
        }
        return lines.joined(separator: " ")
    }

    func scope(in options: ApplicationOptions) -> ApplicationScope? {
        guard operations != nil || books != nil else { return nil }
        var companies: [String] = []
        var plants: [String] = []
        if operations != nil {
            // The protocol's empty list opens every company. Only a deliberate selection can send it.
            switch limit {
            case .none: return nil
            case .company(let code):
                guard !code.isEmpty, options.companies.contains(where: { $0.code == code }) else { return nil }
                companies = [code]
            case .plant(let id):
                guard books == nil, !id.isEmpty, let plant = options.plants.first(where: { $0.id == id }),
                    !plant.company.isEmpty else { return nil }
                companies = [plant.company]
                plants = [id]
            case .project: break
            }
        }
        if let books {
            guard books == .auditor || books == .accountant, let vault, !vault.isEmpty,
                let file = options.vaults.first(where: { $0.slug == vault }),
                !file.companyCode.isEmpty else { return nil }
            if operations == nil && options.companies.contains(where: { $0.code == file.companyCode }) {
                companies = [file.companyCode]
            }
            guard companies.isEmpty || companies.contains(file.companyCode) else { return nil }
        }
        return ApplicationScope(
            operations: operations?.rawValue, books: books?.rawValue, vault: books == nil ? nil : vault,
            companies: companies, plants: plants)
    }
}
