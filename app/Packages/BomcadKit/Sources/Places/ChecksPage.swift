import AppKit
import Design
import Engine
import SwiftUI

/// Every check: one line that says whether everything still holds, then the checks by state,
/// failing first.
struct ChecksPage: View {
    let tab: TabModel
    @Environment(\.requests) private var injected
    @State private var checks: Loadable<[ChecksList.Check]> = .loading
    @State private var query = ""
    @State private var running = false
    @State private var runFailure: EngineError?
    @State private var selected: String?

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch checks {
            case .loading:
                Waiting("Reading the checks")
            case .failed(let error):
                FailureState("Couldn't read the checks", error: error) { Task { await reload(clearing: true) } }
            case .loaded(let list) where list.isEmpty:
                EmptyState(
                    "No checks", systemImage: "checkmark.circle",
                    message: "Add a bomcad.rules.toml or a [[fit]] to bomcad.toml and checks appear here.")
            case .loaded(let list):
                content(list)
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
        .onChecksChanged(tab) { await reload(clearing: false) }
    }

    private func content(_ list: [ChecksList.Check]) -> some View {
        let views = Dictionary(list.map { ($0.id, $0.shownView) }, uniquingKeysWith: { first, _ in first })
        let shown = list.filter { matches(query, [$0.id, $0.title, $0.kind, $0.measured?.lineText]) }
        return List(selection: clickToOpen(views)) {
            Section {
                ChecksSummary(checks: list, running: running, failure: runFailure, run: run)
                    .selectionDisabled()
                    .listRowSeparator(.hidden)
            }
            if shown.isEmpty {
                ContentUnavailableView.search(text: query)
                    .selectionDisabled()
            }
            ForEach(grouped(shown)) { group in
                Section(group.title) {
                    ForEach(group.checks) { check in
                        CheckRow(check: check)
                            .tag(check.id)
                            .onMiddleClick { tab.openTab(check.shownView) }
                    }
                }
            }
        }
        .listStyle(.inset)
        .indexSearch($query, prompt: "Search checks")
        .contextMenu(forSelectionType: String.self) { ids in
            if let view = ids.first.flatMap({ views[$0] }) { LinkMenu(tab: tab, view: view) }
        } primaryAction: { ids in
            for view in ids.compactMap({ views[$0] }) { open(view, in: tab, ClickIntent.current) }
        }
    }

    /// A selection that a mouse click follows at once; the arrow keys only move it, and Return
    /// opens it.
    private func clickToOpen(_ views: [String: ViewSpec]) -> Binding<String?> {
        Binding(
            get: { selected },
            set: { id in
                selected = id
                guard let id, let view = views[id], let event = NSApp.currentEvent,
                    event.type == .leftMouseDown || event.type == .leftMouseUp, event.clickCount == 1
                else { return }
                open(view, in: tab, ClickIntent.current)
            })
    }

    private func reload(clearing: Bool) async {
        if clearing { checks = .loading }
        do {
            let reply: ChecksList = try await requests.current.call("checks.list", ["project": requests.project])
            checks = .loaded(reply.checks)
        } catch is CancellationError {
        } catch {
            if checks.value == nil { checks = .failed(EngineError(error)) }
        }
    }

    private func run() {
        guard !running else { return }
        running = true
        runFailure = nil
        Task {
            defer { running = false }
            do {
                let reply: ChecksList = try await requests.current.call("check.run", ["project": requests.project])
                checks = .loaded(reply.checks)
                AccessibilityNotification.Announcement(summary(of: reply.checks)).post()
            } catch {
                runFailure = EngineError(error)
            }
        }
    }
}

/// "All 8 checks pass", with Run Again.
private struct ChecksSummary: View {
    let checks: [ChecksList.Check]
    let running: Bool
    let failure: EngineError?
    let run: () -> Void

    private var state: CheckState {
        if checks.contains(where: { $0.state == .fail }) { return .fail }
        if checks.contains(where: { $0.state == .unmeasured }) { return .unmeasured }
        if checks.contains(where: { $0.state == .measuring }) { return .measuring }
        return .pass
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(alignment: .center, spacing: Spacing.m) {
                StateMark(state)
                    .font(.title2)
                Text(summary(of: checks))
                    .font(.title2.weight(.semibold))
                    .numberRole()
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: Spacing.l)
                if running {
                    ProgressView()
                        .controlSize(.small)
                    Text("Measuring \(checks.count == 1 ? "the check" : "\(checks.count) checks")…")
                        .foregroundStyle(.secondary)
                        .numberRole()
                }
                Button("Run Again", action: run)
                    .disabled(running)
                    .keyboardShortcut("r", modifiers: .command)
                    .help("Measure every check now")
            }
            if let failure {
                Label {
                    Text(failure.description)
                } icon: {
                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Palette.warning)
                }
                .font(.callout)
                .textSelection(.enabled)
            }
        }
        .padding(.vertical, Spacing.s)
    }
}

/// A check: its mark, what it says, and what was measured against what was meant.
private struct CheckRow: View {
    let check: ChecksList.Check

    var body: some View {
        HStack(alignment: .firstTextBaseline, spacing: Spacing.s) {
            StateMark(check.state)
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text(check.title)
                    .font(.body.weight(.medium))
                    .lineLimit(2)
                Text(detail)
                    .font(.callout)
                    .numberRole()
                    .foregroundStyle(.secondary)
                    .lineLimit(2)
            }
            Spacer(minLength: Spacing.s)
            Image(systemName: "chevron.forward")
                .foregroundStyle(.tertiary)
                .accessibilityHidden(true)
        }
        .padding(.vertical, Spacing.s)
        .openingRow(check.title, value: [check.state.title, detail].filter { !$0.isEmpty }.joined(separator: ", "), hint: "Shows this check")
    }

    private var detail: String {
        let meant = check.meant?.lineText.map { "Target \($0)" }
        let found: String? =
            switch check.state {
            case .unmeasured: check.reason
            case .measuring: "Measuring…"
            case .pass, .fail: check.measurementSummary
            }
        if let found, found.count > 68 || check.kind == "print" { return found }
        return [found, meant].compactMap { $0 }.joined(separator: "  ·  ")
    }
}
