import AppKit
import Design
import Engine
import Foundation
import Testing
import WebKit

@testable import Places

private actor RecordedV2Calls {
    struct Call: Sendable {
        let op: String
        let workspace: String?
        let dataDir: String?
        let method: String?
        let path: String?
        let useLocalOwner: Bool?
    }

    private(set) var calls: [Call] = []

    func append(_ call: Call) {
        calls.append(call)
    }
}

@MainActor
struct OperationsPageTests {
    private func appDir() -> URL {
        var app = URL(filePath: #filePath)
        for _ in 0..<5 { app.deleteLastPathComponent() }
        return app
    }

    private func stageOperations() throws -> URL {
        let app = appDir()
        let output = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let package = Process()
        package.executableURL = URL(filePath: "/bin/sh")
        package.arguments = [app.appending(path: "Operations/stage.sh").path, app.path, output.path]
        try package.run()
        package.waitUntilExit()
        try #require(package.terminationStatus == 0)
        return output
    }

    @Test func stageScriptPackagesUnifiedWebAppHostWithoutRevisions() throws {
        let output = try stageOperations()
        defer { try? FileManager.default.removeItem(at: output) }
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "index.html").path))
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "mount.js").path))
        #expect(!FileManager.default.fileExists(atPath: output.appending(path: "views/revisions.js").path))
        #expect(!FileManager.default.fileExists(atPath: output.appending(path: "revisions.css").path))
    }

    @Test func webAppBridgeMountsStagedBundleForwardsV2RequestsAndDeepLinks() async throws {
        _ = NSApplication.shared
        let output = try stageOperations()
        defer { try? FileManager.default.removeItem(at: output) }

        let recorded = RecordedV2Calls()
        let requests = Requests { op, body in
            let fields = (try? JSONSerialization.jsonObject(with: Data(body.utf8))) as? [String: Any]
            let path = fields?["path"] as? String ?? ""
            await recorded.append(
                RecordedV2Calls.Call(
                    op: op,
                    workspace: fields?["workspace"] as? String,
                    dataDir: fields?["data_dir"] as? String,
                    method: fields?["method"] as? String,
                    path: path,
                    useLocalOwner: fields?["use_local_owner"] as? Bool
                )
            )
            let payloadJSON: String
            if path == "/api/v2/health" {
                payloadJSON = #"{"ok":true,"data":{"status":"ok"}}"#
            } else if path == "/api/v2/auth/me" {
                payloadJSON = #"{"ok":true,"data":{"user":{"user_id":"local-owner","email":"owner@localhost","display_name":"Local Owner"},"auth_mode":"local_single_owner","tenants":["acme-shop"]}}"#
            } else if path == "/api/v2/tenants" {
                payloadJSON = #"{"ok":true,"data":{"tenants":[{"slug":"acme-shop","companies":["US01"],"event_count":3,"schema_version":1,"last_seq":3,"wal_mode":true,"reader_pool_size":2}]}}"#
            } else {
                payloadJSON = #"{"ok":true,"data":{}}"#
            }
            let encoded = Data(payloadJSON.utf8).base64EncodedString()
            return Data(
                #"{"ok":true,"result":{"status":200,"contentType":"application/json","body":"\#(encoded)"}}"#.utf8
            )
        }

        var capturedDeepLink: String?
        let opsConfig = WebAppHostConfig(
            area: .operations,
            route: "mrp",
            workspacePath: "/Selected/Shop",
            dark: true,
            density: .dense
        )
        let opsBridge = WebAppBridge(
            config: opsConfig,
            requests: requests,
            assets: output,
            onOpenDeepLink: { capturedDeepLink = $0 },
            onPreviewPDF: { _ in Issue.record("Unexpected PDF") },
            onFailure: { Issue.record("Failed to load Operations — \($0)") }
        )
        let opsWebView = opsBridge.makeWebView()
        opsWebView.frame = NSRect(x: 0, y: 0, width: 1100, height: 720)

        var mounted = false
        for _ in 0..<120 {
            try await Task.sleep(for: .milliseconds(50))
            let hasNative = (try? await opsWebView.evaluateJavaScript("Boolean(window.__BOMCAD_NATIVE__)") as? Bool) ?? false
            let hasMain = (try? await opsWebView.evaluateJavaScript("Boolean(document.querySelector('main'))") as? Bool) ?? false
            let calls = await recorded.calls
            if hasNative && hasMain && !calls.isEmpty {
                mounted = true
                break
            }
        }
        #expect(mounted)

        let theme = try await opsWebView.evaluateJavaScript("document.documentElement.dataset.theme") as? String
        let density = try await opsWebView.evaluateJavaScript("document.documentElement.dataset.density") as? String
        #expect(theme == "dark")
        #expect(density == "dense")

        // Verify deep-link forwarding back to native Swift
        _ = try await opsWebView.evaluateJavaScript("void window.__BOMCAD_NATIVE__.openDeepLink('bomcad://3d/PM-0003'); true")
        for _ in 0..<40 where capturedDeepLink == nil {
            try await Task.sleep(for: .milliseconds(25))
        }
        #expect(capturedDeepLink == "bomcad://3d/PM-0003")

        opsWebView.stopLoading()
        opsWebView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.primaryHandler, contentWorld: .page)
        opsWebView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.legacyHandler, contentWorld: .page)

        let calls = await recorded.calls
        #expect(calls.allSatisfy { $0.op == "v2.request" && $0.workspace == "/Selected/Shop" && $0.useLocalOwner == true })
        #expect(calls.contains { $0.path?.hasPrefix("/api/v2/") == true })
    }

    @Test func fallbackPageLoadsCleanlyOverBomcadAppSchemeForBooks() async throws {
        _ = NSApplication.shared
        let app = appDir()
        let fallbackDir = FileManager.default.temporaryDirectory.appending(path: "fallback-\(UUID())")
        try FileManager.default.createDirectory(at: fallbackDir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: fallbackDir) }
        try FileManager.default.copyItem(at: app.appending(path: "Operations/index.html"), to: fallbackDir.appending(path: "index.html"))
        try FileManager.default.copyItem(at: app.appending(path: "Operations/mount.js"), to: fallbackDir.appending(path: "mount.js"))

        let recorded = RecordedV2Calls()
        let requests = Requests { op, body in
            let fields = (try? JSONSerialization.jsonObject(with: Data(body.utf8))) as? [String: Any]
            let path = fields?["path"] as? String ?? ""
            await recorded.append(
                RecordedV2Calls.Call(
                    op: op,
                    workspace: fields?["workspace"] as? String,
                    dataDir: fields?["data_dir"] as? String,
                    method: fields?["method"] as? String,
                    path: path,
                    useLocalOwner: fields?["use_local_owner"] as? Bool
                )
            )
            let payloadJSON = path == "/api/v2/health"
                ? #"{"ok":true,"data":{"status":"ok"}}"#
                : #"{"ok":true,"data":{"tenants":[{"slug":"acme-books","companies":["US01"],"event_count":5}]}}"#
            let encoded = Data(payloadJSON.utf8).base64EncodedString()
            return Data(
                #"{"ok":true,"result":{"status":200,"contentType":"application/json","body":"\#(encoded)"}}"#.utf8
            )
        }

        let booksConfig = WebAppHostConfig(
            area: .books,
            route: "books/review",
            dataDir: "/Private/AcmeBooks",
            tenantSlug: "acme-books",
            dark: false,
            density: .comfortable
        )
        let bridge = WebAppBridge(
            config: booksConfig,
            requests: requests,
            assets: fallbackDir,
            onPreviewPDF: { _ in Issue.record("Unexpected PDF") },
            onFailure: { Issue.record("Failed to load fallback — \($0)") }
        )
        let webView = bridge.makeWebView()
        webView.frame = NSRect(x: 0, y: 0, width: 960, height: 640)

        var ready = ""
        for _ in 0..<120 {
            try await Task.sleep(for: .milliseconds(50))
            ready = (try? await webView.evaluateJavaScript("document.querySelector('main')?.dataset.ready || ''") as? String) ?? ""
            let status = (try? await webView.evaluateJavaScript("document.querySelector('main')?.dataset.v2Status || ''") as? String) ?? ""
            if ready == "books/review" && status == "ok" { break }
        }
        #expect(ready == "books/review")
        let v2Status = try await webView.evaluateJavaScript("document.querySelector('main')?.dataset.v2Status || ''") as? String
        #expect(v2Status == "ok")

        webView.stopLoading()
        webView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.primaryHandler, contentWorld: .page)
        webView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.legacyHandler, contentWorld: .page)

        let calls = await recorded.calls
        #expect(calls.contains { $0.op == "v2.request" && $0.dataDir == "/Private/AcmeBooks" && $0.path == "/api/v2/health" })
        #expect(calls.contains { $0.op == "v2.request" && $0.dataDir == "/Private/AcmeBooks" && $0.path == "/api/v2/tenants" })
    }
}
