import Foundation

/// Bidirectional parser and serializer matching Bomcad's browser deep links (`web/erp/lib/navigation.js`).
///
/// Supported browser deep-link hashes:
/// - `#engineering/parts?part=PM-0001&mode=fit&a=SolidA&b=SolidB`
/// - `#engineering/parts?part=PM-0001&mode=print&layer=12`
/// - `#engineering/materials?part=PM-0001`
/// - `#engineering/checks`, `#engineering/changes`, `#engineering/guides`
/// - `#books/review`, `#books/money_out`, `#books/money_in`, `#books/banking`, `#books/builds_close`
/// - `#overview`, `#copilots`, `#configurator`, `#eto-ecm`, `#mrp`, `#ledger`, `#mes`, `#wms-pm`, `#sap-atp`, `#field`, `#finance`, `#compliance`
///
/// Security invariant (matching `web/erp/lib/navigation.js`):
/// A URL can name a view inside the connected workspace. It NEVER grants access,
/// embeds credentials, switches servers silently, or selects a private company vault.
public enum DeepLinkRouter {
    /// Parses a `#hash` fragment (with or without leading `#` or `/`).
    public static func parseHash(_ rawHash: String) -> BomcadDestination {
        var cleaned = rawHash.trimmingCharacters(in: .whitespacesAndNewlines)
        while cleaned.hasPrefix("#") || cleaned.hasPrefix("/") {
            cleaned.removeFirst()
        }
        guard !cleaned.isEmpty else {
            return .operations(.overview)
        }

        let parts = cleaned.split(separator: "?", maxSplits: 1, omittingEmptySubsequences: false)
        let routePart = String(parts[0]).trimmingCharacters(in: .whitespacesAndNewlines)
        let queryString = parts.count > 1 ? String(parts[1]) : ""
        let segments = routePart.split(separator: "/", omittingEmptySubsequences: true).map(String.init)

        guard let head = segments.first else {
            return .operations(.overview)
        }

        switch head {
        case "engineering":
            let sectionRaw = segments.count > 1 ? segments[1] : "parts"
            let section = EngineeringSection(rawValue: sectionRaw) ?? .parts
            let query = parseQueryItems(queryString)
            let part = query["part"]
            let mode = query["mode"].flatMap(EngineeringPartMode.init(rawValue:)) ?? .threeD
            let layer = query["layer"].flatMap(Int.init).map { max(1, $0) } ?? 1
            let a = query["a"]
            let b = query["b"]
            return .engineering(
                EngineeringLocation(
                    section: section,
                    partID: part,
                    mode: mode,
                    layer: layer,
                    fitA: a,
                    fitB: b
                )
            )

        case "books":
            let sectionRaw = segments.count > 1 ? segments[1] : "review"
            let section = Self.parseBooksSection(sectionRaw)
            return .books(section)

        case "operations":
            let routeRaw = segments.count > 1 ? segments[1] : "overview"
            return .operations(Self.parseOperationsRoute(routeRaw))

        default:
            return .operations(Self.parseOperationsRoute(routePart))
        }
    }

    private static func parseBooksSection(_ raw: String) -> BooksSection {
        if let direct = BooksSection(rawValue: raw) {
            return direct
        }
        switch raw.lowercased() {
        case "overview", "inbox": return .review
        case "bills", "expenses", "receipts", "vendors", "money-out": return .moneyOut
        case "invoices", "customers", "quotes", "money-in": return .moneyIn
        case "accounts", "reconcile", "transfers": return .banking
        case "close", "reports", "statements", "builds-close": return .buildsClose
        default: return .review
        }
    }

    private static func parseOperationsRoute(_ raw: String) -> OperationsRoute {
        if let direct = OperationsRoute(rawValue: raw) {
            return direct
        }
        switch raw.lowercased() {
        case "proposals", "approvals": return .copilots
        case "planning", "md04", "md07": return .mrp
        case "inventory", "stock", "remnants": return .ledger
        case "shop-floor", "shop_floor", "work-orders": return .mes
        case "warehouse", "wms", "maintenance": return .wmsPm
        case "sales", "quotes", "atp": return .sapAtp
        case "field-service", "field_service", "routes": return .field
        case "journal", "accounting", "gl": return .finance
        case "ecm", "changes": return .etoEcm
        default: return .overview
        }
    }

    /// Parses an incoming URL for the active configured server (same-origin web URL with `#hash`
    /// OR `bomcad://` app deep link). Cross-origin `https://` URLs return `nil` so untrusted
    /// links cannot redirect the user to another server.
    public static func parseIncomingURL(_ url: URL, configuredServer: ValidatedServerURL?) -> BomcadDestination? {
        let scheme = url.scheme?.lowercased() ?? ""

        if scheme == "bomcad" {
            if let fragment = url.fragment, !fragment.isEmpty {
                return parseHash(fragment)
            }
            // Support direct `bomcad://engineering/parts?part=PM-0001&mode=fit`
            var combined = ""
            if let host = url.host, !host.isEmpty, host != "open" {
                combined = host + url.path
            } else {
                combined = url.path
            }
            if let query = url.query, !query.isEmpty {
                combined += "?\(query)"
            }
            guard !combined.trimmingCharacters(in: CharacterSet(charactersIn: "/")).isEmpty else {
                return nil
            }
            return parseHash(combined)
        }

        if let configuredServer, ServerURLPolicy.isSameOrigin(url, as: configuredServer) {
            if let fragment = url.fragment, !fragment.isEmpty {
                return parseHash(fragment)
            }
            return .operations(.overview)
        }

        return nil
    }

    /// Serializes a destination into the canonical browser `#hash` matching `web/erp/lib/navigation.js`.
    public static func hash(for destination: BomcadDestination) -> String {
        switch destination {
        case .engineering(let loc):
            return engineeringHash(loc)
        case .operations(let route):
            return "#\(route.rawValue)"
        case .books(let section):
            return "#books/\(section.rawValue)"
        }
    }

    /// Serializes an `EngineeringLocation` using the exact query parameter rules from `projectHash()`.
    public static func engineeringHash(_ loc: EngineeringLocation) -> String {
        var items: [URLQueryItem] = []
        if let partID = loc.partID, !partID.isEmpty {
            items.append(URLQueryItem(name: "part", value: partID))
        }
        if loc.mode != .threeD {
            items.append(URLQueryItem(name: "mode", value: loc.mode.rawValue))
        }
        if loc.layer > 1 {
            items.append(URLQueryItem(name: "layer", value: String(loc.layer)))
        }
        if let a = loc.fitA, !a.isEmpty, let b = loc.fitB, !b.isEmpty {
            items.append(URLQueryItem(name: "a", value: a))
            items.append(URLQueryItem(name: "b", value: b))
        }
        guard !items.isEmpty else {
            return "#engineering/\(loc.section.rawValue)"
        }
        var comp = URLComponents()
        comp.queryItems = items
        let qs = comp.percentEncodedQuery ?? ""
        return qs.isEmpty
            ? "#engineering/\(loc.section.rawValue)"
            : "#engineering/\(loc.section.rawValue)?\(qs)"
    }

    /// Builds a shareable browser deep link on the configured server.
    public static func shareURL(for destination: BomcadDestination, on server: ValidatedServerURL) -> URL? {
        ServerURLPolicy.workbenchURL(forHash: hash(for: destination), on: server)
    }

    private static func parseQueryItems(_ rawQuery: String) -> [String: String] {
        guard !rawQuery.isEmpty else { return [:] }
        var comp = URLComponents()
        comp.percentEncodedQuery = rawQuery
        var result: [String: String] = [:]
        for item in comp.queryItems ?? [] {
            if let value = item.value, !value.isEmpty {
                result[item.name] = value
            }
        }
        return result
    }
}
