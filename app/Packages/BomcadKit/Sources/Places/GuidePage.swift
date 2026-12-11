import AppKit
import Design
import Engine
import PDFKit
import SwiftUI

/// One guide: the PDF with its pages in a strip, scrolling, zoom, search, Print and Open in
/// Preview, and the parts it is about.
struct GuidePage: View {
    let tab: TabModel
    let name: String
    @Environment(\.requests) private var injected
    @State private var guide: Loadable<GuidesList.Guide?> = .loading
    @State private var titles: [String: String] = [:]

    private var requests: PageRequests { PageRequests(injected: injected, tab: tab) }

    var body: some View {
        Group {
            switch guide {
            case .loading:
                Waiting("Reading the guide")
            case .failed(let error):
                FailureState("Couldn't read the guide", error: error) { Task { await reload(clearing: true) } }
            case .loaded(nil):
                EmptyState(
                    "No guide named “\(name)”", systemImage: "book.closed",
                    message: "The project lists no guide at this path; the Guides page lists the ones it has.")
            case .loaded(let guide?):
                GuideReader(tab: tab, guide: guide, titles: titles)
                    .id(guide.path + "|\(guide.modified ?? 0)")
            }
        }
        .task { await reload(clearing: false) }
        .onProjectChanged(tab) { await reload(clearing: false) }
    }

    private func reload(clearing: Bool) async {
        if clearing { guide = .loading }
        do {
            let reply: GuidesList = try await requests.current.call("guides.list", ["project": requests.project])
            let found = reply.guides.first { $0.name == name || $0.path == name }
            guide = .loaded(found)
            if let parts = found?.parts, !parts.isEmpty { titles = await partTitles(requests) }
        } catch is CancellationError {
        } catch {
            if guide.value == nil { guide = .failed(EngineError(error)) }
        }
    }
}

/// What the reader shows and does, shared by its bar and its PDF view.
@MainActor
@Observable
final class PDFController {
    var document: PDFDocument?
    var failure: String?
    /// The page shown, from 1.
    private(set) var page = 1
    var pageCount: Int { document?.pageCount ?? 0 }
    private(set) var matches: [PDFSelection] = []
    private(set) var match = 0
    private(set) var searched = ""
    /// The page to open at.
    @ObservationIgnored var startPage = 1
    @ObservationIgnored weak var view: PDFView?
    @ObservationIgnored var onPage: (Int) -> Void = { _ in }

    func pageChanged() {
        guard let view, let document, let current = view.currentPage else { return }
        let shown = document.index(for: current) + 1
        guard shown != page else { return }
        page = shown
        onPage(shown)
    }

    func go(toPage number: Int) {
        guard let document, let view, number >= 1, number <= document.pageCount, let target = document.page(at: number - 1) else { return }
        page = number
        view.go(to: target)
    }

    func zoomIn() { view?.zoomIn(nil) }
    func zoomOut() { view?.zoomOut(nil) }
    func zoomToFit() { view?.autoScales = true }

    /// Finds `text` in the document and shows the first match; an empty text clears the search.
    func find(_ text: String) {
        searched = text
        guard let document, !text.isEmpty else {
            matches = []
            view?.highlightedSelections = nil
            return
        }
        matches = document.findString(text, withOptions: [.caseInsensitive, .diacriticInsensitive])
        for selection in matches { selection.color = .findHighlightColor }
        view?.highlightedSelections = matches
        match = 0
        showMatch()
    }

    /// Moves to the next match, or the previous one with `backward`.
    func step(backward: Bool = false) {
        guard !matches.isEmpty else { return }
        match = (match + (backward ? matches.count - 1 : 1)) % matches.count
        showMatch()
    }

    private func showMatch() {
        guard matches.indices.contains(match), let view else { return }
        view.setCurrentSelection(matches[match], animate: true)
        view.go(to: matches[match])
    }

    /// The system's print panel for the document, attached to the window.
    func printOperation() -> NSPrintOperation? {
        document?.printOperation(for: NSPrintInfo.shared, scalingMode: .pageScaleToFit, autoRotate: true)
    }

    func print() {
        guard let operation = printOperation() else { return }
        if let window = view?.window {
            operation.runModal(for: window, delegate: nil, didRun: nil, contextInfo: nil)
        } else {
            operation.run()
        }
    }
}

/// The application Preview, when the Mac has it.
func previewApplication() -> URL? {
    NSWorkspace.shared.urlForApplication(withBundleIdentifier: "com.apple.Preview")
}

private struct GuideReader: View {
    let tab: TabModel
    let guide: GuidesList.Guide
    let titles: [String: String]
    @State private var controller = PDFController()
    @State private var query = ""

    var body: some View {
        VStack(spacing: 0) {
            GuideBar(tab: tab, guide: guide, titles: titles, controller: controller, query: $query)
            Divider()
            if let failure = controller.failure {
                EmptyState("Couldn't open the PDF", systemImage: "exclamationmark.triangle", message: failure)
            } else if controller.document == nil {
                Waiting("Opening \(guide.title)")
            } else {
                PDFPane(controller: controller)
            }
        }
        .task {
            let path = guide.path
            let document = await Task.detached(priority: .userInitiated) { UncheckedDocument(PDFDocument(url: URL(fileURLWithPath: path))) }.value.document
            guard let document else {
                controller.failure = "PDFKit could not read \(path)."
                return
            }
            controller.startPage = page(of: tab.current)
            controller.document = document
            controller.onPage = { page in tab.update(options: options(tab.current.options, showingPage: page)) }
        }
        .onChange(of: page(of: tab.current)) { _, page in
            if page != controller.page { controller.go(toPage: page) }
        }
    }
}

private struct UncheckedDocument: @unchecked Sendable {
    let document: PDFDocument?
    init(_ document: PDFDocument?) { self.document = document }
}

/// The page shown, zoom, search, Print, Open in Preview, and the parts the guide is about.
private struct GuideBar: View {
    let tab: TabModel
    let guide: GuidesList.Guide
    let titles: [String: String]
    let controller: PDFController
    @Binding var query: String

    var body: some View {
        HStack(spacing: Spacing.m) {
            VStack(alignment: .leading, spacing: 0) {
                Text(guide.title)
                    .font(.headline)
                    .lineLimit(1)
                if controller.pageCount > 0 {
                    Text("Page \(controller.page) of \(controller.pageCount)")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                }
            }
            .layoutPriority(1)
            if let parts = guide.parts, !parts.isEmpty {
                PartLinks(tab: tab, parts: parts, titles: titles)
            }
            Spacer(minLength: Spacing.s)
            ControlGroup {
                Button("Zoom Out", systemImage: "minus.magnifyingglass") { controller.zoomOut() }
                    .keyboardShortcut("-", modifiers: .command)
                Button("Zoom to Fit", systemImage: "arrow.up.left.and.down.right.magnifyingglass") { controller.zoomToFit() }
                    .keyboardShortcut("0", modifiers: .command)
                Button("Zoom In", systemImage: "plus.magnifyingglass") { controller.zoomIn() }
                    .keyboardShortcut("=", modifiers: .command)
            }
            .labelStyle(.iconOnly)
            .fixedSize()
            HStack(spacing: Spacing.xs) {
                FindField(text: $query, prompt: "Search in guide") { backward in
                    if controller.searched == query { controller.step(backward: backward) } else { controller.find(query) }
                }
                .frame(width: 180)
                if !controller.searched.isEmpty {
                    Text(controller.matches.isEmpty ? "Not found" : "\(controller.match + 1) of \(controller.matches.count)")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                        .fixedSize()
                }
            }
            Button("Print…", systemImage: "printer") { controller.print() }
                .labelStyle(.iconOnly)
                .keyboardShortcut("p", modifiers: .command)
                .help("Print the guide")
            Button("Open in Preview", systemImage: "arrow.up.forward.app") {
                guard let app = previewApplication() else { return }
                NSWorkspace.shared.open([URL(fileURLWithPath: guide.path)], withApplicationAt: app, configuration: NSWorkspace.OpenConfiguration())
            }
            .labelStyle(.iconOnly)
            .help("Open in Preview")
        }
        .padding(.horizontal, Spacing.l)
        .padding(.vertical, Spacing.s)
        .onChange(of: query) { _, text in
            if text.isEmpty { controller.find("") }
        }
    }
}

/// The parts a guide is about, each a link that shows it in this tab.
private struct PartLinks: View {
    let tab: TabModel
    let parts: [String]
    let titles: [String: String]

    var body: some View {
        HStack(spacing: Spacing.s) {
            ForEach(parts.prefix(3), id: \.self) { part in
                link(part)
            }
            if parts.count > 3 {
                Menu("\(parts.count - 3) more") {
                    ForEach(parts.dropFirst(3), id: \.self) { part in
                        Button(titles[part] ?? part) { tab.show(ViewSpec(view: "3d", name: part)) }
                    }
                }
                .menuStyle(.button)
                .buttonStyle(.link)
                .fixedSize()
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Parts this guide is about")
    }

    private func link(_ part: String) -> some View {
        let view = ViewSpec(view: "3d", name: part)
        return Button(titles[part] ?? part) { open(view, in: tab, ClickIntent.current) }
            .buttonStyle(.link)
            .lineLimit(1)
            .help("Show \(part) in 3D")
            .contextMenu { LinkMenu(tab: tab, view: view) }
    }
}

/// The system search field; Return finds, and Shift-Return finds backward.
struct FindField: NSViewRepresentable {
    @Binding var text: String
    let prompt: String
    let submit: (_ backward: Bool) -> Void

    func makeNSView(context: Context) -> NSSearchField {
        let field = NSSearchField()
        field.placeholderString = prompt
        field.sendsWholeSearchString = true
        field.delegate = context.coordinator
        field.setAccessibilityLabel(prompt)
        return field
    }

    func updateNSView(_ field: NSSearchField, context: Context) {
        context.coordinator.parent = self
        if field.stringValue != text { field.stringValue = text }
    }

    func makeCoordinator() -> Coordinator { Coordinator(parent: self) }

    final class Coordinator: NSObject, NSSearchFieldDelegate {
        var parent: FindField

        init(parent: FindField) {
            self.parent = parent
        }

        func controlTextDidChange(_ notification: Notification) {
            guard let field = notification.object as? NSSearchField else { return }
            parent.text = field.stringValue
        }

        func control(_ control: NSControl, textView: NSTextView, doCommandBy selector: Selector) -> Bool {
            guard selector == #selector(NSResponder.insertNewline(_:)) else { return false }
            parent.text = control.stringValue
            parent.submit(NSApp.currentEvent?.modifierFlags.contains(.shift) == true)
            return true
        }
    }
}

/// The PDF, continuous, with its pages in a strip on the leading side.
private struct PDFPane: NSViewRepresentable {
    let controller: PDFController

    func makeNSView(context: Context) -> NSSplitView {
        let pdf = PDFView()
        pdf.displayMode = .singlePageContinuous
        pdf.displaysPageBreaks = true
        pdf.autoScales = true
        pdf.document = controller.document
        pdf.setAccessibilityLabel("The guide's pages")

        let strip = PDFThumbnailView()
        strip.pdfView = pdf
        strip.thumbnailSize = NSSize(width: 96, height: 124)
        strip.backgroundColor = .clear
        strip.setAccessibilityLabel("Pages")

        let split = NSSplitView()
        split.isVertical = true
        split.dividerStyle = .thin
        split.addArrangedSubview(strip)
        split.addArrangedSubview(pdf)
        strip.widthAnchor.constraint(greaterThanOrEqualToConstant: 120).isActive = true
        split.setHoldingPriority(.defaultHigh, forSubviewAt: 0)

        controller.view = pdf
        context.coordinator.observe(pdf)
        let start = controller.startPage
        if start > 1 {
            DispatchQueue.main.async { controller.go(toPage: start) }
        }
        return split
    }

    func updateNSView(_ split: NSSplitView, context: Context) {
        context.coordinator.controller = controller
    }

    func makeCoordinator() -> Coordinator { Coordinator(controller: controller) }

    @MainActor
    final class Coordinator: NSObject {
        var controller: PDFController
        private var token: NSObjectProtocol?

        init(controller: PDFController) {
            self.controller = controller
        }

        func observe(_ pdf: PDFView) {
            let controller = controller
            token = NotificationCenter.default.addObserver(forName: .PDFViewPageChanged, object: pdf, queue: .main) { [weak controller] _ in
                MainActor.assumeIsolated { controller?.pageChanged() }
            }
        }

        isolated deinit {
            if let token { NotificationCenter.default.removeObserver(token) }
        }
    }
}
