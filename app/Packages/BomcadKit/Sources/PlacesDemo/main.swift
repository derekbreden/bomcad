// PlacesDemo: one window on a page of a project: checks, changes, guides, the catalog, or
// Materials with its inspector beside it.
//
//   swift run PlacesDemo --project <folder> --link "<view>[/<name>]" [--appearance light|dark] [--snapshot out.png]
//
// `--stock` opens Materials on its Stock tab.
// `--erp-proof --project <workspace> --out-dir <dir> [--appearance light|dark] [--density comfortable|dense] [--size WxH]`
// captures native macOS screenshots of ErpWorkbenchView backed 100% by the live Rust engine.

import AppKit
import CoreGraphics
import Design
import Engine
import Places
import SwiftUI

if CommandLine.arguments.contains("--erp-proof") {
    ErpProofRunner.run(arguments: CommandLine.arguments)
}

let materials = MaterialsWorkspace(stock: CommandLine.arguments.contains("--stock"))

DemoHost.run(title: "Places", size: CGSize(width: 1100, height: 760)) { tab in
    if ["build", "cost"].contains(tab.current.view) {
        HStack(spacing: 0) {
            PlaceView(tab: tab)
            Divider()
            MaterialsInspector(tab: tab, workspace: materials).frame(width: 300)
        }
        .environment(materials)
    } else {
        PlaceView(tab: tab)
    }
}

@MainActor
private enum ErpProofRunner {
    private static var delegate: Delegate?

    private final class Delegate: NSObject, NSApplicationDelegate {
        func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { true }
    }

    struct Args {
        var project: String?
        var outDir: String = "."
        var appearance: String = "light"
        var density: String = "comfortable"
        var size = CGSize(width: 1380, height: 920)
        var prefix: String = "mac-erp"
        var cpqPreset: String? = nil

        init(_ arguments: [String]) {
            var rest = arguments.dropFirst()
            while let key = rest.popFirst() {
                switch key {
                case "--erp-proof":
                    continue
                case "--project":
                    project = rest.popFirst().map(Self.absolute)
                case "--out-dir":
                    if let v = rest.popFirst() { outDir = Self.absolute(v) }
                case "--appearance":
                    if let v = rest.popFirst() { appearance = v.lowercased() }
                case "--density":
                    if let v = rest.popFirst() { density = v.lowercased() }
                case "--prefix":
                    if let v = rest.popFirst() { prefix = v }
                case "--cpq-preset":
                    cpqPreset = rest.popFirst()
                case "--size":
                    let sides = rest.popFirst()?.split(separator: "x").compactMap { Double($0) } ?? []
                    if sides.count == 2 { size = CGSize(width: sides[0], height: sides[1]) }
                default:
                    continue
                }
            }
        }

        static func absolute(_ path: String) -> String {
            URL(fileURLWithPath: (path as NSString).expandingTildeInPath).standardizedFileURL.path
        }
    }

    static func run(arguments: [String]) -> Never {
        let args = Args(arguments)
        guard let workspace = args.project else {
            fputs("ErpProofRunner: missing --project <workspace>\n", stderr)
            exit(64)
        }

        let app = NSApplication.shared
        app.setActivationPolicy(.regular)
        switch args.appearance {
        case "dark": app.appearance = NSAppearance(named: .darkAqua)
        default: app.appearance = NSAppearance(named: .aqua)
        }
        delegate = Delegate()
        app.delegate = delegate

        let window = NSWindow(
            contentRect: NSRect(origin: .zero, size: args.size),
            styleMask: [.titled, .closable, .miniaturizable, .resizable],
            backing: .buffered,
            defer: false
        )
        window.title = "Bomcad — Operations"
        window.appearance = app.appearance
        window.isReleasedWhenClosed = false
        window.backgroundColor = .windowBackgroundColor
        window.center()
        window.level = .floating
        window.makeKeyAndOrderFront(nil)
        NSRunningApplication.current.activate(options: [.activateAllWindows])

        Task { @MainActor in
            do {
                let cacheDir = URL.cachesDirectory.appending(path: "bomcad-erp-proof")
                try FileManager.default.createDirectory(at: cacheDir, withIntermediateDirectories: true)
                let engine = try Engine(cacheDirectory: cacheDir)
                let project: ProjectInfo = try await engine.call("project.open", ["root": workspace], as: ProjectInfo.self)
                let tab = TabModel(engine: engine, project: project, view: ViewSpec(view: "erp"))
                let proofDefaultsSuite = "bomcad.erp.proof.\(ProcessInfo.processInfo.processIdentifier)"
                let proofDefaults = UserDefaults(suiteName: proofDefaultsSuite) ?? .standard
                let requestedDensity: ErpDensity = args.density == "dense" ? .dense : .comfortable
                let requestedAppearance: ErpAppearance = args.appearance == "dark" ? .dark : .light
                let model = ErpWorkbenchModel(
                    workspacePath: workspace,
                    requests: .engine(engine),
                    userDefaults: proofDefaults
                )
                model.density = requestedDensity
                model.appearance = requestedAppearance
                print("[PROOF] config: density=\(model.density.rawValue) appearance=\(model.appearance.rawValue) size=\(Int(args.size.width))x\(Int(args.size.height))")
                window.title = "Bomcad — Operations (\(project.name))"
                window.contentView = NSHostingView(
                    rootView: ErpWorkbenchView(tab: tab, model: model)
                        .frame(width: args.size.width, height: args.size.height)
                )
                try FileManager.default.createDirectory(atPath: args.outDir, withIntermediateDirectories: true)

                // 1. Overview & Entities
                model.section = .overview
                await waitUntil(timeout: 30) {
                    if case .loading = model.overview { return false }
                    return true
                }
                guard let ov = model.overview.value else {
                    throw ProofError("erp.overview failed: \(String(describing: model.overview.error))")
                }
                print("[PROOF] erp.overview OK: workspace=\(ov.workspaceName) mode=\(ov.mode) companies=\(ov.companies.map(\.code).joined(separator: ",")) events=\(ov.eventCount) reconciled=\(ov.allLedgersReconciled) consBalanced=\(ov.consolidation?.isBalanced ?? false) hsm=\(ov.homesodamachine.map { "clean=\($0.isClean) parts=\($0.partsTotal) spend=\($0.purchaseSpendComputed) delta=\($0.purchaseSpendDelta) events=\($0.eventsIngested)" } ?? "nil") ecm=\(ov.ecm.totalEcos)/\(ov.ecm.blastReports) impact=\(ov.ecm.totalFinancialImpact)")
                try await settleUI(window)
                let overviewPath = "\(args.outDir)/\(args.prefix)-overview.png"
                try capture(window, to: overviewPath)
                print("[PROOF] captured \(overviewPath)")

                // 2. Ledger & MRP (MD04)
                model.section = .inventory
                await model.loadMrp()
                await waitUntil(timeout: 30) {
                    if case .loading = model.ledger { return false }
                    if case .loading = model.mrp { return false }
                    return true
                }
                guard let led = model.ledger.value else {
                    throw ProofError("erp.ledger failed: \(String(describing: model.ledger.error))")
                }
                guard let mrp = model.mrp.value else {
                    throw ProofError("erp.mrp failed: \(String(describing: model.mrp.error))")
                }
                print("[PROOF] erp.ledger OK: companies=\(led.companies.count) allReconciled=\(led.allReconciled) events=\(led.eventCount)")
                print("[PROOF] erp.mrp OK: hasData=\(mrp.hasMrpData) plannedOrders=\(mrp.plannedOrders.count) exceptions=\(mrp.exceptions.count) md04Lists=\(mrp.md04Lists.count) workCenters=\(mrp.workCenterLoads.count)")
                try await settleUI(window)
                let ledgerMrpPath = "\(args.outDir)/\(args.prefix)-ledger-mrp.png"
                try capture(window, to: ledgerMrpPath)
                print("[PROOF] captured \(ledgerMrpPath)")

                model.section = .planning
                try await settleUI(window)
                let planningPath = "\(args.outDir)/\(args.prefix)-planning.png"
                try capture(window, to: planningPath)

                // 3. 3D Variant CPQ
                model.section = .configurator
                await waitUntil(timeout: 30) {
                    if case .loading = model.families { return false }
                    if model.isConfiguring { return false }
                    if model.configuration == nil { return false }
                    if case .loading = model.configuration { return false }
                    return true
                }
                if let presetId = args.cpqPreset,
                   let preset = model.selectedFamily?.presets.first(where: { $0.id == presetId }) {
                    await model.applyPreset(preset)
                }
                guard let cfg = model.configuration?.value else {
                    throw ProofError("erp.configure failed: \(String(describing: model.configuration?.error))")
                }
                print("[PROOF] erp.configure OK: family=\(cfg.familyId) status=\(cfg.status.rawValue) minClearance=\(cfg.minClearanceMm.map { String(format: "%.2f", $0) } ?? "nil")mm bomLines=\(cfg.bom.count) price=\(cfg.sellingPrice) \(cfg.currency) fitChecks=\(cfg.fitResults.count)")
                try await settleUI(window)
                let cpqPath = "\(args.outDir)/\(args.prefix)-cpq.png"
                try capture(window, to: cpqPath)
                print("[PROOF] captured \(cpqPath)")

                // 4. SAP Shadow Audit & Statutory Compliance
                model.section = .auditCompliance
                await waitUntil(timeout: 30) {
                    if case .loading = model.audit { return false }
                    return true
                }
                guard let aud = model.audit.value else {
                    throw ProofError("erp.audit failed: \(String(describing: model.audit.error))")
                }
                print("[PROOF] erp.audit OK: sapSource=\(aud.sap.source) anomalies=\(aud.sap.summary.totalAnomalies) critical=\(aud.sap.summary.criticalCount) rescuePlans=\(aud.sap.summary.rescuePlanCount) compliance=\(aud.compliance.passedCount)/\(aud.compliance.totalCount)")
                try await settleUI(window)
                let auditPath = "\(args.outDir)/\(args.prefix)-audit.png"
                try capture(window, to: auditPath)
                print("[PROOF] captured \(auditPath)")

                // 5. Agentic Copilots & Printable Docs
                model.section = .copilotsDocs
                await waitUntil(timeout: 30) {
                    if case .loading = model.copilots { return false }
                    return true
                }
                guard let cop = model.copilots.value else {
                    throw ProofError("erp.copilots failed: \(String(describing: model.copilots.error))")
                }
                print("[PROOF] erp.copilots OK: proposals=\(cop.proposals.count) pending=\(cop.summary.pendingApproval) pdfDocs=\(cop.documents.count)")
                try await settleUI(window)
                let copilotsPath = "\(args.outDir)/\(args.prefix)-copilots.png"
                try capture(window, to: copilotsPath)
                print("[PROOF] captured \(copilotsPath)")

                exit(0)
            } catch {
                fputs("ErpProofRunner error: \(error)\n", stderr)
                exit(1)
            }
        }

        app.run()
        exit(0)
    }

    private struct ProofError: Error, CustomStringConvertible {
        let description: String
        init(_ description: String) { self.description = description }
    }

    private static func waitUntil(timeout: TimeInterval, condition: @MainActor () -> Bool) async {
        let deadline = Date().addingTimeInterval(timeout)
        while Date() < deadline {
            if condition() { return }
            try? await Task.sleep(for: .milliseconds(50))
        }
    }

    private static func settleUI(_ window: NSWindow) async throws {
        NSRunningApplication.current.activate(options: [.activateAllWindows])
        NSApp.activate()
        window.makeKeyAndOrderFront(nil)
        window.orderFrontRegardless()
        window.contentView?.needsLayout = true
        window.contentView?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
        try await Task.sleep(for: .milliseconds(550))
        NSRunningApplication.current.activate(options: [.activateAllWindows])
        window.makeKeyAndOrderFront(nil)
        window.contentView?.layoutSubtreeIfNeeded()
        window.displayIfNeeded()
    }

    private static func capture(_ window: NSWindow, to output: String) throws {
        try? FileManager.default.removeItem(atPath: output)
        if CGPreflightScreenCaptureAccess() {
            let proc = Process()
            proc.executableURL = URL(fileURLWithPath: "/usr/sbin/screencapture")
            proc.arguments = ["-x", "-o", "-l\(window.windowNumber)", output]
            if (try? proc.run()) != nil {
                proc.waitUntilExit()
                if proc.terminationStatus == 0 && FileManager.default.fileExists(atPath: output) {
                    return
                }
            }
        }
        guard let view = window.contentView else {
            throw ProofError("Window has no contentView")
        }
        let bounds = view.bounds
        let scale = max(window.backingScaleFactor, 2.0)
        let pixelW = Int(bounds.width * scale)
        let pixelH = Int(bounds.height * scale)
        guard let rep = NSBitmapImageRep(
            bitmapDataPlanes: nil,
            pixelsWide: pixelW,
            pixelsHigh: pixelH,
            bitsPerSample: 8,
            samplesPerPixel: 4,
            hasAlpha: true,
            isPlanar: false,
            colorSpaceName: .deviceRGB,
            bytesPerRow: 0,
            bitsPerPixel: 0
        ) else {
            throw ProofError("Could not allocate bitmap rep")
        }
        rep.size = bounds.size
        view.cacheDisplay(in: bounds, to: rep)
        guard let png = rep.representation(using: .png, properties: [:]) else {
            throw ProofError("Could not encode PNG")
        }
        try png.write(to: URL(fileURLWithPath: output))
    }
}
