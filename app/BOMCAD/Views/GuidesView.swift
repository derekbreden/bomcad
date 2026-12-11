import AppKit
import Observation
import PDFKit
import SwiftUI

// MARK: - Guides Place View

public struct GuidesView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?
    public var initialGuidePath: String?

    @State private var searchText: String = ""
    @State private var filterKind: GuideFilterKind = .all
    @State private var openDocument: GuideDocument?

    public enum GuideFilterKind: String, CaseIterable, Identifiable {
        case all = "All"
        case guides = "Guides"
        case drawings = "Engineering Drawings"

        public var id: String { rawValue }
    }

    public init(store: AppStore? = nil, initialGuidePath: String? = nil) {
        self.injectedStore = store
        self.initialGuidePath = initialGuidePath
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("GuidesView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var filteredDocuments: [GuideDocument] {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        return store.guides.filter { doc in
            switch filterKind {
            case .all:
                break
            case .guides:
                if doc.isDrawing { return false }
            case .drawings:
                if !doc.isDrawing { return false }
            }
            guard !q.isEmpty else { return true }
            return doc.title.lowercased().contains(q)
                || doc.subtitle.lowercased().contains(q)
                || doc.path.lowercased().contains(q)
                || (doc.ownerMaterialId?.lowercased().contains(q) ?? false)
        }
    }

    private var guidesCount: Int {
        store.guides.filter { !$0.isDrawing }.count
    }

    private var drawingsCount: Int {
        store.guides.filter { $0.isDrawing }.count
    }

    public var body: some View {
        ZStack {
            BomcadTheme.windowBg.ignoresSafeArea()

            if let doc = openDocument {
                GuidePDFReaderView(
                    document: doc,
                    store: store,
                    showBackButton: true,
                    onBack: {
                        withAnimation(.easeOut(duration: 0.16)) {
                            openDocument = nil
                            if case .guide = store.activeTab?.kind {
                                store.selectPlace(.guides)
                            }
                        }
                    }
                )
                .id(doc.absolutePath)
                .transition(.opacity)
            } else {
                shelfView
                    .transition(.opacity)
            }
        }
        .onAppear {
            resolveInitialGuide()
        }
        .onChange(of: initialGuidePath) { _, _ in
            resolveInitialGuide()
        }
        .onChange(of: store.activeTabId) { _, _ in
            resolveInitialGuide()
        }
    }

    private func resolveInitialGuide() {
        let tabPath: String? = {
            if case .guide(let p) = store.activeTab?.kind { return p }
            return nil
        }()
        guard let path = (initialGuidePath?.isEmpty == false ? initialGuidePath : tabPath),
              !path.isEmpty else {
            return
        }
        if let matched = store.guide(pathOrId: path) {
            openDocument = matched
        } else if FileManager.default.fileExists(atPath: path) {
            let url = URL(fileURLWithPath: path)
            openDocument = GuideDocument(
                id: url.lastPathComponent,
                path: url.lastPathComponent,
                absolutePath: path,
                title: url.deletingPathExtension().lastPathComponent,
                subtitle: "",
                pages: 0,
                kind: path.lowercased().contains("drawing") ? "drawing" : "guide"
            )
        } else if !store.overview.rootPath.isEmpty {
            let candidate = URL(fileURLWithPath: store.overview.rootPath, isDirectory: true)
                .appendingPathComponent(path)
                .standardizedFileURL
            if FileManager.default.fileExists(atPath: candidate.path) {
                openDocument = GuideDocument(
                    id: candidate.lastPathComponent,
                    path: path,
                    absolutePath: candidate.path,
                    title: candidate.deletingPathExtension().lastPathComponent,
                    subtitle: "",
                    pages: 0,
                    kind: path.lowercased().contains("drawing") ? "drawing" : "guide"
                )
            }
        }
    }

    // MARK: - Shelf View

    private var shelfView: some View {
        VStack(spacing: 0) {
            shelfHeader
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            if filteredDocuments.isEmpty {
                emptyShelfState
            } else {
                ScrollView {
                    LazyVGrid(
                        columns: [GridItem(.adaptive(minimum: 250, maximum: 310), spacing: 20)],
                        spacing: 20
                    ) {
                        ForEach(filteredDocuments) { doc in
                            GuideShelfCard(
                                document: doc,
                                rootPath: store.overview.rootPath,
                                onOpen: {
                                    withAnimation(.easeOut(duration: 0.16)) {
                                        openDocument = doc
                                    }
                                },
                                onOpenOwnerMaterial: { matId in
                                    store.openPartTab(materialId: matId)
                                }
                            )
                        }
                    }
                    .padding(24)
                }
            }
        }
    }

    private var shelfHeader: some View {
        HStack(spacing: 16) {
            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: 10) {
                    Text("Guides")
                        .font(BomcadTheme.display(20, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)

                    MonospaceBadge("\(filteredDocuments.count) of \(store.guides.count)", tint: BomcadTheme.textSecondary)
                }

                Text("Assembly instructions, shop manuals, and engineering drawings")
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }

            Spacer(minLength: 12)

            // Search input
            HStack(spacing: 8) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 12, weight: .medium))
                    .foregroundStyle(BomcadTheme.textTertiary)

                TextField("Search guides & drawings…", text: $searchText)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.body(12.5))
                    .foregroundStyle(BomcadTheme.textPrimary)

                if !searchText.isEmpty {
                    Button {
                        searchText = ""
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 12))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 6.5)
            .frame(width: 240)
            .background(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .fill(BomcadTheme.sidebarBg)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 8, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )

            // Segmented filter
            HStack(spacing: 4) {
                ForEach(GuideFilterKind.allCases) { kind in
                    let count: Int = {
                        switch kind {
                        case .all: return store.guides.count
                        case .guides: return guidesCount
                        case .drawings: return drawingsCount
                        }
                    }()

                    Button {
                        withAnimation(.easeOut(duration: 0.14)) {
                            filterKind = kind
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Text(kind.rawValue)
                            Text("\(count)")
                                .font(BomcadTheme.mono(10.5, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(filterKind == kind ? BomcadTheme.accent : BomcadTheme.textTertiary)
                        }
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: filterKind == kind, compact: true))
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
        .padding(.horizontal, 24)
        .padding(.vertical, 16)
        .background(BomcadTheme.windowBg)
    }

    private var emptyShelfState: some View {
        VStack(spacing: 12) {
            Image(systemName: filterKind == .drawings ? "doc.richtext" : "book.closed")
                .font(.system(size: 36, weight: .light))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(store.guides.isEmpty ? "No Guides or Drawings Found" : "No Matching Documents")
                .font(BomcadTheme.display(18, weight: .semibold))
                .foregroundStyle(BomcadTheme.textPrimary)
            Text(
                store.guides.isEmpty
                    ? "Place PDF assembly guides or engineering drawings in your project folder to read and print them natively."
                    : "Try adjusting your filter or search terms."
            )
            .font(BomcadTheme.body(13))
            .foregroundStyle(BomcadTheme.textSecondary)
            .multilineTextAlignment(.center)
            .frame(maxWidth: 400)

            if !searchText.isEmpty || filterKind != .all {
                Button("Reset Filters") {
                    searchText = ""
                    filterKind = .all
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .padding(.top, 4)
            }
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(40)
    }
}

// MARK: - Shelf Cover Card

private struct GuideShelfCard: View {
    let document: GuideDocument
    let rootPath: String
    let onOpen: () -> Void
    let onOpenOwnerMaterial: (String) -> Void

    @State private var isHovering = false

    var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            // Cover art region
            ZStack(alignment: document.isDrawing ? .topTrailing : .bottomTrailing) {
                coverArt
                    .frame(height: 214)
                    .frame(maxWidth: .infinity)
                    .background(Color(hex: 0x12171B))
                    .clipped()

                if document.pages > 0 {
                    Text("\(document.pages) pp")
                        .font(BomcadTheme.mono(10.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(Color.black.opacity(0.72))
                        )
                        .padding(8)
                }
            }
            .contentShape(Rectangle())
            .onTapGesture(perform: onOpen)

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            // Metadata footer
            VStack(alignment: .leading, spacing: 8) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(document.title)
                        .font(BomcadTheme.body(14, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)

                    if !document.subtitle.isEmpty {
                        Text(document.subtitle)
                            .font(BomcadTheme.body(12))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }
                }
                .frame(maxWidth: .infinity, alignment: .leading)
                .contentShape(Rectangle())
                .onTapGesture(perform: onOpen)

                HStack(spacing: 8) {
                    if let ownerId = document.ownerMaterialId, !ownerId.isEmpty {
                        Button {
                            onOpenOwnerMaterial(ownerId)
                        } label: {
                            HStack(spacing: 4) {
                                Image(systemName: "cube")
                                    .font(.system(size: 10))
                                Text(ownerId)
                                    .font(BomcadTheme.mono(10.5, weight: .semibold))
                                    .monospacedDigit()
                            }
                            .foregroundStyle(BomcadTheme.accent)
                            .padding(.horizontal, 7)
                            .padding(.vertical, 3)
                            .background(
                                RoundedRectangle(cornerRadius: 5, style: .continuous)
                                    .fill(BomcadTheme.accent.opacity(0.14))
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 5, style: .continuous)
                                    .strokeBorder(BomcadTheme.accent.opacity(0.35), lineWidth: 1)
                            )
                        }
                        .buttonStyle(.plain)
                        .help("Open \(ownerId) in 3D")
                    }

                    Spacer()

                    if document.bytes > 0 {
                        Text(formatFileBytes(document.bytes))
                            .font(BomcadTheme.mono(11, weight: .regular))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                }
            }
            .padding(14)
        }
        .background(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(isHovering ? BomcadTheme.cardHoverBg : BomcadTheme.cardBg)
        )
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(
                    isHovering ? BomcadTheme.accent.opacity(0.5) : BomcadTheme.hairline,
                    lineWidth: 1
                )
        )
        .shadow(color: Color.black.opacity(isHovering ? 0.30 : 0.16), radius: isHovering ? 12 : 6, x: 0, y: 4)
        .scaleEffect(isHovering ? 1.008 : 1.0)
        .animation(.easeOut(duration: 0.14), value: isHovering)
        .onHover { isHovering = $0 }
    }

    @ViewBuilder
    private var coverArt: some View {
        if let cover = BomcadLocalImageCache.image(at: document.coverPath, rootPath: rootPath) {
            Image(nsImage: cover)
                .resizable()
                .scaledToFit()
                .padding(6)
        } else {
            BlueprintVectorCover(
                title: document.title,
                subtitle: document.ownerMaterialId ?? (document.path as NSString).lastPathComponent,
                pages: document.pages,
                isDrawing: document.isDrawing
            )
        }
    }

    private func formatFileBytes(_ bytes: UInt64) -> String {
        ByteCountFormatter.string(fromByteCount: Int64(clamping: bytes), countStyle: .file)
    }
}

// MARK: - Crisp Vector Blueprint Cover Card

private struct BlueprintVectorCover: View {
    let title: String
    let subtitle: String
    let pages: Int
    let isDrawing: Bool

    var body: some View {
        GeometryReader { geo in
            let w = geo.size.width
            let h = geo.size.height

            ZStack {
                LinearGradient(
                    colors: isDrawing
                        ? [Color(hex: 0x162938), Color(hex: 0x0F1C26)]
                        : [Color(hex: 0x202A31), Color(hex: 0x141B20)],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )

                // Engineering blueprint grid + orthographic schematic lines
                Canvas { ctx, size in
                    let gridStep: CGFloat = 18
                    var gridPath = Path()
                    var x: CGFloat = 0
                    while x <= size.width {
                        gridPath.move(to: CGPoint(x: x, y: 0))
                        gridPath.addLine(to: CGPoint(x: x, y: size.height))
                        x += gridStep
                    }
                    var y: CGFloat = 0
                    while y <= size.height {
                        gridPath.move(to: CGPoint(x: 0, y: y))
                        gridPath.addLine(to: CGPoint(x: size.width, y: y))
                        y += gridStep
                    }
                    ctx.stroke(
                        gridPath,
                        with: .color(isDrawing ? Color(hex: 0x67B7FF, opacity: 0.08) : Color.white.opacity(0.045)),
                        lineWidth: 0.6
                    )

                    // Outer sheet frame
                    let inset: CGFloat = 12
                    let frameRect = CGRect(x: inset, y: inset, width: size.width - inset * 2, height: size.height - inset * 2)
                    ctx.stroke(
                        Path(frameRect),
                        with: .color(isDrawing ? Color(hex: 0x8CC4FF, opacity: 0.34) : Color.white.opacity(0.18)),
                        lineWidth: 1
                    )

                    // Subtle technical center projection wireframe
                    let cx = size.width * 0.5
                    let cy = size.height * 0.44
                    let r: CGFloat = min(size.width, size.height) * 0.21
                    var circlePath = Path()
                    circlePath.addEllipse(in: CGRect(x: cx - r, y: cy - r, width: r * 2, height: r * 2))
                    circlePath.addEllipse(in: CGRect(x: cx - r * 0.52, y: cy - r * 0.52, width: r * 1.04, height: r * 1.04))
                    ctx.stroke(
                        circlePath,
                        with: .color(isDrawing ? Color(hex: 0x8CC4FF, opacity: 0.28) : BomcadTheme.accent.opacity(0.24)),
                        lineWidth: 1
                    )

                    var crosshair = Path()
                    crosshair.move(to: CGPoint(x: cx - r * 1.35, y: cy))
                    crosshair.addLine(to: CGPoint(x: cx + r * 1.35, y: cy))
                    crosshair.move(to: CGPoint(x: cx, y: cy - r * 1.35))
                    crosshair.addLine(to: CGPoint(x: cx, y: cy + r * 1.35))
                    ctx.stroke(
                        crosshair,
                        with: .color(isDrawing ? Color(hex: 0x8CC4FF, opacity: 0.2) : Color.white.opacity(0.14)),
                        style: StrokeStyle(lineWidth: 0.8, dash: [4, 3])
                    )
                }

                // Bottom-right drafting title block
                VStack {
                    Spacer()
                    HStack {
                        Spacer()
                        VStack(alignment: .trailing, spacing: 2) {
                            Text(title.uppercased())
                                .font(BomcadTheme.mono(9.5, weight: .bold))
                                .foregroundStyle(isDrawing ? Color(hex: 0xD2EAFF) : BomcadTheme.textPrimary)
                                .lineLimit(1)
                            HStack(spacing: 6) {
                                Text(subtitle)
                                    .font(BomcadTheme.mono(8.5, weight: .regular))
                                    .foregroundStyle(BomcadTheme.textSecondary)
                                    .lineLimit(1)
                                if pages > 0 {
                                    Text("SHT 1/\(pages)")
                                        .font(BomcadTheme.mono(8.5, weight: .semibold))
                                        .monospacedDigit()
                                        .foregroundStyle(isDrawing ? BomcadTheme.linkBlue : BomcadTheme.accent)
                                }
                            }
                        }
                        .padding(.horizontal, 9)
                        .padding(.vertical, 6)
                        .frame(maxWidth: max(120, w * 0.78), alignment: .trailing)
                        .background(
                            Rectangle()
                                .fill(Color(hex: 0x0B141C, opacity: 0.85))
                        )
                        .overlay(
                            Rectangle()
                                .strokeBorder(isDrawing ? Color(hex: 0x8CC4FF, opacity: 0.4) : BomcadTheme.hairlineStrong, lineWidth: 0.8)
                        )
                    }
                    .padding(16)
                }
            }
            .frame(width: w, height: h)
        }
    }
}

// MARK: - Native PDFKit Reader Controller & View

@Observable
@MainActor
public final class PDFReaderController {
    public var pdfDocument: PDFDocument?
    public var currentPageIndex: Int = 0
    public var pageCount: Int = 0
    public var scaleFactor: CGFloat = 1.0
    public var isAutoScaling: Bool = true
    public var searchQuery: String = ""
    public var searchMatches: [PDFSelection] = []
    public var currentMatchIndex: Int = 0
    public var loadError: String?

    fileprivate weak var pdfView: PDFView?

    public init() {}

    public func load(path: String) {
        let url = URL(fileURLWithPath: path)
        guard FileManager.default.fileExists(atPath: url.path),
              let doc = PDFDocument(url: url) else {
            pdfDocument = nil
            pageCount = 0
            currentPageIndex = 0
            loadError = "Unable to open PDF at \(url.lastPathComponent)"
            return
        }
        loadError = nil
        pdfDocument = doc
        pageCount = doc.pageCount
        currentPageIndex = 0
        searchMatches = []
        currentMatchIndex = 0
        if let pdfView {
            pdfView.document = doc
            pdfView.autoScales = true
            isAutoScaling = true
            syncFromPDFView()
        }
    }

    public func syncFromPDFView() {
        guard let pdfView, let doc = pdfView.document else { return }
        pageCount = doc.pageCount
        if let page = pdfView.currentPage {
            currentPageIndex = max(0, doc.index(for: page))
        }
        scaleFactor = pdfView.scaleFactor
        isAutoScaling = pdfView.autoScales
    }

    public func goToPage(_ index: Int) {
        guard let pdfView, let doc = pdfView.document, index >= 0, index < doc.pageCount,
              let page = doc.page(at: index) else { return }
        pdfView.go(to: page)
        currentPageIndex = index
    }

    public func previousPage() {
        goToPage(max(0, currentPageIndex - 1))
    }

    public func nextPage() {
        goToPage(min(max(0, pageCount - 1), currentPageIndex + 1))
    }

    public func zoomIn() {
        guard let pdfView else { return }
        pdfView.autoScales = false
        pdfView.scaleFactor = min(6.0, pdfView.scaleFactor * 1.2)
        syncFromPDFView()
    }

    public func zoomOut() {
        guard let pdfView else { return }
        pdfView.autoScales = false
        pdfView.scaleFactor = max(0.25, pdfView.scaleFactor / 1.2)
        syncFromPDFView()
    }

    public func zoomToFit() {
        guard let pdfView else { return }
        pdfView.autoScales = true
        syncFromPDFView()
    }

    public func runSearch(_ query: String) {
        searchQuery = query
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        guard let doc = pdfDocument, !trimmed.isEmpty else {
            searchMatches = []
            currentMatchIndex = 0
            pdfView?.highlightedSelections = nil
            pdfView?.clearSelection()
            return
        }
        let matches = doc.findString(trimmed, withOptions: [.caseInsensitive])
        searchMatches = matches
        currentMatchIndex = 0
        for sel in matches {
            sel.color = NSColor(srgbRed: 1.0, green: 0.48, blue: 0.24, alpha: 0.38)
        }
        pdfView?.highlightedSelections = matches
        if let first = matches.first {
            focusSelection(first)
        }
    }

    public func nextSearchMatch() {
        guard !searchMatches.isEmpty else { return }
        currentMatchIndex = (currentMatchIndex + 1) % searchMatches.count
        focusSelection(searchMatches[currentMatchIndex])
    }

    public func previousSearchMatch() {
        guard !searchMatches.isEmpty else { return }
        currentMatchIndex = (currentMatchIndex - 1 + searchMatches.count) % searchMatches.count
        focusSelection(searchMatches[currentMatchIndex])
    }

    private func focusSelection(_ selection: PDFSelection) {
        pdfView?.setCurrentSelection(selection, animate: true)
        pdfView?.go(to: selection)
        syncFromPDFView()
    }

    public func printDocument() -> Bool {
        guard let doc = pdfDocument else { return false }
        let printInfo = (NSPrintInfo.shared.copy() as? NSPrintInfo) ?? NSPrintInfo.shared
        printInfo.horizontalPagination = .fit
        printInfo.verticalPagination = .fit
        printInfo.isHorizontallyCentered = true
        printInfo.isVerticallyCentered = true

        guard let op = doc.printOperation(for: printInfo, scalingMode: .pageScaleToFit, autoRotate: true) else {
            return false
        }
        op.showsPrintPanel = true
        op.showsProgressPanel = true
        op.run()
        return true
    }
}

public struct NativePDFKitView: NSViewRepresentable {
    public let controller: PDFReaderController

    public init(controller: PDFReaderController) {
        self.controller = controller
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator(controller: controller)
    }

    public func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.autoScales = true
        view.displayMode = .singlePageContinuous
        view.displaysPageBreaks = true
        view.pageBreakMargins = NSEdgeInsets(top: 14, left: 16, bottom: 14, right: 16)
        view.backgroundColor = NSColor(srgbRed: 0.09, green: 0.114, blue: 0.129, alpha: 1.0)
        view.document = controller.pdfDocument
        controller.pdfView = view

        NotificationCenter.default.addObserver(
            context.coordinator,
            selector: #selector(Coordinator.handlePageOrScaleChange),
            name: .PDFViewPageChanged,
            object: view
        )
        NotificationCenter.default.addObserver(
            context.coordinator,
            selector: #selector(Coordinator.handlePageOrScaleChange),
            name: .PDFViewScaleChanged,
            object: view
        )

        Task { @MainActor in
            controller.syncFromPDFView()
        }
        return view
    }

    public func updateNSView(_ nsView: PDFView, context: Context) {
        controller.pdfView = nsView
        if nsView.document !== controller.pdfDocument {
            nsView.document = controller.pdfDocument
            nsView.autoScales = true
            Task { @MainActor in
                controller.syncFromPDFView()
            }
        }
    }

    public static func dismantleNSView(_ nsView: PDFView, coordinator: Coordinator) {
        NotificationCenter.default.removeObserver(coordinator)
    }

    @MainActor
    public final class Coordinator: NSObject {
        private weak var controller: PDFReaderController?

        init(controller: PDFReaderController) {
            self.controller = controller
        }

        @objc func handlePageOrScaleChange() {
            controller?.syncFromPDFView()
        }
    }
}

// MARK: - Complete Native PDF Reader View

public struct GuidePDFReaderView: View {
    public let document: GuideDocument
    public let store: AppStore
    public var showBackButton: Bool
    public var onBack: () -> Void

    @State private var controller = PDFReaderController()
    @State private var showThumbnails: Bool = true
    @State private var searchInput: String = ""

    public init(
        document: GuideDocument,
        store: AppStore,
        showBackButton: Bool = true,
        onBack: @escaping () -> Void = {}
    ) {
        self.document = document
        self.store = store
        self.showBackButton = showBackButton
        self.onBack = onBack
    }

    public var body: some View {
        VStack(spacing: 0) {
            readerToolbar

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            if let error = controller.loadError {
                VStack(spacing: 12) {
                    Image(systemName: "doc.badge.exclamationmark")
                        .font(.system(size: 34, weight: .light))
                        .foregroundStyle(BomcadTheme.warnAmber)
                    Text(error)
                        .font(BomcadTheme.body(14, weight: .medium))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Button("Reveal in Finder") {
                        store.revealInFinder(path: document.absolutePath)
                    }
                    .buttonStyle(GlassChipButtonStyle())
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
            } else {
                HStack(spacing: 0) {
                    if showThumbnails, let pdfDoc = controller.pdfDocument, pdfDoc.pageCount > 1 {
                        PDFThumbnailSidebar(
                            pdfDocument: pdfDoc,
                            currentPageIndex: controller.currentPageIndex,
                            onSelectPage: { idx in
                                controller.goToPage(idx)
                            }
                        )
                        .frame(width: 158)
                        .background(BomcadTheme.sidebarBg)

                        Rectangle()
                            .fill(BomcadTheme.hairline)
                            .frame(width: 1)
                    }

                    NativePDFKitView(controller: controller)
                        .frame(maxWidth: .infinity, maxHeight: .infinity)
                }
            }
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            controller.load(path: document.absolutePath)
        }
    }

    private var readerToolbar: some View {
        HStack(spacing: 10) {
            if showBackButton {
                Button(action: onBack) {
                    HStack(spacing: 5) {
                        Image(systemName: "chevron.left")
                            .font(.system(size: 11, weight: .semibold))
                        Text("Guides")
                    }
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
            }

            Button {
                withAnimation(.easeOut(duration: 0.14)) {
                    showThumbnails.toggle()
                }
            } label: {
                Image(systemName: "sidebar.left")
            }
            .buttonStyle(GlassChipButtonStyle(isSelected: showThumbnails, compact: true))
            .help("Toggle page thumbnails")

            VStack(alignment: .leading, spacing: 1) {
                HStack(spacing: 6) {
                    Text(document.title)
                        .font(BomcadTheme.body(13.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(1)

                    if let ownerId = document.ownerMaterialId, !ownerId.isEmpty {
                        Button {
                            store.openPartTab(materialId: ownerId)
                        } label: {
                            HStack(spacing: 3) {
                                Image(systemName: "cube")
                                    .font(.system(size: 9.5))
                                Text(ownerId)
                                    .font(BomcadTheme.mono(10.5, weight: .semibold))
                            }
                            .foregroundStyle(BomcadTheme.accent)
                            .padding(.horizontal, 6)
                            .padding(.vertical, 2)
                            .background(
                                RoundedRectangle(cornerRadius: 4, style: .continuous)
                                    .fill(BomcadTheme.accent.opacity(0.14))
                            )
                        }
                        .buttonStyle(.plain)
                        .help("Open \(ownerId) in 3D")
                    }
                }
            }

            Spacer(minLength: 8)

            // Search in PDF
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11))
                    .foregroundStyle(BomcadTheme.textTertiary)

                TextField("Find in PDF…", text: $searchInput)
                    .textFieldStyle(.plain)
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .frame(width: 120)
                    .onChange(of: searchInput) { _, newValue in
                        controller.runSearch(newValue)
                    }
                    .onSubmit {
                        controller.nextSearchMatch()
                    }

                if !controller.searchMatches.isEmpty {
                    Text("\(controller.currentMatchIndex + 1)/\(controller.searchMatches.count)")
                        .font(BomcadTheme.mono(10.5, weight: .medium))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.accent)

                    Button { controller.previousSearchMatch() } label: {
                        Image(systemName: "chevron.up").font(.system(size: 10, weight: .bold))
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(BomcadTheme.textSecondary)

                    Button { controller.nextSearchMatch() } label: {
                        Image(systemName: "chevron.down").font(.system(size: 10, weight: .bold))
                    }
                    .buttonStyle(.plain)
                    .foregroundStyle(BomcadTheme.textSecondary)
                }

                if !searchInput.isEmpty {
                    Button {
                        searchInput = ""
                        controller.runSearch("")
                    } label: {
                        Image(systemName: "xmark.circle.fill")
                            .font(.system(size: 11))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.horizontal, 8)
            .padding(.vertical, 5)
            .background(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .fill(BomcadTheme.sidebarBg)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )

            // Page navigation
            HStack(spacing: 4) {
                Button { controller.previousPage() } label: {
                    Image(systemName: "chevron.left")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .disabled(controller.currentPageIndex <= 0)

                Text("Page \(controller.pageCount > 0 ? controller.currentPageIndex + 1 : 0) of \(controller.pageCount)")
                    .font(BomcadTheme.mono(11.5, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .padding(.horizontal, 6)

                Button { controller.nextPage() } label: {
                    Image(systemName: "chevron.right")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .disabled(controller.currentPageIndex + 1 >= controller.pageCount)
            }

            // Zoom controls
            HStack(spacing: 4) {
                Button { controller.zoomOut() } label: {
                    Image(systemName: "minus")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .help("Zoom out")

                Text("\(Int((controller.scaleFactor * 100).rounded()))%")
                    .font(BomcadTheme.mono(11, weight: .medium))
                    .monospacedDigit()
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .frame(minWidth: 42)

                Button { controller.zoomIn() } label: {
                    Image(systemName: "plus")
                }
                .buttonStyle(GlassChipButtonStyle(compact: true))
                .help("Zoom in")

                Button("Fit") {
                    controller.zoomToFit()
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: controller.isAutoScaling, compact: true))
            }

            Button {
                store.revealInFinder(path: document.absolutePath)
            } label: {
                Label("Reveal in Finder", systemImage: "folder")
            }
            .buttonStyle(GlassChipButtonStyle(compact: true))

            Button {
                if !controller.printDocument() {
                    store.showToast("Could not open macOS print panel for this PDF")
                }
            } label: {
                Label("Print…", systemImage: "printer.fill")
            }
            .buttonStyle(OrangePrimaryButtonStyle(compact: true))
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 10)
        .background(BomcadTheme.windowBg)
    }
}

// MARK: - Dark-Themed PDF Thumbnail Sidebar

private struct PDFThumbnailSidebar: View {
    let pdfDocument: PDFDocument
    let currentPageIndex: Int
    let onSelectPage: (Int) -> Void

    var body: some View {
        ScrollViewReader { proxy in
            ScrollView {
                LazyVStack(spacing: 12) {
                    ForEach(0..<pdfDocument.pageCount, id: \.self) { idx in
                        PDFPageThumbnailItem(
                            pdfDocument: pdfDocument,
                            pageIndex: idx,
                            isSelected: idx == currentPageIndex,
                            onSelect: { onSelectPage(idx) }
                        )
                        .id(idx)
                    }
                }
                .padding(12)
            }
            .onChange(of: currentPageIndex) { _, newIdx in
                withAnimation(.easeOut(duration: 0.16)) {
                    proxy.scrollTo(newIdx, anchor: .center)
                }
            }
        }
    }
}

private struct PDFPageThumbnailItem: View {
    let pdfDocument: PDFDocument
    let pageIndex: Int
    let isSelected: Bool
    let onSelect: () -> Void

    @State private var thumbnail: NSImage?

    var body: some View {
        Button(action: onSelect) {
            VStack(spacing: 6) {
                ZStack {
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .fill(Color.white.opacity(0.95))

                    if let thumbnail {
                        Image(nsImage: thumbnail)
                            .resizable()
                            .scaledToFit()
                            .clipShape(RoundedRectangle(cornerRadius: 5, style: .continuous))
                    } else {
                        ProgressView()
                            .controlSize(.small)
                    }
                }
                .frame(width: 118, height: 152)
                .overlay(
                    RoundedRectangle(cornerRadius: 6, style: .continuous)
                        .strokeBorder(
                            isSelected ? BomcadTheme.accent : BomcadTheme.hairlineStrong,
                            lineWidth: isSelected ? 2.5 : 1
                        )
                )
                .shadow(color: Color.black.opacity(0.28), radius: 5, x: 0, y: 2)

                Text("\(pageIndex + 1)")
                    .font(BomcadTheme.mono(11, weight: isSelected ? .bold : .medium))
                    .monospacedDigit()
                    .foregroundStyle(isSelected ? BomcadTheme.accent : BomcadTheme.textTertiary)
            }
            .frame(maxWidth: .infinity)
        }
        .buttonStyle(.plain)
        .onAppear {
            if thumbnail == nil, let page = pdfDocument.page(at: pageIndex) {
                thumbnail = page.thumbnail(of: CGSize(width: 236, height: 304), for: .cropBox)
            }
        }
    }
}
