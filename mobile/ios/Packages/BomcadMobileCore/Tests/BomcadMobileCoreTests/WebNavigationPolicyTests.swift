import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("WebNavigationPolicy, WebBridgeProtocol & NativeBridgeProtocol")
struct WebNavigationPolicyTests {
    @Test("Allows configured server pages, turns tenant export endpoints into downloads, blocks external origins")
    func navigationConfinement() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")

        let home = URL(string: "https://bomcad.example.com/#overview")!
        #expect(WebNavigationPolicy.decideNavigation(url: home, isMainFrame: true, configuredServer: server) == .allow)

        let tenantBackup = URL(string: "https://bomcad.example.com/api/tenants/shop/backup")!
        #expect(
            WebNavigationPolicy.decideNavigation(url: tenantBackup, isMainFrame: true, configuredServer: server)
                == .download(tenantBackup)
        )

        let accountantZip = URL(string: "https://bomcad.example.com/api/tenants/shop/exports/accountant/download?from=2026-01-01")!
        #expect(
            WebNavigationPolicy.decideNavigation(url: accountantZip, isMainFrame: true, configuredServer: server)
                == .download(accountantZip)
        )

        let checkPdf = URL(string: "https://bomcad.example.com/api/tenants/shop/books/checks/CHK-1/pdf")!
        #expect(
            WebNavigationPolicy.decideNavigation(url: checkPdf, isMainFrame: true, configuredServer: server)
                == .download(checkPdf)
        )

        let external = URL(string: "https://attacker.example.net/phish")!
        if case .block = WebNavigationPolicy.decideNavigation(url: external, isMainFrame: true, configuredServer: server) {
            // Expected.
        } else {
            Issue.record("Expected cross-origin navigation to be blocked.")
        }

        let jsURL = URL(string: "javascript:alert(1)")!
        if case .block = WebNavigationPolicy.decideNavigation(url: jsURL, isMainFrame: true, configuredServer: server) {
            // Expected.
        } else {
            Issue.record("Expected javascript: navigation to be blocked.")
        }
    }

    @Test("Sanitizes download filenames against traversal, hidden dotfiles, and missing extensions")
    func filenameSanitization() {
        #expect(WebNavigationPolicy.sanitizeFilename("../../etc/passwd", mimeType: "text/plain") == "passwd.txt")
        #expect(WebNavigationPolicy.sanitizeFilename("..\\..\\secret.pdf", mimeType: "application/pdf") == "secret.pdf")
        #expect(WebNavigationPolicy.sanitizeFilename(".hidden-file", mimeType: "application/json") == "hidden-file.json")
        #expect(WebNavigationPolicy.sanitizeFilename("   ", mimeType: "application/pdf") == "bomcad-export.pdf")
        #expect(WebNavigationPolicy.sanitizeFilename("invoice-1001.pdf", mimeType: "application/pdf") == "invoice-1001.pdf")
    }

    @Test("Bridge rejects non-main-frame and cross-origin script messages")
    func bridgeOriginEnforcement() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")

        #expect(throws: WebBridgeError.untrustedFrameOrOrigin) {
            try WebBridgeProtocol.parse(
                body: ["type": "routeChanged", "hash": "#overview"],
                isMainFrame: false,
                senderScheme: "https",
                senderHost: "bomcad.example.com",
                senderPort: 0,
                configuredServer: server
            )
        }

        #expect(throws: WebBridgeError.untrustedFrameOrOrigin) {
            try WebBridgeProtocol.parse(
                body: ["type": "routeChanged", "hash": "#overview"],
                isMainFrame: true,
                senderScheme: "https",
                senderHost: "evil.example.com",
                senderPort: 0,
                configuredServer: server
            )
        }

        let msg = try WebBridgeProtocol.parse(
            body: [
                "type": "blobDownload",
                "filename": "../report.csv",
                "mimeType": "text/csv",
                "base64": Data("a,b\n1,2\n".utf8).base64EncodedString(),
            ],
            isMainFrame: true,
            senderScheme: "https",
            senderHost: "bomcad.example.com",
            senderPort: 443,
            configuredServer: server
        )

        #expect(
            msg == .blobDownload(
                BlobDownloadPayload(
                    filename: "report.csv",
                    mimeType: "text/csv",
                    data: Data("a,b\n1,2\n".utf8)
                )
            )
        )
    }

    @Test("NativeBridgeProtocol enforces origin, parses scanBarcode/captureReceiptPhoto, and validates clean JPEG base64")
    func nativeBridgeContractAndJPEGIntegrity() throws {
        let server = try ServerURLPolicy.validate("http://192.168.1.42:3480")

        // Rejects cross-origin or subframe native bridge calls.
        #expect(throws: NativeBridgeError.untrustedFrameOrOrigin) {
            try NativeBridgeProtocol.parse(
                body: ["id": "bn-1", "action": "scanBarcode"],
                isMainFrame: true,
                senderScheme: "http",
                senderHost: "192.168.1.99",
                senderPort: 3480,
                configuredServer: server
            )
        }

        // Parses scanBarcode with warehouse formats.
        let scanReq = try NativeBridgeProtocol.parse(
            body: [
                "id": "bn-2",
                "action": "scanBarcode",
                "options": [
                    "prompt": "Scan CNC traveler",
                    "formats": ["code128", "qr", "datamatrix"],
                ],
            ],
            isMainFrame: true,
            senderScheme: "http",
            senderHost: "192.168.1.42",
            senderPort: 3480,
            configuredServer: server
        )
        #expect(
            scanReq == .scanBarcode(
                requestID: "bn-2",
                prompt: "Scan CNC traveler",
                formats: [.code128, .qr, .datamatrix]
            )
        )

        // Parses captureReceiptPhoto and clamps quality / maxDimension safely.
        let photoReq = try NativeBridgeProtocol.parse(
            body: [
                "id": "bn-3",
                "action": "captureReceiptPhoto",
                "options": [
                    "source": "camera",
                    "quality": 2.5,
                    "maxDimension": 99999,
                ],
            ],
            isMainFrame: true,
            senderScheme: "http",
            senderHost: "192.168.1.42",
            senderPort: 3480,
            configuredServer: server
        )
        #expect(
            photoReq == .captureReceiptPhoto(
                requestID: "bn-3",
                source: .camera,
                quality: 1.0,
                maxDimension: 4096
            )
        )

        // Clean JPEG binary encoding preserves exact bytes with no newlines or data: prefix.
        let validJPEG = Data([0xFF, 0xD8, 0xFF, 0xE0, 0x00, 0x10, 0x4A, 0x46, 0x49, 0x46, 0xFF, 0xD9])
        let encoded = try NativeBridgeProtocol.encodeCleanBase64JPEG(validJPEG)
        #expect(!encoded.contains("\n"))
        #expect(!encoded.contains("\r"))
        #expect(!encoded.hasPrefix("data:"))
        #expect(Data(base64Encoded: encoded) == validJPEG)

        // Rejects corrupted/non-JPEG payloads.
        #expect(throws: NativeBridgeError.invalidJPEGData) {
            try NativeBridgeProtocol.encodeCleanBase64JPEG(Data("not a jpeg".utf8))
        }
    }
}
