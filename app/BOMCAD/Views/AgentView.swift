import SwiftUI

// MARK: - Agent Place View ("Your agent — Connects to the app itself")

public struct AgentView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?

    @State private var configuredPort: Int = 48271
    @State private var portInputText: String = "48271"
    @State private var selectedClient: AgentClient = .claudeCode
    @State private var checksFilter: ChecksFilter = .all
    @State private var pulseActive: Bool = false

    public enum AgentClient: String, CaseIterable, Identifiable {
        case claudeCode = "Claude Code"
        case antigravity = "Antigravity"
        case codex = "Codex"
        case openCode = "OpenCode"
        case vsCode = "VS Code"
        case cursor = "Cursor"

        public var id: String { rawValue }

        func snippet(port: Int) -> String {
            let url = "http://127.0.0.1:\(port)/mcp"
            switch self {
            case .claudeCode:
                return "claude mcp add --transport http --scope user bomcad \(url)"
            case .antigravity:
                return "agy mcp add --type http bomcad \(url)"
            case .codex:
                return "codex mcp add bomcad --url \(url)"
            case .openCode:
                return "opencode mcp add bomcad --url \(url)"
            case .vsCode:
                return "code --add-mcp '{\"name\":\"bomcad\",\"type\":\"http\",\"url\":\"\(url)\"}'"
            case .cursor:
                return """
                // ~/.cursor/mcp.json
                {
                  "mcpServers": {
                    "bomcad": {
                      "url": "\(url)"
                    }
                  }
                }
                """
            }
        }

        var note: String {
            switch self {
            case .claudeCode: return "Adds BOMCAD to your user-level Claude Code MCP servers."
            case .antigravity: return "Registers the local HTTP MCP server with Antigravity."
            case .codex: return "Connects OpenAI Codex CLI to this running BOMCAD window."
            case .openCode: return "Connects OpenCode CLI and Desktop to this BOMCAD project."
            case .vsCode: return "Installs the HTTP MCP configuration into VS Code."
            case .cursor: return "Paste into ~/.cursor/mcp.json and reload Cursor."
            }
        }
    }

    public enum ChecksFilter: String, CaseIterable, Identifiable {
        case all = "All"
        case issues = "Issues"
        case passed = "Passed"

        public var id: String { rawValue }
    }

    private struct ToolSpec: Identifiable {
        let name: String
        let group: String
        let summary: String
        var id: String { name }
    }

    private static let canonicalTools: [ToolSpec] = [
        ToolSpec(name: "where", group: "3D Geometry", summary: "Locate any body or part and return world bounds."),
        ToolSpec(name: "gap", group: "3D Geometry", summary: "Measure exact minimum clearance between two solids."),
        ToolSpec(name: "overlap", group: "3D Geometry", summary: "Detect interference volume and contact points."),
        ToolSpec(name: "ray", group: "3D Geometry", summary: "Cast a pick ray to inspect face normals and depth."),
        ToolSpec(name: "section", group: "3D Geometry", summary: "Slice assembly cross-section along any plane."),
        ToolSpec(name: "render_view", group: "3D Visual", summary: "Render crisp offscreen PNG snapshots from any angle."),
        ToolSpec(name: "fit_check", group: "Fits", summary: "Evaluate slip/press/clearance fits against targets."),
        ToolSpec(name: "cost_plan", group: "Cost", summary: "Query unit cost, labor, and Unit 1→10 shortages."),
        ToolSpec(name: "build_plan", group: "Build", summary: "Compute shelf coverage and sub-assemblies to make."),
        ToolSpec(name: "record_stock", group: "Build", summary: "Record receipts, counts, and shop completions."),
        ToolSpec(name: "run_checks", group: "Quality", summary: "Audit BOM, 3D bindings, fits, plates, and guides."),
        ToolSpec(name: "open_tab", group: "UI Control", summary: "Open any part, plate, fit, or guide in the app."),
        ToolSpec(name: "search", group: "Navigation", summary: "Fuzzy-search parts, placements, plates, and docs."),
        ToolSpec(name: "get_parts", group: "Catalog", summary: "Inspect materials, BOM tree, and where-used links."),
        ToolSpec(name: "get_plates", group: "Print", summary: "Read sliced plates, layer counts, and filament specs.")
    ]

    public init(store: AppStore? = nil) {
        self.injectedStore = store
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("AgentView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var effectivePort: Int {
        if store.mcpStatus.running && store.mcpStatus.port > 0 {
            return Int(store.mcpStatus.port)
        }
        return configuredPort
    }

    private var endpointURLString: String {
        if store.mcpStatus.running && !store.mcpStatus.endpointUrl.isEmpty {
            return store.mcpStatus.endpointUrl
        }
        return "http://127.0.0.1:\(effectivePort)/mcp"
    }

    public var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: 22) {
                headerTitle
                heroConnectionCard
                connectOneLineCard
                projectChecksPanel

                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .top, spacing: 18) {
                        deepLinksPanel
                            .frame(minWidth: 440, maxWidth: .infinity)
                        liveActivityPanel
                            .frame(minWidth: 440, maxWidth: .infinity)
                    }

                    VStack(alignment: .leading, spacing: 18) {
                        deepLinksPanel
                        liveActivityPanel
                    }
                }

                toolCapabilitiesGrid
            }
            .padding(24)
            .frame(maxWidth: 1280, alignment: .leading)
            .frame(maxWidth: .infinity, alignment: .center)
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            if store.mcpStatus.port > 0 {
                configuredPort = Int(store.mcpStatus.port)
                portInputText = "\(configuredPort)"
            }
            withAnimation(.easeInOut(duration: 1.4).repeatForever(autoreverses: true)) {
                pulseActive = true
            }
        }
        .onChange(of: store.mcpStatus.port) { _, newPort in
            if newPort > 0 {
                configuredPort = Int(newPort)
                portInputText = "\(newPort)"
            }
        }
    }

    // MARK: - Title

    private var headerTitle: some View {
        VStack(alignment: .leading, spacing: 4) {
            Text("Your agent — Connects to the app itself")
                .font(BomcadTheme.display(22, weight: .bold))
                .foregroundStyle(BomcadTheme.textPrimary)
            Text("Let local coding and CAD agents measure clearances, verify BOM stock, and open live tabs directly in BOMCAD.")
                .font(BomcadTheme.body(13))
                .foregroundStyle(BomcadTheme.textSecondary)
        }
    }

    // MARK: - 1. Hero Connection Card

    private var heroConnectionCard: some View {
        let isRunning = store.mcpStatus.running
        let toggleBinding = Binding<Bool>(
            get: { store.mcpStatus.running },
            set: { shouldRun in
                if shouldRun {
                    let clamped = UInt16(clamping: min(max(1024, configuredPort), 65535))
                    store.startMcpServer(port: clamped)
                } else {
                    store.stopMcpServer()
                }
            }
        )

        return VStack(alignment: .leading, spacing: 16) {
            HStack(alignment: .center, spacing: 14) {
                // Live pulsing green/gray indicator
                ZStack {
                    if isRunning {
                        Circle()
                            .fill(BomcadTheme.okGreen.opacity(pulseActive ? 0.14 : 0.34))
                            .frame(width: 28, height: 28)
                            .scaleEffect(pulseActive ? 1.25 : 0.92)
                    }
                    Circle()
                        .fill(isRunning ? BomcadTheme.okGreen : BomcadTheme.textTertiary)
                        .frame(width: 11, height: 11)
                        .shadow(color: isRunning ? BomcadTheme.okGreen.opacity(0.65) : .clear, radius: 6)
                }
                .frame(width: 28, height: 28)

                VStack(alignment: .leading, spacing: 3) {
                    HStack(spacing: 9) {
                        Text("Local Agent Server (MCP)")
                            .font(BomcadTheme.display(17, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textPrimary)

                        MonospaceBadge(
                            isRunning ? "LISTENING" : "OFF",
                            tint: isRunning ? BomcadTheme.okGreen : BomcadTheme.textTertiary,
                            filled: isRunning,
                            fontSize: 10
                        )
                    }

                    Text(
                        isRunning
                            ? "Accepting local JSON-RPC 2.0 / Streamable HTTP MCP connections for \(store.overview.name)"
                            : "Turn on to expose this open project over loopback HTTP MCP."
                    )
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textSecondary)
                }

                Spacer()

                // Prominent native ON/OFF switch
                HStack(spacing: 10) {
                    Text(isRunning ? "On" : "Off")
                        .font(BomcadTheme.mono(12, weight: .semibold))
                        .foregroundStyle(isRunning ? BomcadTheme.okGreen : BomcadTheme.textTertiary)

                    Toggle("Local Agent Server (MCP)", isOn: toggleBinding)
                        .toggleStyle(.switch)
                        .labelsHidden()
                        .tint(BomcadTheme.accent)
                        .controlSize(.large)
                }
            }

            // Endpoint + Port + Metrics Row
            HStack(spacing: 14) {
                // Endpoint box
                HStack(spacing: 10) {
                    Text("ENDPOINT")
                        .font(BomcadTheme.mono(9.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    Text(endpointURLString)
                        .font(BomcadTheme.mono(13, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(isRunning ? BomcadTheme.okGreen : BomcadTheme.textPrimary)
                        .textSelection(.enabled)

                    Spacer()

                    Button {
                        ExternalAppLauncher.copyToPasteboard(endpointURLString)
                        store.showToast("Copied MCP endpoint URL")
                    } label: {
                        Label("Copy URL", systemImage: "doc.on.doc")
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 8)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.tabBarWell)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(isRunning ? BomcadTheme.okGreen.opacity(0.35) : BomcadTheme.hairline, lineWidth: 1)
                )

                // Port field + stepper
                HStack(spacing: 8) {
                    Text("PORT")
                        .font(BomcadTheme.mono(9.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    TextField("48271", text: $portInputText)
                        .textFieldStyle(.plain)
                        .font(BomcadTheme.mono(12.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .frame(width: 58)
                        .onChange(of: portInputText) { _, newValue in
                            if let parsed = Int(newValue.filter(\.isNumber)), parsed >= 1024, parsed <= 65535 {
                                configuredPort = parsed
                            }
                        }

                    Stepper("", value: $configuredPort, in: 1024...65535)
                        .labelsHidden()
                        .onChange(of: configuredPort) { _, newVal in
                            portInputText = "\(newVal)"
                        }

                    if isRunning && configuredPort != Int(store.mcpStatus.port) {
                        Button("Restart") {
                            store.stopMcpServer()
                            store.startMcpServer(port: UInt16(clamping: configuredPort))
                        }
                        .buttonStyle(GlassChipButtonStyle(accentTint: BomcadTheme.accent, compact: true))
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.tabBarWell)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )

                // Live request counters
                HStack(spacing: 10) {
                    VStack(alignment: .trailing, spacing: 1) {
                        Text("\(store.mcpStatus.connectedClients)")
                            .font(BomcadTheme.mono(14, weight: .bold))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textPrimary)
                        Text("CLIENTS")
                            .font(BomcadTheme.mono(9, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    Rectangle().fill(BomcadTheme.hairline).frame(width: 1, height: 26)
                    VStack(alignment: .trailing, spacing: 1) {
                        Text("\(store.mcpStatus.requestCount)")
                            .font(BomcadTheme.mono(14, weight: .bold))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textPrimary)
                        Text("CALLS")
                            .font(BomcadTheme.mono(9, weight: .semibold))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 6)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.tabBarWell)
                )
            }

            // Security transparency explanation
            HStack(spacing: 10) {
                Image(systemName: "lock.shield.fill")
                    .font(.system(size: 13))
                    .foregroundStyle(BomcadTheme.okGreen)
                Text("Loopback 127.0.0.1 only · Origin-checked · No cloud relay · Only accepts connections from tools running on this Mac while enabled.")
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.textSecondary)
                Spacer()
            }
            .padding(.horizontal, 12)
            .padding(.vertical, 9)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(BomcadTheme.windowBg)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )

            if let err = store.mcpStatus.lastError, !err.isEmpty {
                HStack(spacing: 8) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(BomcadTheme.errorRed)
                    Text(err)
                        .font(BomcadTheme.body(12))
                        .foregroundStyle(BomcadTheme.errorRed)
                }
            }
        }
        .padding(20)
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(BomcadTheme.cardBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(
                    isRunning ? BomcadTheme.okGreen.opacity(0.42) : BomcadTheme.hairlineStrong,
                    lineWidth: 1
                )
        )
    }

    // MARK: - 2. Connect Your Agent in One Line

    private var connectOneLineCard: some View {
        let snippet = selectedClient.snippet(port: effectivePort)

        return VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Connect Your Agent in One Line")
                        .font(BomcadTheme.display(16, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text(selectedClient.note)
                        .font(BomcadTheme.body(12))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
                Spacer()
            }

            // Segmented client tabs
            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 5) {
                    ForEach(AgentClient.allCases) { client in
                        Button(client.rawValue) {
                            withAnimation(.easeOut(duration: 0.12)) {
                                selectedClient = client
                            }
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: selectedClient == client, compact: true))
                    }
                }
                .padding(3)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(BomcadTheme.tabBarWell)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }

            // Command / JSON well + 1-click Copy button
            HStack(alignment: .top, spacing: 12) {
                ScrollView(.horizontal, showsIndicators: false) {
                    Text(snippet)
                        .font(BomcadTheme.mono(12.5, weight: .medium))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .textSelection(.enabled)
                        .padding(.vertical, 2)
                }
                .frame(maxWidth: .infinity, alignment: .leading)

                Button {
                    ExternalAppLauncher.copyToPasteboard(snippet)
                    store.showToast("Copied connect command")
                } label: {
                    Label("Copy", systemImage: "doc.on.doc.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle(compact: true))
            }
            .padding(14)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(BomcadTheme.tabBarWell)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
            )
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    // MARK: - 3. Project Checks Panel

    private var projectChecksPanel: some View {
        let report = store.checksReport
        let allFindings = report?.checks ?? []
        let filtered = allFindings.filter { f in
            let sev = f.severity.lowercased()
            switch checksFilter {
            case .all: return true
            case .issues: return sev != "pass"
            case .passed: return sev == "pass"
            }
        }

        return VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 12) {
                Text("Project Checks")
                    .font(BomcadTheme.display(16, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)

                if let report {
                    MonospaceBadge("\(report.passed) Pass", tint: BomcadTheme.okGreen)
                    MonospaceBadge("\(report.warnings) Warn", tint: report.warnings > 0 ? BomcadTheme.warnAmber : BomcadTheme.textTertiary)
                    MonospaceBadge("\(report.failures) Fail", tint: report.failures > 0 ? BomcadTheme.errorRed : BomcadTheme.textTertiary)
                }

                Spacer()

                HStack(spacing: 4) {
                    ForEach(ChecksFilter.allCases) { f in
                        Button(f.rawValue) {
                            checksFilter = f
                        }
                        .buttonStyle(GlassChipButtonStyle(isSelected: checksFilter == f, compact: true))
                    }
                }

                Button {
                    store.runChecks()
                    store.showToast("Project checks complete")
                } label: {
                    Label("Run Project Checks", systemImage: "checkmark.shield.fill")
                }
                .buttonStyle(OrangePrimaryButtonStyle(compact: true))
            }

            if filtered.isEmpty {
                Text(allFindings.isEmpty ? "Click Run Project Checks to verify BOM, 3D bindings, clearances, and stock." : "No findings in this filter.")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(14)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(RoundedRectangle(cornerRadius: 8).fill(BomcadTheme.windowBg.opacity(0.6)))
            } else {
                VStack(spacing: 0) {
                    ForEach(Array(filtered.enumerated()), id: \.element.id) { idx, finding in
                        let isClickable = (finding.materialId?.isEmpty == false) || (finding.targetId?.isEmpty == false)
                        Button {
                            openFinding(finding)
                        } label: {
                            HStack(alignment: .top, spacing: 10) {
                                Image(systemName: checkSeverityIcon(finding.severity))
                                    .font(.system(size: 13))
                                    .foregroundStyle(BomcadTheme.statusColor(for: finding.severity))
                                    .padding(.top, 2)

                                VStack(alignment: .leading, spacing: 2) {
                                    HStack(spacing: 7) {
                                        Text(finding.title)
                                            .font(BomcadTheme.body(13, weight: .semibold))
                                            .foregroundStyle(BomcadTheme.textPrimary)
                                        if !finding.category.isEmpty {
                                            MonospaceBadge(finding.category, tint: BomcadTheme.textSecondary, fontSize: 9.5)
                                        }
                                    }
                                    if !finding.detail.isEmpty {
                                        Text(finding.detail)
                                            .font(BomcadTheme.body(12))
                                            .foregroundStyle(BomcadTheme.textSecondary)
                                            .multilineTextAlignment(.leading)
                                    }
                                }

                                Spacer()

                                if isClickable {
                                    HStack(spacing: 4) {
                                        Text(finding.materialId ?? finding.targetId ?? "Open")
                                            .font(BomcadTheme.mono(10.5))
                                        Image(systemName: "arrow.right")
                                            .font(.system(size: 10, weight: .semibold))
                                    }
                                    .foregroundStyle(BomcadTheme.linkBlue)
                                }
                            }
                            .padding(.horizontal, 12)
                            .padding(.vertical, 10)
                            .contentShape(Rectangle())
                        }
                        .buttonStyle(.plain)
                        .disabled(!isClickable)

                        if idx + 1 < filtered.count {
                            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
                        }
                    }
                }
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg.opacity(0.75))
                )
                .clipShape(RoundedRectangle(cornerRadius: 8, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func checkSeverityIcon(_ severity: String) -> String {
        switch severity.lowercased() {
        case "pass", "ok": return "checkmark.circle.fill"
        case "warn", "warning": return "exclamationmark.triangle.fill"
        default: return "xmark.octagon.fill"
        }
    }

    private func openFinding(_ finding: CheckFinding) {
        let cat = finding.category.lowercased()
        if cat.contains("fit"), let target = finding.targetId {
            store.openFitTab(fitId: target)
            return
        }
        if cat.contains("print") || cat.contains("plate"), let target = finding.targetId {
            store.openPrintTab(plateId: target, materialId: finding.materialId)
            return
        }
        if cat.contains("guide") || cat.contains("doc"), let target = finding.targetId {
            store.openGuideTab(guidePath: target)
            return
        }
        if let matId = finding.materialId, !matId.isEmpty {
            store.openPartTab(materialId: matId)
        } else if cat.contains("cost") {
            store.selectPlace(.cost)
        } else if cat.contains("stock") || cat.contains("build") {
            store.selectPlace(.build)
        }
    }

    // MARK: - 4. Deep Links & Live Activity Split

    private struct SampleDeepLink: Identifiable {
        let id = UUID()
        let label: String
        let urlString: String
        let badge: String
    }

    private var sampleDeepLinks: [SampleDeepLink] {
        var links: [SampleDeepLink] = []
        if let firstPart = store.parts.first(where: { $0.primaryModelKey != nil }) ?? store.parts.first {
            links.append(
                SampleDeepLink(
                    label: "Open \(firstPart.displayName) in 3D",
                    urlString: "bomcad://open?part=\(firstPart.id)&view=3d",
                    badge: "3D"
                )
            )
            links.append(
                SampleDeepLink(
                    label: "Universal Link — \(firstPart.displayName)",
                    urlString: "https://bomcad.com/open?part=\(firstPart.id)&view=3d",
                    badge: "HTTPS"
                )
            )
        }
        if let plate = store.plates.first {
            links.append(
                SampleDeepLink(
                    label: "Open Print Plate — \(plate.label)",
                    urlString: "bomcad://open?plate=\(plate.id)",
                    badge: "PRINT"
                )
            )
        }
        if let fit = store.fits.first {
            links.append(
                SampleDeepLink(
                    label: "Inspect Fit — \(fit.title)",
                    urlString: "bomcad://open?fit=\(fit.id)",
                    badge: "FIT"
                )
            )
        }
        if let guide = store.guides.first {
            links.append(
                SampleDeepLink(
                    label: "Read Guide — \(guide.title)",
                    urlString: "https://bomcad.com/open?guide=\(guide.id)",
                    badge: "PDF"
                )
            )
        }
        links.append(
            SampleDeepLink(
                label: "Jump to Cost Forecast",
                urlString: "bomcad://open?place=cost",
                badge: "PLACE"
            )
        )
        return links
    }

    private var deepLinksPanel: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Deep Links & Universal Links")
                    .font(BomcadTheme.display(15, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Spacer()
                MonospaceBadge("bomcad://", tint: BomcadTheme.accent, fontSize: 10)
            }

            Text("Agents and docs can link straight to any part, print layer, clearance fit, or PDF sheet.")
                .font(BomcadTheme.body(12))
                .foregroundStyle(BomcadTheme.textSecondary)

            VStack(spacing: 8) {
                ForEach(sampleDeepLinks) { item in
                    HStack(spacing: 10) {
                        MonospaceBadge(item.badge, tint: BomcadTheme.linkBlue, fontSize: 9.5)
                            .frame(width: 52, alignment: .leading)

                        VStack(alignment: .leading, spacing: 2) {
                            Text(item.label)
                                .font(BomcadTheme.body(12.5, weight: .medium))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .lineLimit(1)
                            Text(item.urlString)
                                .font(BomcadTheme.mono(10.5))
                                .foregroundStyle(BomcadTheme.textTertiary)
                                .lineLimit(1)
                                .textSelection(.enabled)
                        }
                        .frame(maxWidth: .infinity, alignment: .leading)

                        Button {
                            ExternalAppLauncher.copyToPasteboard(item.urlString)
                            store.showToast("Copied link")
                        } label: {
                            Image(systemName: "doc.on.doc")
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                        .help("Copy link")

                        Button("Test Link") {
                            triggerDeepLinkWithArrivalSweep(urlString: item.urlString, label: item.label)
                        }
                        .buttonStyle(GlassChipButtonStyle(accentTint: BomcadTheme.accent, compact: true))
                    }
                    .padding(10)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.windowBg.opacity(0.75))
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                    )
                }
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func triggerDeepLinkWithArrivalSweep(urlString: String, label: String) {
        // Route through handleAgentEvent so newly opened tabs receive the orange arrival sweep!
        let event = AgentUiEvent(
            kind: "open_tab",
            deepLink: urlString,
            message: label,
            tool: "open_tab"
        )
        store.handleAgentEvent(event)
    }

    private var liveActivityPanel: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Text("Live Agent Activity Feed")
                    .font(BomcadTheme.display(15, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                MonospaceBadge("\(store.mcpActivity.count)", tint: BomcadTheme.textSecondary)
                Spacer()
                if !store.mcpActivity.isEmpty {
                    Button("Clear") {
                        store.mcpActivity.removeAll()
                    }
                    .buttonStyle(GlassChipButtonStyle(compact: true))
                }
            }

            if store.mcpActivity.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "waveform.path.ecg")
                        .font(.system(size: 26, weight: .light))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text("Waiting for agent tool calls")
                        .font(BomcadTheme.body(13, weight: .medium))
                        .foregroundStyle(BomcadTheme.textSecondary)
                    Text("Incoming MCP calls and tab navigations appear here in real time.")
                        .font(BomcadTheme.body(11.5))
                        .foregroundStyle(BomcadTheme.textTertiary)
                        .multilineTextAlignment(.center)
                }
                .frame(maxWidth: .infinity, minHeight: 220)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg.opacity(0.6))
                )
            } else {
                ScrollView {
                    LazyVStack(spacing: 7) {
                        ForEach(store.mcpActivity) { item in
                            let jumpTarget = resolveJumpTarget(for: item)
                            HStack(spacing: 10) {
                                Text(shortTimestamp(item.timestamp))
                                    .font(BomcadTheme.mono(10.5))
                                    .monospacedDigit()
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                    .frame(width: 60, alignment: .leading)

                                MonospaceBadge(item.tool.isEmpty ? "mcp" : item.tool, tint: BomcadTheme.accent, fontSize: 10)

                                Text(item.summary)
                                    .font(BomcadTheme.body(12))
                                    .foregroundStyle(BomcadTheme.textPrimary)
                                    .lineLimit(1)
                                    .frame(maxWidth: .infinity, alignment: .leading)

                                if let ms = item.durationMs {
                                    Text("\(ms) ms")
                                        .font(BomcadTheme.mono(10.5))
                                        .monospacedDigit()
                                        .foregroundStyle(BomcadTheme.textTertiary)
                                }

                                if let jumpTarget {
                                    Button("Jump") {
                                        jumpTarget()
                                    }
                                    .buttonStyle(GlassChipButtonStyle(accentTint: BomcadTheme.linkBlue, compact: true))
                                }
                            }
                            .padding(.horizontal, 10)
                            .padding(.vertical, 8)
                            .background(
                                RoundedRectangle(cornerRadius: 7, style: .continuous)
                                    .fill(BomcadTheme.windowBg.opacity(0.75))
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 7, style: .continuous)
                                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                            )
                        }
                    }
                }
                .frame(minHeight: 220, maxHeight: 320)
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func shortTimestamp(_ raw: String) -> String {
        if let tIdx = raw.firstIndex(of: "T") {
            let afterT = raw[raw.index(after: tIdx)...]
            return String(afterT.prefix(8))
        }
        return String(raw.prefix(8))
    }

    private func resolveJumpTarget(for item: McpActivityItem) -> (() -> Void)? {
        let haystack = "\(item.summary) \(item.tool)".lowercased()
        if let mat = store.parts.first(where: { !($0.id.isEmpty) && haystack.contains($0.id.lowercased()) }) {
            return { store.openPartTab(materialId: mat.id) }
        }
        if let plate = store.plates.first(where: { !($0.id.isEmpty) && haystack.contains($0.id.lowercased()) }) {
            return { store.openPrintTab(plateId: plate.id) }
        }
        if let fit = store.fits.first(where: { !($0.id.isEmpty) && haystack.contains($0.id.lowercased()) }) {
            return { store.openFitTab(fitId: fit.id) }
        }
        if let guide = store.guides.first(where: { !($0.id.isEmpty) && haystack.contains($0.id.lowercased()) }) {
            return { store.openGuideTab(guidePath: guide.path) }
        }
        if haystack.contains("cost") {
            return { store.selectPlace(.cost) }
        }
        if haystack.contains("build") || haystack.contains("stock") {
            return { store.selectPlace(.build) }
        }
        if haystack.contains("change") {
            return { store.selectPlace(.changes) }
        }
        return nil
    }

    // MARK: - 5. Compact 15-Tool Capability Grid

    private var toolCapabilitiesGrid: some View {
        let reportedNames = Set(store.mcpStatus.tools.map { $0.lowercased() })
        let displayedTools: [ToolSpec] = {
            var base = Self.canonicalTools
            for extra in store.mcpStatus.tools where !base.contains(where: { $0.name.lowercased() == extra.lowercased() }) {
                base.append(ToolSpec(name: extra, group: "MCP Tool", summary: "Exposed by the active BOMCAD engine."))
            }
            return base
        }()

        return VStack(alignment: .leading, spacing: 14) {
            HStack {
                Text("Available MCP Tools")
                    .font(BomcadTheme.display(16, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                MonospaceBadge("\(displayedTools.count) tools", tint: BomcadTheme.accent)
                Spacer()
                Text("Exposed automatically over Streamable HTTP MCP")
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }

            LazyVGrid(
                columns: [GridItem(.adaptive(minimum: 220, maximum: 300), spacing: 10)],
                spacing: 10
            ) {
                ForEach(displayedTools) { spec in
                    let isLive = store.mcpStatus.running && (reportedNames.isEmpty || reportedNames.contains(spec.name.lowercased()))
                    VStack(alignment: .leading, spacing: 6) {
                        HStack(spacing: 6) {
                            Circle()
                                .fill(isLive ? BomcadTheme.okGreen : BomcadTheme.textTertiary.opacity(0.6))
                                .frame(width: 6, height: 6)
                            Text(spec.name)
                                .font(BomcadTheme.mono(12, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                            Spacer()
                            Text(spec.group)
                                .font(BomcadTheme.mono(9.5, weight: .medium))
                                .foregroundStyle(BomcadTheme.textTertiary)
                        }

                        Text(spec.summary)
                            .font(BomcadTheme.body(11.5))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(2)
                    }
                    .padding(12)
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.cardBg)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                    )
                }
            }
        }
        .padding(18)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }
}
