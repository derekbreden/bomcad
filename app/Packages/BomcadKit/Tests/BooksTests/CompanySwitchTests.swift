import Design
import Engine
import Foundation
import Testing
@testable import Books

@MainActor
struct CompanySwitchTests {
    @Test func standaloneAndProjectConnections() async throws {
        let fixture = try Companies()
        defer { fixture.remove() }
        let standalone = fixture.model()
        #expect(standalone.vaultPath == nil)
        #expect(standalone.availableProjectRoot == nil)
        standalone.setAvailableProjectRoot(fixture.project.path)
        #expect(standalone.availableProjectRoot == FolderPath.standard(fixture.project.path))
        standalone.setAvailableProjectRoot(fixture.root.path)
        #expect(standalone.availableProjectRoot == nil)
        try await standalone.createBlankVault(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        #expect(FolderPath.isCompanyFolder(fixture.shop))
        #expect(!FolderPath.isCompanyFolder(fixture.root))
        #expect(standalone.vaultSummary?.value?.meta.linkedCadProject == nil)
        #expect(standalone.linkedProjectRoot == nil)
        let project = BooksModel(
            projectRoot: fixture.project.path, requests: .engine(fixture.engine),
            registry: fixture.registry, defaults: fixture.defaults
        )
        try await project.createBlankVault(at: fixture.other, companyCode: "B02", legalName: "Other", currency: "EUR")
        #expect(project.linkedProjectRoot == FolderPath.standard(fixture.project.path))
        #expect(standalone.companyName == "Shop")
        #expect(fixture.model().vaultPath == FolderPath.standard(fixture.shop.path))
        let legacy = fixture.model(project: fixture.project.path)
        #expect(legacy.vaultPath == FolderPath.standard(fixture.other.path))
        let restored = fixture.model(project: fixture.project.path, company: fixture.shop.path)
        #expect(restored.vaultPath == fixture.shop.path)
        await standalone.openVault(path: fixture.other.path)
        #expect(standalone.linkedProjectRoot == FolderPath.standard(fixture.project.path))
        #expect(standalone.companyDetail == "B02 · EUR")
        standalone.detachVault()
        #expect(standalone.companyDetail == nil)
        #expect(fixture.model().vaultPath == nil)
        #expect(fixture.model(project: fixture.project.path).vaultPath == FolderPath.standard(fixture.other.path))
    }

    @Test func oldSignOffCannotApproveANewAction() async throws {
        let fixture = try Companies()
        defer { fixture.remove() }
        let books = fixture.model()
        try await books.createBlankVault(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        let old = BooksSignOffRequest(title: "A", summary: "Old company")
        books.requestSignOff(old) { _, _ in Issue.record("The previous company's approval ran.") }
        #expect(books.pendingSignOff?.id == old.id)
        try await books.createBlankVault(at: fixture.other, companyCode: "B02", legalName: "Other")
        #expect(books.pendingSignOff == nil)
        let next = BooksSignOffRequest(title: "B", summary: "Current company")
        var accepted = 0
        books.requestSignOff(next) { _, _ in accepted += 1 }
        await #expect(throws: CancellationError.self) {
            try await books.executePendingSignOff(requestID: old.id, actor: "Owner", note: "")
        }
        #expect(accepted == 0)
        try await books.executePendingSignOff(requestID: next.id, actor: "Owner", note: "")
        #expect(accepted == 1)
        #expect(books.pendingSignOff == nil)
        await #expect(throws: CancellationError.self) {
            try await books.executePendingSignOff(requestID: next.id, actor: "Owner", note: "")
        }
        books.requestSignOff(old) { _, _ in Issue.record("Dismissed approval ran.") }
        books.pendingSignOff = nil
        await #expect(throws: CancellationError.self) {
            try await books.executePendingSignOff(requestID: old.id, actor: "Owner", note: "")
        }
    }

    @Test(arguments: ["books.vault.summary", "books.dashboard", "books.reconcile.status", "books.reports.statements"])
    func staleRepliesCannotChangeTheDisplayedCompany(delayedOperation: String) async throws {
        let fixture = try Companies()
        defer { fixture.remove() }
        let books = fixture.model()
        let engine = fixture.engine
        try await books.createBlankVault(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        try await books.createBlankVault(at: fixture.other, companyCode: "B02", legalName: "Other", currency: "EUR")
        let started = AsyncStream<Void>.makeStream()
        let resume = AsyncStream<Void>.makeStream()
        books.requests = Requests { op, text in
            let reply = await engine.send(text)
            if op == delayedOperation {
                started.continuation.finish()
                for await _ in resume.stream {}
            }
            return Data(reply.utf8)
        }
        let suspended = Task {
            await books.openVault(path: fixture.shop.path)
            started.continuation.finish()
        }
        for await _ in started.stream {}
        #expect(books.isRefreshing)
        books.requests = .engine(engine)
        await books.openVault(path: fixture.other.path)
        #expect(books.companyName == "Other")
        #expect(!books.isRefreshing)
        let latest = books.dashboard
        let statements = books.financialStatements
        resume.continuation.finish()
        await suspended.value
        #expect(books.companyName == "Other")
        #expect(books.currency == "EUR")
        #expect(books.dashboard == latest)
        #expect(books.financialStatements == statements)
        #expect(books.errorBanner == nil)
        #expect(fixture.model().vaultPath == FolderPath.standard(fixture.other.path))
    }

    @Test func openingAnInvalidFolderClearsThePreviousCompany() async throws {
        let fixture = try Companies()
        defer { fixture.remove() }
        let books = fixture.model()
        try await books.createBlankVault(at: fixture.shop, companyCode: "A01", legalName: "Shop")
        books.lastStatementImportSummary = "Private import"
        books.selectedReconcileAccount = "2050"
        await books.openVault(path: fixture.project.path)
        #expect(books.vaultSummary?.value == nil)
        #expect(books.errorBanner != nil)
        #expect(books.dashboard == nil)
        #expect(books.accounts.isEmpty)
        #expect(books.financialStatements == nil)
        #expect(books.reconciliation == nil)
        #expect(books.lastStatementImportSummary == nil)
        #expect(books.selectedReconcileAccount == "1100")
        #expect(fixture.model().vaultPath == FolderPath.standard(fixture.shop.path))
    }
}

@MainActor
private struct Companies {
    let root = FileManager.default.temporaryDirectory.appending(path: "books-switch-\(UUID())")
    let suite = "test.bomcad.books.\(UUID())"
    let defaults: UserDefaults
    let registry: BooksVaultRegistry
    let engine: Engine
    var shop: URL { root.appending(path: "shop") }
    var other: URL { root.appending(path: "other") }
    var project: URL { root.appending(path: "project") }

    init() throws {
        let defaults = UserDefaults(suiteName: suite)!
        self.defaults = defaults
        registry = BooksVaultRegistry(defaults: defaults)
        try FileManager.default.createDirectory(at: root.appending(path: "project"), withIntermediateDirectories: true)
        engine = try Engine(cacheDirectory: root.appending(path: "cache"), appVersion: "test")
    }

    func model(project: String? = nil, company: String? = nil) -> BooksModel {
        BooksModel(projectRoot: root.path, requests: .engine(engine), registry: registry, defaults: defaults,
                   isStandalone: true, linkedProjectRoot: project, initialVaultPath: company)
    }

    func remove() {
        defaults.removePersistentDomain(forName: suite)
        try? FileManager.default.removeItem(at: root)
    }
}
