import AppKit
import Design
import Engine
import Stage
import SwiftUI

/// How the two versions of a model are shown.
enum CompareMode: String, CaseIterable, Hashable {
    case wipe, difference, flip

    var title: String {
        switch self {
        case .wipe: "Wipe"
        case .difference: "Difference"
        case .flip: "Flip"
        }
    }
}

/// `compare.report`: where a comparison on the stage stands.
struct CompareReport: Decodable, Equatable {
    /// `comparing`, `ready`, `missing` (no earlier version is kept) or `failed`.
    let status: String
    let reason: String?
    let mode: String
    let wipe: Double
    let flipped: Bool
    let summary: Summary?
    /// Solids compared so far, of how many.
    let done: Int?
    let total: Int?

    struct Summary: Decodable, Equatable {
        let words: String
    }
}

/// `versions.list`, as far as Compare reads it.
struct VersionsList: Decodable, Sendable {
    /// The digest of the version the file had before it last changed, when it is kept.
    let previous: String?
}

extension ViewOptions {
    /// How the view compares the model with an earlier version, when it does.
    var comparing: CompareMode? { tab.current.options["compare"]?.string.flatMap(CompareMode.init(rawValue:)) }

    /// Compares as `mode`, or stops comparing: the model as it is now.
    func compare(_ mode: CompareMode?) {
        if let mode {
            Task { _ = try? await model.command(["do": "compare.mode", "mode": mode.rawValue]) }
        }
        change { options in
            options["compare"] = mode.map { .string($0.rawValue) }
            if mode == nil { options["was"] = nil }
            if mode != .wipe { options["wipe"] = nil }
        }
    }

    /// Where the wipe's divider stands across the stage, from 0 (left) to 1.
    var wipe: Double { tab.current.options["wipe"]?.number ?? 0.5 }

    func setWipe(_ at: Double) {
        change { $0["wipe"] = abs(at - 0.5) < 0.0005 ? nil : .number((at * 1000).rounded() / 1000) }
    }
}

/// Whether the engine keeps an earlier version of the model `tab` shows.
@MainActor
func hasPreviousVersion(_ tab: TabModel) async -> Bool {
    guard let name = tab.current.name else { return false }
    let list = try? await tab.engine.call("versions.list", ["project": tab.project.project, "name": name], as: VersionsList.self)
    return list?.previous != nil
}

/// While comparing: the wipe's handle, what the comparison is waiting for or why it cannot be
/// shown, and what the tints mean.
struct CompareOverlay: View {
    let tab: TabModel
    let model: StageModel
    let options: ViewOptions
    @State private var report: CompareReport?

    var body: some View {
        ZStack {
            if options.comparing == .wipe, report?.status == "ready" {
                WipeHandle(model: model, options: options)
            }
            VStack(spacing: Spacing.s) {
                status
                Spacer(minLength: 0)
            }
            .padding(Spacing.l)
        }
        .task(id: model.viewID) { await follow() }
    }

    @ViewBuilder private var status: some View {
        switch report?.status {
        case "comparing", nil:
            GlassCapsule {
                HStack(spacing: Spacing.s) {
                    ProgressView().controlSize(.small).accessibilityHidden(true)
                    Text(progressText)
                }
            }
        case "missing", "failed":
            GlassCapsule {
                Label(report?.reason ?? "The versions could not be compared.", systemImage: "clock.badge.exclamationmark")
                    .font(.callout)
                    .lineLimit(2)
                    .frame(maxWidth: 420)
            }
        default:
            if options.comparing == .difference {
                GlassCapsule {
                    HStack(spacing: Spacing.m) {
                        Label { Text("Added") } icon: { Circle().fill(Palette.compareAdded).frame(width: 10, height: 10) }
                        Label { Text("Removed") } icon: { Circle().fill(Palette.compareRemoved.color.opacity(0.6)).frame(width: 10, height: 10) }
                    }
                    .font(.callout)
                }
                .accessibilityElement(children: .combine)
                .accessibilityLabel("Added in blue, removed in faint orange")
            }
        }
    }

    private var progressText: String {
        guard let done = report?.done, let total = report?.total, total > 1 else { return "Comparing with the version before…" }
        return "Comparing \(done) of \(total) solids…"
    }

    /// Asks while the comparison is made, then whenever the stage says it changed.
    private func follow() async {
        let events = tab.engine.events()
        await refresh()
        while !Task.isCancelled, report == nil || report?.status == "comparing" {
            try? await Task.sleep(for: .milliseconds(200))
            await refresh()
        }
        for await event in events where event.name == "compare.changed" && model.owns(event) {
            await refresh()
        }
    }

    private func refresh() async {
        guard let value = try? await model.command(["do": "compare.report"]),
            let data = try? JSONEncoder().encode(value),
            let next = try? JSONDecoder().decode(CompareReport.self, from: data)
        else { return }
        if next != report { report = next }
    }
}

/// The wipe's divider, as the person drags it: the stage draws the line; this is its knob, and a
/// strip down its length that takes the drag.
private struct WipeHandle: View {
    let model: StageModel
    let options: ViewOptions
    @State private var dragging: Double?

    var body: some View {
        GeometryReader { proxy in
            let width = max(proxy.size.width, 1)
            let at = dragging ?? options.wipe
            let _ = print("DEBUG handle", width, at)
            ZStack {
                Color.clear
                    .frame(width: 28)
                    .contentShape(.rect)
                Image(systemName: "arrow.left.and.right")
                    .font(.callout.weight(.semibold))
                    .frame(width: 34, height: 34)
                    .glassEffect(.regular, in: .circle)
            }
            .frame(height: proxy.size.height)
            .position(x: at * width, y: proxy.size.height / 2)
            .pointerStyle(.columnResize)
            .gesture(
                DragGesture(minimumDistance: 0, coordinateSpace: .named("wipe"))
                    .onChanged { drag in
                        print("DEBUG drag", drag.location)
                        let next = min(max(drag.location.x / width, 0), 1)
                        dragging = next
                        Task { _ = try? await model.command(["do": "compare.wipe", "at": next]) }
                    }
                    .onEnded { _ in
                        if let dragging { options.setWipe(dragging) }
                        dragging = nil
                    }
            )
            .accessibilityElement()
            .accessibilityLabel("Wipe")
            .accessibilityValue("\(Int((at * 100).rounded())) percent the earlier version")
            .accessibilityAdjustableAction { direction in
                let step = direction == .increment ? 0.05 : -0.05
                let next = min(max(options.wipe + step, 0), 1)
                Task { _ = try? await model.command(["do": "compare.wipe", "at": next]) }
                options.setWipe(next)
            }
        }
        .coordinateSpace(.named("wipe"))
        .help("Drag to wipe between the earlier version (left) and the current one (right)")
    }
}

/// Above the controls while comparing: Wipe, Difference and Flip, the flip itself, and Done.
struct CompareCapsule: View {
    let model: StageModel
    let options: ViewOptions

    var body: some View {
        GlassCapsule {
            HStack(spacing: Spacing.m) {
                StageSegments(
                    "Compare", help: "How the earlier version and the current one are shown",
                    selection: Binding(get: { options.comparing ?? .difference }, set: { options.compare($0) }),
                    choices: CompareMode.allCases.map { ($0, $0.title) })
                if options.comparing == .flip {
                    FlipButton(model: model)
                }
                Divider().frame(height: 18)
                Button("Done") { options.compare(nil) }
                    .buttonStyle(.borderless)
                    .help("Show the model as it is now")
            }
        }
        .fixedSize()
        .transition(.move(edge: .bottom).combined(with: .opacity))
    }
}

/// Flip: held, or while Space is held, the earlier version stands in place of the current one;
/// ⌥⌘B swaps them without holding.
private struct FlipButton: View {
    let model: StageModel
    @State private var before = false
    @State private var keys: Any?

    var body: some View {
        Label(before ? "Before" : "Hold for Before", systemImage: "rectangle.2.swap")
            .font(.callout)
            .padding(.horizontal, Spacing.s)
            .padding(.vertical, Spacing.xxs)
            .background(.fill.tertiary.opacity(before ? 1 : 0), in: .capsule)
            .contentShape(.capsule)
            .gesture(DragGesture(minimumDistance: 0).onChanged { _ in show(before: true) }.onEnded { _ in show(before: false) })
            .background {
                Button("Swap Versions") { show(before: !before) }
                    .keyboardShortcut("b", modifiers: [.command, .option])
                    .hidden()
                    .accessibilityHidden(true)
            }
            .help("Hold, or hold Space, to see the earlier version in place (⌥⌘B swaps)")
            .onAppear(perform: followSpace)
            .onDisappear {
                if let keys { NSEvent.removeMonitor(keys) }
                keys = nil
            }
            .accessibilityElement()
            .accessibilityAddTraits(.isButton)
            .accessibilityLabel(before ? "Showing the earlier version" : "Showing the current version")
            .accessibilityAction { show(before: !before) }
    }

    /// Space held anywhere in the window but a text field shows the earlier version.
    private func followSpace() {
        guard keys == nil else { return }
        keys = NSEvent.addLocalMonitorForEvents(matching: [.keyDown, .keyUp]) { event in
            guard event.keyCode == 49, event.modifierFlags.intersection(.deviceIndependentFlagsMask).isEmpty,
                !(event.window?.firstResponder is NSText)
            else { return event }
            if !event.isARepeat { show(before: event.type == .keyDown) }
            return nil
        }
    }

    private func show(before next: Bool) {
        guard next != before else { return }
        before = next
        Task { _ = try? await model.command(["do": "compare.flip", "before": next]) }
    }
}
