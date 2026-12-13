import Foundation
import WebKit
import XCTest
@testable import BomcadMobile
import BomcadMobileCore

@MainActor
final class BomcadMobileiOSTests: XCTestCase {
    func testInjectedChromeScriptLocksOriginInstallsBomcadNativeAndSyncs2x2Display() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")
        let script = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: .dark,
            density: .dense,
            focused3DViewport: false
        )

        XCTAssertTrue(script.contains(#"const EXPECTED_ORIGIN = "https://bomcad.example.com";"#))
        XCTAssertTrue(script.contains("if (window.location.origin !== EXPECTED_ORIGIN)"))
        XCTAssertTrue(script.contains(#"data-native-shell", "ios""#))
        XCTAssertTrue(script.contains(#"const NATIVE_HANDLER = "bomcadNative";"#))
        XCTAssertTrue(script.contains("getPlatformInfo"))
        XCTAssertTrue(script.contains("scanBarcode"))
        XCTAssertTrue(script.contains("captureReceiptPhoto"))
        XCTAssertTrue(script.contains("bomcad:display-change"))
        XCTAssertTrue(script.contains("bomcad.density"))
        XCTAssertTrue(script.contains("bomcad.theme"))
        XCTAssertTrue(script.contains(".erp-shell > header.topbar { display: none !important; }"))
        XCTAssertTrue(script.contains("#sidebar, #nav-scrim { display: none !important; }"))
        XCTAssertTrue(script.contains("URL.createObjectURL"))
        XCTAssertTrue(script.contains("blobDownload"))
    }

    func testFocused3DViewportScriptHidesNonViewerEngineeringPanels() throws {
        let server = try ServerURLPolicy.validate("http://192.168.1.42:3480")
        let script = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: .system,
            density: .comfortable,
            focused3DViewport: true
        )

        XCTAssertTrue(script.contains(#"const EXPECTED_ORIGIN = "http://192.168.1.42:3480";"#))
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

    func testAppSessionStartsDisconnectedWithOperationsDefaultAndNoHardcodedState() {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)
        XCTAssertFalse(session.isConnected)
        XCTAssertNil(session.activeServer)
        XCTAssertTrue(session.savedProfiles.isEmpty)
        XCTAssertNil(session.engineeringManifest)
        XCTAssertTrue(session.booksVaults.isEmpty)
        XCTAssertEqual(session.activeArea, .operations)
    }

    func testAppSessionRejectsUntrustedLANConnectionWithoutTrustAndToken() async {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)
        await session.connect(
            rawURL: "http://192.168.1.42:3480",
            label: "Workshop",
            lanTrustConfirmed: false,
            authToken: "bct_token"
        )
        XCTAssertFalse(session.isConnected)
        XCTAssertNotNil(session.connectionError)

        await session.connect(
            rawURL: "http://192.168.1.42:3480",
            label: "Workshop",
            lanTrustConfirmed: true,
            authToken: nil
        )
        XCTAssertFalse(session.isConnected)
        XCTAssertNotNil(session.connectionError)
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

    func testWebControllerUsesPersistentTenantScopedDataStore() throws {
        let server = try ServerURLPolicy.validate("http://192.168.1.42:3480")
        let persistentStore = BomcadWebViewController.makePersistentDataStore(
            for: server,
            tenantSlug: "green-lawn"
        )
        let vault = SessionExportVault()
        defer { vault.clearAll() }

        let controller = BomcadWebViewController(
            server: server,
            dataStore: persistentStore,
            exportVault: vault,
            appearance: .system,
            density: .comfortable
        )
        defer { controller.tearDown() }

        XCTAssertTrue(
            controller.webView.configuration.websiteDataStore.isPersistent,
            "WKWebsiteDataStore must be persistent so IndexedDB offline queue and Service Worker caches survive restarts and airplane mode."
        )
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
        let vault = SessionExportVault()
        defer { vault.clearAll() }

        let controller = BomcadWebViewController(
            server: server,
            tenantSlug: "pump-shop",
            exportVault: vault,
            appearance: .system,
            density: .comfortable
        )
        defer { controller.tearDown() }

        XCTAssertTrue(controller.webView.configuration.websiteDataStore.isPersistent)
        controller.selectBooksVault("pump-shop")
        controller.selectEntityFilter("US01")
        XCTAssertEqual(controller.desiredBooksVaultSlug, "pump-shop")
        XCTAssertEqual(controller.desiredEntityFilter, "US01")
    }

    func testAppSessionSupportsStandaloneBooksAndOperationsWithoutCADProject() {
        let suite = "com.bomcad.ios.tests.\(UUID().uuidString)"
        let store = ServerProfileStore(suiteName: suite)
        defer { store.clearAll() }

        let session = AppSession(profileStore: store)

        // 1. Pure v2 Books + Operations server with NO open CAD project (`/api/engineering` 404).
        session.applyCapabilitySnapshot(
            health: ServerHealth(status: "ok", apiVersion: "v2", version: "2.0.0", storageBackend: "sqlite_wal"),
            engineeringManifest: nil,
            engineeringError: .notFound("No CAD project"),
            booksVaults: [],
            booksProbeSucceeded: false,
            booksError: .notFound("v1 vaults not mounted"),
            v2Tenants: [
                V2TenantSummary(slug: "green-lawn", companies: [CompanySummary(code: "US01"), CompanySummary(code: "CA01")]),
            ]
        )
        XCTAssertEqual(session.availableAreas, [.operations, .books])
        XCTAssertTrue(session.canSwitchArea)
        XCTAssertEqual(session.activeArea, .operations)
        XCTAssertFalse(session.canSwitchBooksCompany)
        XCTAssertEqual(session.selectedBooksVaultSlug, "green-lawn")

        // 2. Multi-tenant Books enables company switcher chevron.
        let manifest = EngineeringManifest(project: "Pump Mount", roots: ["PM-0001"], parts: [])
        session.applyCapabilitySnapshot(
            health: ServerHealth(status: "ok", apiVersion: "v2", version: "2.0.0"),
            engineeringManifest: manifest,
            engineeringError: nil,
            v2Tenants: [
                V2TenantSummary(slug: "pump-shop", companies: [CompanySummary(code: "US01")]),
                V2TenantSummary(slug: "second-co", companies: [CompanySummary(code: "DE01")]),
            ]
        )
        XCTAssertEqual(session.availableAreas, [.engineering, .operations, .books])
        XCTAssertTrue(session.canSwitchBooksCompany)
    }

    func testNativePhotoEncodingProducesValidJPEGWithoutCorruption() throws {
        let renderer = UIGraphicsImageRenderer(size: CGSize(width: 64, height: 48))
        let image = renderer.image { ctx in
            UIColor.systemTeal.setFill()
            ctx.fill(CGRect(x: 0, y: 0, width: 64, height: 48))
        }

        let (jpegData, width, height) = try NativePhotoCaptureCoordinator.encodeNormalizedJPEG(
            image: image,
            quality: 0.8,
            maxDimension: 1024
        )
        XCTAssertEqual(width, 64)
        XCTAssertEqual(height, 48)
        XCTAssertGreaterThan(jpegData.count, 100)
        let base64 = try NativeBridgeProtocol.encodeCleanBase64JPEG(jpegData)
        XCTAssertEqual(Data(base64Encoded: base64), jpegData)
    }
}
