import Design
import Engine
import Foundation
import Testing

@testable import Books

@MainActor
struct CompanySwitchTests {
    @Test func standaloneAndProjectConnectionsPersistAndSwitchCleanly() async throws {
        let fixture = try Companies()
        defer { fixture.remove() }

        let standalone = fixture.model()
        #expect(standalone.companyPath == nil)
        #expect(standalone.availableProjectRoot == nil)

        standalone.setAvailableProjectRoot(fixture.project.path)
        #expect(standalone.availableProjectRoot == FolderPath.standard(fixture.project.path))
        standalone.setAvailableProjectRoot(fixture.root.path)
        #expect(standalone.availableProjectRoot == nil)

        try await standalone.createCompany(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        #expect(FolderPath.isCompanyFolder(fixture.shop))
        #expect(!FolderPath.isCompanyFolder(fixture.root))
        #expect(standalone.companySummary?.value?.meta.linkedCadProject == nil)
        #expect(standalone.linkedProjectRoot == nil)

        let project = BooksModel(
            projectRoot: fixture.project.path,
            requests: fixture.requests,
            registry: fixture.registry,
            defaults: fixture.defaults
        )
        try await project.createCompany(at: fixture.other, companyCode: "B02", legalName: "Other", currency: "EUR")
        #expect(project.linkedProjectRoot == FolderPath.standard(fixture.project.path))
        #expect(standalone.companyName == "Shop")
        #expect(fixture.model().companyPath == FolderPath.standard(fixture.shop.path))

        let linked = fixture.model(project: fixture.project.path)
        #expect(linked.companyPath == FolderPath.standard(fixture.other.path))

        let restored = fixture.model(project: fixture.project.path, company: fixture.shop.path)
        #expect(restored.companyPath == fixture.shop.path)

        await standalone.openCompany(path: fixture.other.path)
        #expect(standalone.linkedProjectRoot == FolderPath.standard(fixture.project.path))
        #expect(standalone.companyDetail == "B02 · EUR")
    }

    @Test func openingAnInvalidFolderClearsThePreviousCompany() async throws {
        let fixture = try Companies()
        defer { fixture.remove() }

        let books = fixture.model()
        try await books.createCompany(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        await books.openCompany(path: fixture.project.path)

        #expect(books.companySummary?.value == nil)
        #expect(books.errorBanner != nil)
        #expect(fixture.model().companyPath == FolderPath.standard(fixture.shop.path))
    }
}

@MainActor
private struct Companies {
    let root = FileManager.default.temporaryDirectory.appending(path: "books-switch-\(UUID())")
    let suite = "test.bomcad.books.\(UUID())"
    let defaults: UserDefaults
    let registry: BooksCompanyRegistry
    let requests: Requests
    var shop: URL { root.appending(path: "shop") }
    var other: URL { root.appending(path: "other") }
    var project: URL { root.appending(path: "project") }

    init() throws {
        let defaults = UserDefaults(suiteName: suite)!
        self.defaults = defaults
        registry = BooksCompanyRegistry(defaults: defaults)
        try FileManager.default.createDirectory(at: root.appending(path: "project"), withIntermediateDirectories: true)
        requests = Requests { _, raw in
            let obj = (try? JSONSerialization.jsonObject(with: Data(raw.utf8))) as? [String: Any]
            let method = obj?["method"] as? String ?? "GET"
            let status = method == "POST" ? 201 : 200
            let encoded = Data(#"{"ok":true,"data":{"event_count":0}}"#.utf8).base64EncodedString()
            return Data(
                #"{"ok":true,"result":{"status":\#(status),"contentType":"application/json","body":"\#(encoded)"}}"#.utf8
            )
        }
    }

    func model(project: String? = nil, company: String? = nil) -> BooksModel {
        BooksModel(
            projectRoot: root.path,
            requests: requests,
            registry: registry,
            defaults: defaults,
            isStandalone: true,
            linkedProjectRoot: project,
            companyPath: company
        )
    }

    func remove() {
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: root)
    }
}
