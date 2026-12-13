import Foundation
import WebKit
import XCTest
@testable import BomcadMobile
import BomcadMobileCore

@MainActor
final class BomcadMobileiOSTests: XCTestCase {
    func testInjectedChromeScriptLocksToConfiguredOriginAndHidesDuplicatedChrome() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let script = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: .dark,
            density: .dense,
            focused3DViewport: false
        )

        XCTAssertTrue(script.contains(#"const EXPECTED_ORIGIN = "https://bomcad.example.com";"#))
        XCTAssertTrue(script.contains("if (window.location.origin !== EXPECTED_ORIGIN)"))
        XCTAssertTrue(script.contains(".erp-shell > header.topbar { display: none !important; }"))
        XCTAssertTrue(script.contains("#sidebar, #nav-scrim { display: none !important; }"))
        XCTAssertTrue(script.contains("URL.createObjectURL"))
        XCTAssertTrue(script.contains("blobDownload"))
    }

    func testFocused3DViewportScriptHidesNonViewerEngineeringPanels() throws {
        let server = try ServerURLPolicy.validate("http://127.0.0.1:8080")
        let script = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: .system,
            density: .comfortable,
            focused3DViewport: true
        )

        XCTAssertTrue(script.contains(".eng-header, .eng-info, .eng-panel, .eng-related { display: none !important; }"))
        XCTAssertTrue(script.contains("bomcad-viewer"))
    }

    func testSessionExportVaultSanitizesFilenamesAndWipesOnClear() throws {
        let vault = SessionExportVault()
        let item = try vault.store(
            data: Data("part,qty\nPM-0001,2\n".utf8),
            suggestedFilename: "../../unsafe/export.csv",
            mimeType: "text/csv"
        )

        XCTAssertEqual(item.filename, "export.csv")
        XCTAssertTrue(FileManager.default.fileExists(atPath: item.localURL.path))

        vault.clearAll()
        XCTAssertFalse(FileManager.default.fileExists(atPath: item.localURL.path))
    }

    func testAppSessionStartsDisconnectedWithNoHardcodedServerOrDemoState() {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)
        XCTAssertFalse(session.isConnected)
        XCTAssertNil(session.activeServer)
        XCTAssertTrue(session.savedProfiles.isEmpty)
        XCTAssertNil(session.engineeringManifest)
        XCTAssertTrue(session.booksVaults.isEmpty)
    }

    func testAppSessionDeepLinkUpdatesEngineeringContextWithoutSelectingPrivateVault() {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)
        session.applyDeepLinkDestination(
            DeepLinkRouter.parseHash("#engineering/parts?part=PM-0001&mode=fit&a=pump&b=cover")
        )
        XCTAssertEqual(session.selectedPartID, "PM-0001")
        XCTAssertEqual(session.selectedPartMode, .fit)
        XCTAssertEqual(session.selectedFitA, "pump")
        XCTAssertEqual(session.selectedFitB, "cover")
        XCTAssertEqual(
            session.canonicalCurrentDestination().canonicalHash,
            "#engineering/parts?part=PM-0001&mode=fit&a=pump&b=cover"
        )

        session.applyDeepLinkDestination(DeepLinkRouter.parseHash("#books/review"))
        XCTAssertEqual(session.destination, .books(.review))
        XCTAssertNil(session.selectedBooksVaultSlug)
    }

    func testWebControllerUsesNonPersistentDataStore() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let nonPersistent = WKWebsiteDataStore.nonPersistent()
        let vault = SessionExportVault()
        defer { vault.clearAll() }

        let controller = BomcadWebViewController(
            server: server,
            dataStore: nonPersistent,
            exportVault: vault,
            appearance: .system,
            density: .comfortable
        )
        defer { controller.tearDown() }

        XCTAssertFalse(controller.webView.configuration.websiteDataStore.isPersistent)
    }

    func testInjectedChromeScriptQueuesBooksVaultAndEntitySyncAcrossAsyncMounts() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let script = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: .light,
            density: .comfortable,
            focused3DViewport: false
        )

        XCTAssertTrue(script.contains("let pendingBooksVault = null;"))
        XCTAssertTrue(script.contains("let pendingEntityFilter = null;"))
        XCTAssertTrue(script.contains("function applyPendingBooksVault()"))
        XCTAssertTrue(script.contains("function applyPendingEntityFilter()"))
        XCTAssertTrue(script.contains("books-choose-company"))
        XCTAssertTrue(script.contains(".books-company-static[data-vault]"))
        XCTAssertTrue(script.contains("isBooksHash"))
        XCTAssertTrue(script.contains("isOperationsHash"))
    }

    func testWebControllerQueuesBooksVaultAndEntityFilterBeforeInitialLoad() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let nonPersistent = WKWebsiteDataStore.nonPersistent()
        let vault = SessionExportVault()
        defer { vault.clearAll() }

        let controller = BomcadWebViewController(
            server: server,
            dataStore: nonPersistent,
            exportVault: vault,
            appearance: .system,
            density: .comfortable
        )
        defer { controller.tearDown() }

        controller.selectBooksVault("pump-shop")
        controller.selectEntityFilter("US01")
        XCTAssertEqual(controller.desiredBooksVaultSlug, "pump-shop")
        XCTAssertEqual(controller.desiredEntityFilter, "US01")
    }

    func testAppSessionCapabilityGatesAreasAndEnforcesSingleCompanyChevronRules() {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)
        XCTAssertNil(session.confirmedRevisionOperatorRole)

        // 1. Headless CAD-only server hides Operations and Books (no area switcher chevron).
        let manifest = EngineeringManifest(project: "Pump Mount", roots: ["PM-0001"], parts: [])
        session.applyCapabilitySnapshot(
            health: ServerHealth(status: "ok", companies: [CompanySummary(code: "US01")], webERPAvailable: false),
            engineeringManifest: manifest,
            engineeringError: nil,
            booksVaults: [],
            booksProbeSucceeded: false,
            booksError: nil
        )
        XCTAssertEqual(session.availableAreas, [.engineering])
        XCTAssertFalse(session.canSwitchArea)
        XCTAssertFalse(session.canFilterOperationsCompanies)
        XCTAssertFalse(session.canSwitchBooksCompany)

        // 2. Operations + Books server (Engineering 404) switches away from Engineering and enforces single-vault chevron rule.
        session.applyCapabilitySnapshot(
            health: ServerHealth(
                status: "ok",
                companies: [CompanySummary(code: "US01"), CompanySummary(code: "DE01")],
                webERPAvailable: true
            ),
            engineeringManifest: nil,
            engineeringError: .notFound("No CAD project"),
            booksVaults: [BooksVaultEntry(slug: "pump-shop")],
            booksProbeSucceeded: true,
            booksError: nil
        )
        XCTAssertEqual(session.availableAreas, [.operations, .books])
        XCTAssertTrue(session.canSwitchArea)
        XCTAssertEqual(session.activeArea, .operations)
        XCTAssertTrue(session.canFilterOperationsCompanies)
        XCTAssertFalse(session.canSwitchBooksCompany)
        XCTAssertEqual(session.selectedBooksVaultSlug, "pump-shop")

        // 3. Multi-company Books enables company switcher chevron.
        session.applyCapabilitySnapshot(
            health: ServerHealth(status: "ok", companies: [CompanySummary(code: "US01")], webERPAvailable: true),
            engineeringManifest: manifest,
            engineeringError: nil,
            booksVaults: [BooksVaultEntry(slug: "pump-shop"), BooksVaultEntry(slug: "second-co")],
            booksProbeSucceeded: true,
            booksError: nil
        )
        XCTAssertEqual(session.availableAreas, [.engineering, .operations, .books])
        XCTAssertFalse(session.canFilterOperationsCompanies)
        XCTAssertTrue(session.canSwitchBooksCompany)

        // 4. Operator role is never forged silently, updates only when confirmed, and wipes on disconnect.
        session.confirmRevisionOperatorRole(.engineer)
        XCTAssertEqual(session.confirmedRevisionOperatorRole, .engineer)
        session.disconnect()
        XCTAssertNil(session.confirmedRevisionOperatorRole)
    }
}
