import Design
import Engine
import Foundation
import Testing

@testable import Books

@MainActor
struct BooksTests {
    @Test func fiveBooksDestinationsMapToUnifiedWebAppRoutes() {
        #expect(BooksSection.allCases.map(\.title) == [
            "Review", "Money out", "Money in", "Banking", "Assets, loans & tax",
        ])
        #expect(BooksSection.allCases.map(\.route) == [
            "books/review", "books/money-out", "books/money-in", "books/banking", "books/assets-tax",
        ])
    }

    @Test func creatingAndReopeningACompanyGoesThroughTheTenantsApi() async throws {
        let root = FileManager.default.temporaryDirectory.appending(path: "books-test-\(UUID())")
        let companyDir = root.appending(path: "acme-books")
        let projectDir = root.appending(path: "pump-mount")
        try FileManager.default.createDirectory(at: projectDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: root) }

        let suite = "test.bomcad.books.\(UUID())"
        let defaults = UserDefaults(suiteName: suite)!
        defer { defaults.removePersistentDomain(forName: suite) }
        let registry = BooksCompanyRegistry(defaults: defaults)

        actor RecordedPaths {
            private(set) var items: [String] = []
            func append(_ path: String) { items.append(path) }
        }
        let recorded = RecordedPaths()
        let requests = Requests { op, raw in
            #expect(op == "api.request")
            let obj = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
            let path = obj?["path"] as? String ?? ""
            await recorded.append(path)
            let status = path == "/api/tenants" ? 201 : 200
            let json = path == "/api/tenants"
                ? #"{"ok":true,"data":{"slug":"us01-acme-hardware"}}"#
                : #"{"ok":true,"data":{"event_count":4}}"#
            let encoded = Data(json.utf8).base64EncodedString()
            return Data(
                #"{"ok":true,"result":{"status":\#(status),"contentType":"application/json","body":"\#(encoded)"}}"#.utf8
            )
        }

        let model = BooksModel(
            projectRoot: projectDir.path(percentEncoded: false),
            requests: requests,
            registry: registry,
            defaults: defaults
        )
        try await model.createCompany(
            at: companyDir,
            companyCode: "US01",
            legalName: "Acme Hardware",
            currency: "USD",
            fiscalStartMonth: 1,
            linkCurrentProject: true
        )

        #expect(FolderPath.isCompanyFolder(companyDir))
        #expect(model.companySummary?.value?.meta.legalName == "Acme Hardware")
        #expect(model.companySummary?.value?.meta.companyCode == "US01")
        #expect(model.linkedProjectRoot == FolderPath.standard(projectDir.path(percentEncoded: false)))

        let reopened = BooksModel(
            projectRoot: projectDir.path(percentEncoded: false),
            requests: requests,
            registry: registry,
            defaults: defaults
        )
        let companyPath = try #require(reopened.companyPath)
        await reopened.openCompany(path: companyPath)
        #expect(reopened.companySummary?.value?.meta.legalName == "Acme Hardware")
        #expect(reopened.companySummary?.value?.eventCount == 4)
        let seenPaths = await recorded.items
        #expect(seenPaths.contains("/api/tenants"))
        #expect(seenPaths.contains("/api/tenants/us01-acme-hardware"))

        model.syncRoute("books/banking")
        #expect(model.section == .reconcile)
    }
}
