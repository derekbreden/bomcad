import Foundation
import Testing
@testable import BomcadMobileCore

@Suite("WebNavigationPolicy & WebBridgeProtocol")
struct WebNavigationPolicyTests {
    @Test("Allows configured server pages, turns export endpoints into downloads, blocks external origins")
    func navigationConfinement() throws {
        let server = try ServerURLPolicy.validate("https://bomcad.example.com")

        let home = URL(string: "https://bomcad.example.com/#overview")!
        #expect(WebNavigationPolicy.decideNavigation(url: home, isMainFrame: true, configuredServer: server) == .allow)

        let backup = URL(string: "https://bomcad.example.com/api/books/vault/download?vault=shop")!
        #expect(
            WebNavigationPolicy.decideNavigation(url: backup, isMainFrame: true, configuredServer: server)
                == .download(backup)
        )

        let pdf = URL(string: "https://bomcad.example.com/api/docs/pdf/traveler")!
        #expect(
            WebNavigationPolicy.decideNavigation(url: pdf, isMainFrame: true, configuredServer: server)
                == .download(pdf)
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
}
