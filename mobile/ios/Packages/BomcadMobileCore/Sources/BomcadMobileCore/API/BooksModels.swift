import Foundation

/// Live response payload of `GET /api/books/vaults`.
public struct BooksVaultList: Equatable, Sendable, Codable {
    public let count: Int
    public let vaults: [BooksVaultEntry]

    public init(count: Int, vaults: [BooksVaultEntry]) {
        self.count = count
        self.vaults = vaults
    }
}

public struct BooksVaultEntry: Identifiable, Equatable, Hashable, Sendable, Codable {
    public var id: String { slug }
    public let slug: String
    public let summary: BooksVaultSummary?

    public init(slug: String, summary: BooksVaultSummary? = nil) {
        self.slug = slug
        self.summary = summary
    }

    public var displayName: String {
        if let name = summary?.effectiveLegalName, !name.isEmpty {
            return name
        }
        return slug == "." ? "Workspace" : slug
    }

    public var detailSubtitle: String {
        let file = slug == "." ? "Workspace" : slug
        let parts = [summary?.effectiveCompanyCode, summary?.effectiveCurrency, file]
            .compactMap { $0?.trimmingCharacters(in: .whitespacesAndNewlines) }
            .filter { !$0.isEmpty }
        return parts.joined(separator: " · ")
    }
}

public struct BooksVaultSummary: Equatable, Hashable, Sendable, Codable {
    public let meta: BooksVaultMeta?
    public let legalName: String?
    public let companyCode: String?
    public let currency: String?

    public var effectiveLegalName: String? {
        meta?.legalName ?? legalName
    }

    public var effectiveCompanyCode: String? {
        meta?.companyCode ?? companyCode
    }

    public var effectiveCurrency: String? {
        meta?.currency ?? currency
    }

    enum CodingKeys: String, CodingKey {
        case meta
        case legalName = "legal_name"
        case companyCode = "company_code"
        case currency
    }
}

public struct BooksVaultMeta: Equatable, Hashable, Sendable, Codable {
    public let legalName: String?
    public let companyCode: String?
    public let currency: String?

    enum CodingKeys: String, CodingKey {
        case legalName = "legal_name"
        case companyCode = "company_code"
        case currency
    }
}

/// Request body for `POST /api/books/op/books.receipts.ingest`.
/// Preserves owner confirmation (`confirmed: true`) and server-side RBAC sign-off.
public struct BooksReceiptIngestRequest: Equatable, Sendable, Encodable {
    public let vault: String
    public let filename: String
    public let mimeType: String
    public let contentBase64: String?
    public let rawText: String?
    public let searchStatementAccount: String?
    public let confirmed: Bool

    public init(
        vault: String,
        filename: String,
        mimeType: String,
        contentData: Data?,
        rawText: String?,
        searchStatementAccount: String? = nil,
        confirmed: Bool
    ) {
        self.vault = vault
        self.filename = WebNavigationPolicy.sanitizeFilename(filename, mimeType: mimeType, fallbackBase: "receipt")
        self.mimeType = mimeType
        self.contentBase64 = contentData?.base64EncodedString()
        let trimmedText = rawText?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.rawText = (trimmedText?.isEmpty == false) ? trimmedText : nil
        let trimmedAcct = searchStatementAccount?.trimmingCharacters(in: .whitespacesAndNewlines)
        self.searchStatementAccount = (trimmedAcct?.isEmpty == false) ? trimmedAcct : nil
        self.confirmed = confirmed
    }

    enum CodingKeys: String, CodingKey {
        case vault
        case filename
        case mimeType = "mime_type"
        case contentBase64 = "content_base64"
        case rawText = "raw_text"
        case searchStatementAccount = "search_statement_account"
        case confirmed
    }
}

/// Response record returned by `POST /api/books/op/books.receipts.ingest`.
public struct BooksReceiptRecord: Identifiable, Equatable, Sendable, Codable {
    public var id: String { receiptID }
    public let receiptID: String
    public let attachmentID: String?
    public let filename: String
    public let mimeType: String?
    public let status: String
    public let duplicateOfReceiptID: String?
    public let extracted: ExtractedReceiptFields?

    public var isDuplicate: Bool {
        duplicateOfReceiptID != nil
    }

    enum CodingKeys: String, CodingKey {
        case receiptID = "receipt_id"
        case attachmentID = "attachment_id"
        case filename
        case mimeType = "mime_type"
        case status
        case duplicateOfReceiptID = "duplicate_of_receipt_id"
        case extracted
    }
}

public struct ExtractedReceiptFields: Equatable, Sendable, Codable {
    public let vendor: String?
    public let date: String?
    public let total: String?
    public let suggestedCategory: String?

    enum CodingKeys: String, CodingKey {
        case vendor, date, total
        case suggestedCategory = "suggested_category"
    }

    public init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: CodingKeys.self)
        vendor = try? c.decodeIfPresent(String.self, forKey: .vendor)
        date = try? c.decodeIfPresent(String.self, forKey: .date)
        if let str = try? c.decodeIfPresent(String.self, forKey: .total) {
            total = str
        } else if let num = try? c.decodeIfPresent(Double.self, forKey: .total) {
            total = String(format: "%.2f", num)
        } else {
            total = nil
        }
        suggestedCategory = try? c.decodeIfPresent(String.self, forKey: .suggestedCategory)
    }
}
