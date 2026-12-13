import AppKit
import Design
import Engine
import Foundation
import Testing
import WebKit

@testable import Places

private actor RecordedWorkbenchCalls {
    struct Call: Sendable {
        let op: String
        let workspace: String?
        let method: String?
        let path: String?
        let role: String?
        let revisionPart: String?
        let confirm: String?
    }

    private(set) var calls: [Call] = []

    func append(_ call: Call) {
        calls.append(call)
    }
}

@MainActor
struct OperationsPageTests {
    private func stageOperations() throws -> URL {
        var app = URL(filePath: #filePath)
        for _ in 0..<5 { app.deleteLastPathComponent() }
        let output = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        let package = Process()
        package.executableURL = URL(filePath: "/bin/sh")
        package.arguments = [app.appending(path: "Operations/stage.sh").path, app.path, output.path]
        try package.run()
        package.waitUntilExit()
        try #require(package.terminationStatus == 0)
        return output
    }

    @Test func eachSectionKeepsItsOwnModeAndRole() {
        let model = ErpWorkbenchModel(workspacePath: "/Workspace", requests: Requests { _, _ in Data() })
        model.section = .inventory
        model.showsSharedPage = true
        model.pageRole = .warehouse
        model.section = .planning
        #expect(!model.showsSharedPage)
        model.section = .shopFloor
        #expect(model.showsSharedPage)
        model.section = .inventory
        #expect(model.showsSharedPage)
        #expect(model.pageRole == .warehouse)
        model.selectedRbacRole = .admin
        #expect(model.pageRole == .auditor)
    }

    @Test func packagedViewsUseOnlyTheSelectedWorkspace() async throws {
        _ = NSApplication.shared
        let output = try stageOperations()
        defer { try? FileManager.default.removeItem(at: output) }
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "views/revisions.js").path))
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "revisions.css").path))

        let requests = Requests { op, body in
            let fields = (try? JSONSerialization.jsonObject(with: Data(body.utf8))) as? [String: Any]
            #expect(op == "erp.workbench")
            #expect(fields?["workspace"] as? String == "/Selected/Shop")
            #expect(fields?["role"] as? String == "planner")
            #expect(fields?["confirm"] == nil)
            let encoded = Data(#"{"ok":true,"data":{}}"#.utf8).base64EncodedString()
            return Data(#"{"ok":true,"result":{"status":200,"contentType":"application/json","body":"\#(encoded)"}}"#.utf8)
        }
        let model = ErpWorkbenchModel(workspacePath: "/Selected/Shop", requests: requests)
        model.pageRole = .planner
        for section in ErpSection.allCases where section.isSharedPage || section.modes != nil {
            model.section = section
            model.showsSharedPage = true
            let bridge = OperationsBridge(model: model, assets: output, onPreview: { _ in
                Issue.record("Unexpected PDF")
            }, onFailure: { Issue.record("Failed to load \(section.route) — \($0)") })
            let page = bridge.makeWebView(dark: true, density: .dense)
            page.frame = NSRect(x: 0, y: 0, width: 1040, height: 680)
            var ready: String?
            for _ in 0..<120 {
                try await Task.sleep(for: .milliseconds(100))
                ready = try? await page.evaluateJavaScript("document.querySelector('main')?.dataset.ready || ''") as? String
                if ready == section.route { break }
                if (try? await page.evaluateJavaScript("document.querySelector('main')?.getAttribute('role') || ''") as? String) == "alert" { break }
            }
            let message = try? await page.evaluateJavaScript("document.body.innerText.slice(0, 240)") as? String
            try #require(ready == section.route, "Failed to load \(section.route) — \(message ?? "no content")")
            let theme = try await page.evaluateJavaScript("document.documentElement.dataset.theme") as? String
            #expect(theme == "dark")
            page.stopLoading()
            page.configuration.userContentController.removeScriptMessageHandler(forName: "operations", contentWorld: .page)
        }
    }

    @Test func packagedRevisionsRouteLoadsScopedToPartAsEngineer() async throws {
        _ = NSApplication.shared
        let output = try stageOperations()
        defer { try? FileManager.default.removeItem(at: output) }
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "views/revisions.js").path))
        #expect(FileManager.default.fileExists(atPath: output.appending(path: "revisions.css").path))

        let digest = "a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2c3d4e5f6a1b2"
        let revisionsJSON = #"""
        {
          "ok": true,
          "data": {
            "project": "Pump mount",
            "part": {"id": "PM-0003", "name": "Bracket", "kind": "made"},
            "applies_changes": false,
            "disclaimer": "Decisions are recorded in .bomcad/ only. Approving a proposal does not modify project source files or execute local commands.",
            "counts": {"total": 1, "pending": 0, "proposed": 1, "approved": 0, "rejected": 0, "withdrawn": 0},
            "requests": [
              {
                "id": "REV-1",
                "part_id": "PM-0003",
                "part_name": "Bracket",
                "status": "proposed",
                "version": 2,
                "prompt": "Thicken bracket foot from 4 mm to 6 mm",
                "constraints": "Keep 0.20 mm pump clearance",
                "requested_by": "bomcad-native-engineer",
                "requested_role": "engineer",
                "proposal_id": "PROP-1",
                "proposal_digest": "\#(digest)",
                "created_at": "2026-12-12T22:00:00Z",
                "updated_at": "2026-12-12T22:05:00Z",
                "latest_proposal": {
                  "id": "PROP-1",
                  "request_id": "REV-1",
                  "part_id": "PM-0003",
                  "proposal_number": 1,
                  "agent_name": "pump-bracket-worker",
                  "summary": "Thickened bracket foot to 6 mm",
                  "rationale": "Updated FOOT_T from 4.0 mm to 6.0 mm and verified clearance and PETG slice.",
                  "affected_files": ["pump_mount.py", "cad/pump-mount.mesh", "print/bracket.gcode.3mf"],
                  "fit": {
                    "status": "pass",
                    "summary": "Clearance maintained",
                    "min_clearance_mm": 0.2,
                    "interference_mm3": 0.0,
                    "pairs": [{"a": "pump", "b": "bracket", "gap_mm": 0.2, "state": "fits"}]
                  },
                  "slice": {
                    "status": "current",
                    "summary": "PETG slice fresh",
                    "printer": "Bambu Lab A1 mini 0.4 nozzle",
                    "material": "PETG",
                    "layers": 164,
                    "print_time_minutes": 40.5,
                    "filament_grams": 10.2,
                    "slice_fresh": true
                  },
                  "cost": {
                    "status": "within_budget",
                    "summary": "Small filament delta",
                    "currency": "USD",
                    "current_unit_cost": 52.62,
                    "proposed_unit_cost": 52.66,
                    "delta_unit_cost": 0.04
                  },
                  "content_digest": "\#(digest)",
                  "created_at": "2026-12-12T22:05:00Z"
                },
                "proposals": [],
                "history": []
              }
            ]
          }
        }
        """#
        let encoded = Data(revisionsJSON.utf8).base64EncodedString()
        let recorded = RecordedWorkbenchCalls()
        let requests = Requests { op, body in
            if op == "erp.workbench.close" {
                return Data(#"{"ok":true,"result":true}"#.utf8)
            }
            let fields = (try? JSONSerialization.jsonObject(with: Data(body.utf8))) as? [String: Any]
            await recorded.append(RecordedWorkbenchCalls.Call(
                op: op,
                workspace: fields?["workspace"] as? String,
                method: fields?["method"] as? String,
                path: fields?["path"] as? String,
                role: fields?["role"] as? String,
                revisionPart: fields?["revision_part"] as? String,
                confirm: fields?["confirm"] as? String
            ))
            return Data(#"{"ok":true,"result":{"status":200,"contentType":"application/json","body":"\#(encoded)"}}"#.utf8)
        }

        let model = ErpWorkbenchModel(workspacePath: "/Selected/PumpMount", requests: requests)
        model.selectedRbacRole = .engineer
        let bridge = OperationsBridge(model: model, revisionPart: "PM-0003", assets: output, onPreview: { _ in
            Issue.record("Unexpected PDF")
        }, onFailure: { Issue.record("Failed to load revisions — \($0)") })
        let page = bridge.makeWebView(dark: true, density: .dense)
        page.frame = NSRect(x: 0, y: 0, width: 720, height: 580)
        var ready: String?
        for _ in 0..<120 {
            try await Task.sleep(for: .milliseconds(100))
            ready = try? await page.evaluateJavaScript("document.querySelector('main')?.dataset.ready || ''") as? String
            if ready == "revisions" { break }
            if (try? await page.evaluateJavaScript("document.querySelector('main')?.getAttribute('role') || ''") as? String) == "alert" { break }
        }
        let message = try? await page.evaluateJavaScript("document.body.innerText.slice(0, 240)") as? String
        try #require(ready == "revisions", "Failed to load revisions — \(message ?? "no content")")

        let route = try await page.evaluateJavaScript("document.body.dataset.route || ''") as? String
        let theme = try await page.evaluateJavaScript("document.documentElement.dataset.theme || ''") as? String
        let stylesheet = try await page.evaluateJavaScript("document.querySelector('link[href=\"./revisions.css\"]') ? 'linked' : ''") as? String
        let appliesChanges = try await page.evaluateJavaScript("document.querySelector('[data-revisions-root=\"true\"]')?.dataset.appliesChanges || ''") as? String
        let partFieldState = try await page.evaluateJavaScript("document.querySelector('[data-draft-field=\"part\"]') ? 'free' : 'scoped'") as? String
        let disclaimer = try await page.evaluateJavaScript("document.querySelector('[data-local-only-disclaimer=\"true\"]')?.textContent || ''") as? String
        let cardText = try await page.evaluateJavaScript("document.querySelector('[data-request-card=\"REV-1\"]')?.textContent || ''") as? String
        let approveButton = try await page.evaluateJavaScript("document.querySelector('[data-rev-action=\"approve\"]') ? 'present' : ''") as? String

        #expect(route == "revisions")
        #expect(theme == "dark")
        #expect(stylesheet == "linked")
        #expect(appliesChanges == "false")
        #expect(partFieldState == "scoped")
        #expect(disclaimer?.contains(".bomcad/") == true)
        #expect(cardText?.contains("PM-0003") == true)
        #expect(cardText?.contains("0.20 mm") == true)
        #expect(cardText?.contains(digest) == true)
        #expect(approveButton == "present")

        page.stopLoading()
        page.configuration.userContentController.removeScriptMessageHandler(forName: "operations", contentWorld: .page)

        let calls = await recorded.calls
        try #require(calls.count == 1)
        #expect(calls[0].op == "erp.workbench")
        #expect(calls[0].workspace == "/Selected/PumpMount")
        #expect(calls[0].method == "GET")
        #expect(calls[0].path == "/api/engineering/revisions?part=PM-0003")
        #expect(calls[0].role == "engineer")
        #expect(calls[0].revisionPart == "PM-0003")
        #expect(calls[0].confirm == nil)
    }

    @Test func packagedRevisionsRouteRejectsNonEngineerRole() async throws {
        _ = NSApplication.shared
        let output = try stageOperations()
        defer { try? FileManager.default.removeItem(at: output) }

        let recorded = RecordedWorkbenchCalls()
        let requests = Requests { op, body in
            if op == "erp.workbench.close" {
                return Data(#"{"ok":true,"result":true}"#.utf8)
            }
            let fields = (try? JSONSerialization.jsonObject(with: Data(body.utf8))) as? [String: Any]
            await recorded.append(RecordedWorkbenchCalls.Call(
                op: op,
                workspace: fields?["workspace"] as? String,
                method: fields?["method"] as? String,
                path: fields?["path"] as? String,
                role: fields?["role"] as? String,
                revisionPart: fields?["revision_part"] as? String,
                confirm: fields?["confirm"] as? String
            ))
            return Data(#"{"ok":false,"error":{"code":"forbidden","message":"unexpected call"}}"#.utf8)
        }

        let model = ErpWorkbenchModel(workspacePath: "/Selected/PumpMount", requests: requests)
        model.selectedRbacRole = .planner
        let bridge = OperationsBridge(model: model, revisionPart: "PM-0003", assets: output, onPreview: { _ in
            Issue.record("Unexpected PDF")
        }, onFailure: { Issue.record("Unexpected navigation failure — \($0)") })
        let page = bridge.makeWebView(dark: false, density: .comfortable)
        page.frame = NSRect(x: 0, y: 0, width: 720, height: 580)
        var roleAttr: String?
        var ready: String?
        for _ in 0..<120 {
            try await Task.sleep(for: .milliseconds(100))
            roleAttr = try? await page.evaluateJavaScript("document.querySelector('main')?.getAttribute('role') || ''") as? String
            ready = try? await page.evaluateJavaScript("document.querySelector('main')?.dataset.ready || ''") as? String
            if roleAttr == "alert" || ready == "revisions" { break }
        }
        let alertText = try await page.evaluateJavaScript("document.querySelector('main')?.textContent || ''") as? String
        #expect(roleAttr == "alert")
        #expect(ready == "")
        #expect(alertText?.contains("Engineer") == true)

        page.stopLoading()
        page.configuration.userContentController.removeScriptMessageHandler(forName: "operations", contentWorld: .page)

        let calls = await recorded.calls
        #expect(calls.isEmpty)
    }
}
