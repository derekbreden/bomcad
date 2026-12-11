import AppKit
import Engine
import SwiftUI

/// Open Quickly (⇧⌘O): a panel over the window that finds any part by its title or id.
final class OpenQuicklyController: NSWindowController, NSWindowDelegate {
    private static var current: OpenQuicklyController?

    static func show(for tab: TabModel, over parent: NSWindow) {
        current?.close()
        let controller = OpenQuicklyController(tab: tab)
        current = controller
        guard let panel = controller.window else { return }
        let frame = parent.frame
        panel.setFrameTopLeftPoint(NSPoint(x: frame.midX - panel.frame.width / 2, y: frame.maxY - frame.height * 0.2))
        controller.showWindow(nil)
        panel.makeKey()
    }

    private init(tab: TabModel) {
        let panel = QuickPanel(
            contentRect: NSRect(x: 0, y: 0, width: 600, height: 380),
            styleMask: [.titled, .fullSizeContentView],
            backing: .buffered, defer: true)
        panel.titlebarAppearsTransparent = true
        panel.titleVisibility = .hidden
        panel.title = "Open Quickly"
        panel.isMovableByWindowBackground = true
        panel.hidesOnDeactivate = true
        panel.isFloatingPanel = true
        panel.becomesKeyOnlyIfNeeded = false
        panel.tabbingMode = .disallowed
        for button in [NSWindow.ButtonType.closeButton, .miniaturizeButton, .zoomButton] {
            panel.standardWindowButton(button)?.isHidden = true
        }
        super.init(window: panel)
        let model = OpenQuicklyModel(tab: tab)
        model.dismiss = { [weak self] in self?.close() }
        let host = NSHostingController(rootView: OpenQuicklyView(model: model))
        host.sizingOptions = []
        panel.contentViewController = host
        panel.setContentSize(NSSize(width: 600, height: 380))
        panel.delegate = self
        model.load()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("OpenQuicklyController is made in code") }

    func windowDidResignKey(_ notification: Notification) { close() }

    func windowWillClose(_ notification: Notification) {
        if Self.current === self { Self.current = nil }
    }
}

/// A panel that takes the keyboard and closes on Escape.
private final class QuickPanel: NSPanel {
    override var canBecomeKey: Bool { true }
    override func cancelOperation(_ sender: Any?) { close() }
}

@Observable
final class OpenQuicklyModel {
    enum Phase {
        case loading
        case failed(String)
        case loaded([Item])
    }

    let tab: TabModel
    var phase: Phase = .loading
    var query = ""
    var selection: String?
    @ObservationIgnored var dismiss: () -> Void = {}

    init(tab: TabModel) {
        self.tab = tab
    }

    func load() {
        Task {
            do {
                let list: PartsList = try await tab.engine.call("parts.list", ["project": tab.project.project])
                var seen = Set<String>()
                phase = .loaded(list.sections.flatMap(\.items).filter { seen.insert($0.name).inserted })
            } catch {
                phase = .failed(describe(error))
            }
        }
    }

    /// The items whose title or id holds the query, those that start with it first.
    var matches: [Item] {
        guard case .loaded(let items) = phase else { return [] }
        let query = query.trimmingCharacters(in: .whitespaces)
        guard !query.isEmpty else { return items }
        func fields(_ item: Item) -> [String] { [item.title, item.name, item.subtitle].compactMap(\.self) }
        let hits = items.filter { fields($0).contains { $0.localizedStandardContains(query) } }
        let starts = hits.filter { fields($0).contains { $0.lowercased().hasPrefix(query.lowercased()) } }
        return starts + hits.filter { item in !starts.contains(item) }
    }

    /// Shows the chosen item: in this tab, or in a new tab when ⌘ is held.
    func open(_ item: Item, newTab: Bool) {
        let view = ViewSpec(view: stageModes.first { item.views.contains($0) } ?? "3d", name: item.name)
        dismiss()
        newTab ? tab.openTab(view) : tab.show(view)
    }
}

struct OpenQuicklyView: View {
    @Bindable var model: OpenQuicklyModel
    @FocusState private var focused: Bool

    var body: some View {
        VStack(spacing: 0) {
            HStack(spacing: 10) {
                Image(systemName: "magnifyingglass")
                    .font(.title2)
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
                TextField("Open quickly", text: $model.query)
                    .textFieldStyle(.plain)
                    .font(.title2)
                    .focused($focused)
                    .accessibilityLabel("Find a part by name or id")
                    .onSubmit { openSelection(newTab: NSEvent.modifierFlags.contains(.command)) }
                    .onKeyPress(.downArrow) { move(1) }
                    .onKeyPress(.upArrow) { move(-1) }
            }
            .padding(.horizontal, 16)
            .padding(.vertical, 14)
            Divider()
            results
        }
        .onAppear { focused = true }
        .onChange(of: model.query) { model.selection = model.matches.first?.name }
    }

    @ViewBuilder private var results: some View {
        switch model.phase {
        case .loading:
            ProgressView("Listing the project's parts…")
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        case .failed(let message):
            ContentUnavailableView("Couldn't list the parts", systemImage: "exclamationmark.triangle", description: Text(message))
        case .loaded:
            let matches = model.matches
            if matches.isEmpty {
                ContentUnavailableView.search(text: model.query)
            } else {
                ScrollViewReader { proxy in
                    List(matches, selection: $model.selection) { item in
                        VStack(alignment: .leading, spacing: 1) {
                            Text(item.title).lineLimit(1)
                            if let subtitle = item.subtitle ?? (item.name == item.title ? nil : item.name) {
                                Text(subtitle)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                        }
                        .tag(item.name)
                        .accessibilityElement(children: .combine)
                    }
                    .contextMenu(forSelectionType: String.self) { _ in
                    } primaryAction: { names in
                        if let name = names.first, let item = matches.first(where: { $0.name == name }) {
                            model.open(item, newTab: NSEvent.modifierFlags.contains(.command))
                        }
                    }
                    .onChange(of: model.selection) { _, name in
                        if let name { proxy.scrollTo(name) }
                    }
                }
            }
        }
    }

    private func move(_ step: Int) -> KeyPress.Result {
        let matches = model.matches
        guard !matches.isEmpty else { return .ignored }
        let index = matches.firstIndex { $0.name == model.selection } ?? -step
        model.selection = matches[max(0, min(matches.count - 1, index + step))].name
        return .handled
    }

    private func openSelection(newTab: Bool) {
        let matches = model.matches
        guard let item = matches.first(where: { $0.name == model.selection }) ?? matches.first else { return }
        model.open(item, newTab: newTab)
    }
}
