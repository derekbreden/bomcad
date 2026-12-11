import AppKit
import SwiftUI

// MARK: - Shared Local Image Loader (WebP / PNG / JPEG)

@MainActor
internal enum BomcadLocalImageCache {
    private static let cache: NSCache<NSString, NSImage> = {
        let c = NSCache<NSString, NSImage>()
        c.countLimit = 160
        return c
    }()

    static func image(at path: String?, rootPath: String = "") -> NSImage? {
        guard let rawPath = path?.trimmingCharacters(in: .whitespacesAndNewlines), !rawPath.isEmpty else { return nil }
        let resolved: String
        if rawPath.hasPrefix("file://"), let url = URL(string: rawPath) {
            resolved = url.path
        } else if rawPath.hasPrefix("/") {
            resolved = rawPath
        } else if !rootPath.isEmpty {
            resolved = URL(fileURLWithPath: rootPath, isDirectory: true)
                .appendingPathComponent(rawPath)
                .standardizedFileURL
                .path
        } else {
            resolved = rawPath
        }
        let key = resolved as NSString
        if let cached = cache.object(forKey: key) {
            return cached
        }
        guard FileManager.default.fileExists(atPath: resolved),
              let loaded = NSImage(contentsOfFile: resolved) else {
            return nil
        }
        cache.setObject(loaded, forKey: key)
        return loaded
    }
}

// MARK: - Changes Place View

public struct ChangesView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?
    public var initialChangeId: String?

    @State private var selectedChangeId: String?
    @State private var selectedViewIndex: Int = 0
    @State private var compareMode: CompareMode = .curtain
    @State private var curtainPosition: CGFloat = 0.5
    @State private var flipShowAfter: Bool = true
    @State private var showMarks: Bool = true
    @State private var hoveredMarkId: String?
    @State private var searchText: String = ""

    public enum CompareMode: String, CaseIterable, Identifiable {
        case curtain = "Curtain Wipe"
        case sideBySide = "Side by Side"
        case flip = "Flip"

        public var id: String { rawValue }

        var systemImage: String {
            switch self {
            case .curtain: return "slider.horizontal.below.rectangle"
            case .sideBySide: return "rectangle.split.2x1"
            case .flip: return "rectangle.on.rectangle.angled"
            }
        }
    }

    public init(store: AppStore? = nil, initialChangeId: String? = nil) {
        self.injectedStore = store
        self.initialChangeId = initialChangeId
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("ChangesView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var filteredChanges: [ChangeEntry] {
        let q = searchText.trimmingCharacters(in: .whitespacesAndNewlines).lowercased()
        guard !q.isEmpty else { return store.changes }
        return store.changes.filter { entry in
            entry.title.lowercased().contains(q)
                || entry.lede.lowercased().contains(q)
                || entry.displayDate.lowercased().contains(q)
                || entry.id.lowercased().contains(q)
                || entry.commits.contains(where: { $0.lowercased().contains(q) })
                || entry.bodyMarkdown.lowercased().contains(q)
        }
    }

    private var activeEntry: ChangeEntry? {
        if let id = selectedChangeId,
           let match = store.changes.first(where: { $0.id == id }) {
            return match
        }
        return filteredChanges.first ?? store.changes.first
    }

    private var activeView: ChangeView? {
        guard let entry = activeEntry, !entry.views.isEmpty else { return nil }
        let safeIndex = min(max(0, selectedViewIndex), entry.views.count - 1)
        return entry.views[safeIndex]
    }

    public var body: some View {
        HStack(spacing: 0) {
            timelineSidebar
                .frame(width: 340)
                .background(BomcadTheme.sidebarBg)

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(width: 1)

            detailPane
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .background(BomcadTheme.windowBg)
        }
        .background(BomcadTheme.windowBg)
        .onAppear {
            syncInitialSelection()
        }
        .onChange(of: initialChangeId) { _, newId in
            if let newId, !newId.isEmpty {
                selectedChangeId = newId
                selectedViewIndex = 0
                curtainPosition = 0.5
                flipShowAfter = true
            }
        }
        .onChange(of: store.activeTabId) { _, _ in
            syncInitialSelection()
        }
        .onChange(of: store.changes.map(\.id)) { _, _ in
            syncInitialSelection()
        }
        .focusable()
        .focusEffectDisabled()
        .onKeyPress(.leftArrow) {
            guard compareMode == .flip else { return .ignored }
            withAnimation(.easeOut(duration: 0.12)) { flipShowAfter = false }
            return .handled
        }
        .onKeyPress(.rightArrow) {
            guard compareMode == .flip else { return .ignored }
            withAnimation(.easeOut(duration: 0.12)) { flipShowAfter = true }
            return .handled
        }
        .onKeyPress(.space) {
            guard compareMode == .flip else { return .ignored }
            withAnimation(.easeOut(duration: 0.12)) { flipShowAfter.toggle() }
            return .handled
        }
    }

    private func syncInitialSelection() {
        if let initialChangeId, !initialChangeId.isEmpty {
            selectedChangeId = initialChangeId
        } else if case .change(let tabChangeId) = store.activeTab?.kind, !tabChangeId.isEmpty {
            selectedChangeId = tabChangeId
            selectedViewIndex = 0
            curtainPosition = 0.5
            flipShowAfter = true
        } else if selectedChangeId == nil || !store.changes.contains(where: { $0.id == selectedChangeId }) {
            selectedChangeId = store.changes.first?.id
        }
    }

    // MARK: - Left Timeline Sidebar

    private var timelineSidebar: some View {
        VStack(spacing: 0) {
            VStack(alignment: .leading, spacing: 10) {
                HStack(alignment: .firstTextBaseline, spacing: 8) {
                    Text("Changes")
                        .font(BomcadTheme.display(18, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)

                    MonospaceBadge("\(store.changes.count)", tint: BomcadTheme.textSecondary)

                    Spacer()
                }

                Text("Each change, before and after")
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.textTertiary)

                HStack(spacing: 8) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 12, weight: .medium))
                        .foregroundStyle(BomcadTheme.textTertiary)

                    TextField("Filter changes, dates, SHAs…", text: $searchText)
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
                .padding(.vertical, 7)
                .background(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.windowBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            }
            .padding(16)

            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            if filteredChanges.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "arrow.left.arrow.right.square")
                        .font(.system(size: 26))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text(store.changes.isEmpty ? "No changes recorded" : "No matching changes")
                        .font(BomcadTheme.body(13, weight: .medium))
                        .foregroundStyle(BomcadTheme.textSecondary)
                    if !searchText.isEmpty {
                        Button("Clear Filter") { searchText = "" }
                            .buttonStyle(GlassChipButtonStyle(compact: true))
                    }
                }
                .frame(maxWidth: .infinity, maxHeight: .infinity)
                .padding(24)
            } else {
                ScrollView {
                    LazyVStack(spacing: 8) {
                        ForEach(filteredChanges) { entry in
                            ChangeTimelineCard(
                                entry: entry,
                                rootPath: store.overview.rootPath,
                                isSelected: activeEntry?.id == entry.id
                            ) {
                                withAnimation(.easeOut(duration: 0.14)) {
                                    selectedChangeId = entry.id
                                    selectedViewIndex = 0
                                    curtainPosition = 0.5
                                    flipShowAfter = true
                                    hoveredMarkId = nil
                                }
                            }
                        }
                    }
                    .padding(12)
                }
            }
        }
    }

    // MARK: - Right Detail Pane

    @ViewBuilder
    private var detailPane: some View {
        if let entry = activeEntry {
            ScrollView {
                VStack(alignment: .leading, spacing: 20) {
                    detailHeader(for: entry)

                    if let view = activeView {
                        comparisonControlsBar(entry: entry, view: view)
                        comparisonStage(view: view)
                        viewCaptionAndMarks(view: view)
                    } else {
                        noViewsCard
                    }

                    if !entry.bodyMarkdown.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                        markdownSection(entry.bodyMarkdown)
                    }
                }
                .padding(28)
                .frame(maxWidth: 1120, alignment: .leading)
                .frame(maxWidth: .infinity, alignment: .center)
            }
        } else {
            emptyState
        }
    }

    private func detailHeader(for entry: ChangeEntry) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .center, spacing: 8) {
                if !entry.displayDate.isEmpty {
                    HStack(spacing: 5) {
                        Image(systemName: "calendar")
                            .font(.system(size: 11))
                        Text(entry.displayDate)
                            .font(BomcadTheme.mono(11.5, weight: .medium))
                            .monospacedDigit()
                    }
                    .foregroundStyle(BomcadTheme.textSecondary)
                }

                ForEach(entry.commits, id: \.self) { sha in
                    let shortSha = String(sha.prefix(7))
                    Button {
                        ExternalAppLauncher.copyToPasteboard(sha)
                        store.showToast("Copied commit \(shortSha)")
                    } label: {
                        HStack(spacing: 4) {
                            Image(systemName: "number")
                                .font(.system(size: 9.5, weight: .bold))
                            Text(shortSha)
                                .font(BomcadTheme.mono(11, weight: .medium))
                                .monospacedDigit()
                        }
                        .foregroundStyle(BomcadTheme.linkBlue)
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3)
                        .background(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .fill(BomcadTheme.linkBlue.opacity(0.12))
                        )
                        .overlay(
                            RoundedRectangle(cornerRadius: 5, style: .continuous)
                                .strokeBorder(BomcadTheme.linkBlue.opacity(0.28), lineWidth: 1)
                        )
                    }
                    .buttonStyle(.plain)
                    .help("Copy commit SHA \(sha)")
                }

                Spacer()

                if let modelPath = entry.modelPath, !modelPath.isEmpty {
                    Button {
                        openModelIn3D(modelPath: modelPath)
                    } label: {
                        Label("Open in 3D", systemImage: "cube.transparent")
                    }
                    .buttonStyle(OrangePrimaryButtonStyle())
                }
            }

            Text(entry.title)
                .font(BomcadTheme.display(25, weight: .bold))
                .foregroundStyle(BomcadTheme.textPrimary)
                .textSelection(.enabled)

            if !entry.lede.isEmpty {
                Text(entry.lede)
                    .font(BomcadTheme.body(14.5))
                    .foregroundStyle(BomcadTheme.textSecondary)
                    .lineSpacing(3)
                    .textSelection(.enabled)
            }
        }
    }

    private func comparisonControlsBar(entry: ChangeEntry, view: ChangeView) -> some View {
        HStack(spacing: 12) {
            if entry.views.count > 1 {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 6) {
                        ForEach(Array(entry.views.enumerated()), id: \.element.id) { idx, v in
                            let label = v.name.isEmpty ? "View \(idx + 1)" : v.name
                            Button {
                                withAnimation(.easeOut(duration: 0.14)) {
                                    selectedViewIndex = idx
                                    hoveredMarkId = nil
                                }
                            } label: {
                                Text(label)
                            }
                            .buttonStyle(GlassChipButtonStyle(isSelected: selectedViewIndex == idx, compact: true))
                        }
                    }
                }
            }

            Spacer(minLength: 8)

            if !view.marks.isEmpty {
                Button {
                    withAnimation(.easeOut(duration: 0.14)) {
                        showMarks.toggle()
                    }
                } label: {
                    HStack(spacing: 5) {
                        Image(systemName: showMarks ? "scope" : "circle.dashed")
                        Text("Marks (\(view.marks.count))")
                            .monospacedDigit()
                    }
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: showMarks, accentTint: BomcadTheme.accent, compact: true))
            }

            HStack(spacing: 4) {
                ForEach(CompareMode.allCases) { mode in
                    Button {
                        withAnimation(.easeOut(duration: 0.14)) {
                            compareMode = mode
                        }
                    } label: {
                        HStack(spacing: 5) {
                            Image(systemName: mode.systemImage)
                                .font(.system(size: 11.5))
                            Text(mode.rawValue)
                        }
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: compareMode == mode, compact: true))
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
    }

    @ViewBuilder
    private func comparisonStage(view: ChangeView) -> some View {
        let beforeImg = BomcadLocalImageCache.image(at: view.beforePath, rootPath: store.overview.rootPath)
        let afterImg = BomcadLocalImageCache.image(at: view.afterPath, rootPath: store.overview.rootPath)
        let aspect = resolveAspectRatio(view: view, before: beforeImg, after: afterImg)

        Group {
            switch compareMode {
            case .curtain:
                CurtainWipeView(
                    beforeImage: beforeImg,
                    afterImage: afterImg,
                    aspectRatio: aspect,
                    view: view,
                    splitPosition: $curtainPosition,
                    showMarks: showMarks,
                    hoveredMarkId: $hoveredMarkId
                )
            case .sideBySide:
                SideBySideCompareView(
                    beforeImage: beforeImg,
                    afterImage: afterImg,
                    aspectRatio: aspect,
                    view: view,
                    showMarks: showMarks,
                    hoveredMarkId: $hoveredMarkId
                )
            case .flip:
                FlipCompareView(
                    beforeImage: beforeImg,
                    afterImage: afterImg,
                    aspectRatio: aspect,
                    view: view,
                    showAfter: $flipShowAfter,
                    showMarks: showMarks,
                    hoveredMarkId: $hoveredMarkId
                )
            }
        }
    }

    @ViewBuilder
    private func viewCaptionAndMarks(view: ChangeView) -> some View {
        let hasCaption = !view.caption.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        let labeledMarks = view.marks.enumerated().filter { !$0.element.label.isEmpty }

        if hasCaption || !labeledMarks.isEmpty {
            VStack(alignment: .leading, spacing: 10) {
                if hasCaption {
                    Text(view.caption)
                        .font(BomcadTheme.body(13))
                        .foregroundStyle(BomcadTheme.textSecondary)
                        .lineSpacing(3)
                        .textSelection(.enabled)
                }

                if !labeledMarks.isEmpty {
                    ChangeMarkFlowLayout(spacing: 8) {
                        ForEach(labeledMarks, id: \.element.id) { idx, mark in
                            let isHighlighted = hoveredMarkId == mark.id
                            HStack(spacing: 6) {
                                Text("\(idx + 1)")
                                    .font(BomcadTheme.mono(10.5, weight: .bold))
                                    .monospacedDigit()
                                    .foregroundStyle(BomcadTheme.accentInk)
                                    .frame(width: 18, height: 18)
                                    .background(Circle().fill(BomcadTheme.accent))

                                Text(mark.label)
                                    .font(BomcadTheme.body(12, weight: .medium))
                                    .foregroundStyle(BomcadTheme.textPrimary)
                            }
                            .padding(.horizontal, 9)
                            .padding(.vertical, 5)
                            .background(
                                RoundedRectangle(cornerRadius: 7, style: .continuous)
                                    .fill(isHighlighted ? BomcadTheme.accent.opacity(0.22) : BomcadTheme.cardBg)
                            )
                            .overlay(
                                RoundedRectangle(cornerRadius: 7, style: .continuous)
                                    .strokeBorder(
                                        isHighlighted ? BomcadTheme.accent : BomcadTheme.hairline,
                                        lineWidth: 1
                                    )
                            )
                            .onHover { hovering in
                                hoveredMarkId = hovering ? mark.id : nil
                            }
                        }
                    }
                }
            }
            .padding(14)
            .frame(maxWidth: .infinity, alignment: .leading)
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

    private var noViewsCard: some View {
        HStack(spacing: 12) {
            Image(systemName: "photo.on.rectangle.angled")
                .font(.system(size: 20))
                .foregroundStyle(BomcadTheme.textTertiary)
            VStack(alignment: .leading, spacing: 3) {
                Text("No before/after renders attached")
                    .font(BomcadTheme.body(13, weight: .medium))
                    .foregroundStyle(BomcadTheme.textPrimary)
                Text("This change note contains engineering prose without comparison view pairs.")
                    .font(BomcadTheme.body(12))
                    .foregroundStyle(BomcadTheme.textSecondary)
            }
        }
        .padding(16)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.cardBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private func markdownSection(_ markdown: String) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            Text("ENGINEERING NOTES")
                .font(BomcadTheme.mono(10.5, weight: .semibold))
                .foregroundStyle(BomcadTheme.textTertiary)
                .tracking(0.8)

            SimpleMarkdownBodyView(markdown: markdown)
        }
        .padding(20)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .fill(BomcadTheme.sidebarBg)
        )
        .overlay(
            RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }

    private var emptyState: some View {
        VStack(spacing: 14) {
            Image(systemName: "arrow.left.arrow.right.square")
                .font(.system(size: 38, weight: .light))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text("No Design Changes Yet")
                .font(BomcadTheme.display(20, weight: .semibold))
                .foregroundStyle(BomcadTheme.textPrimary)
            Text("Add change folders with entry.md and views.json under changes/ to inspect visual before-and-after diffs here.")
                .font(BomcadTheme.body(13))
                .foregroundStyle(BomcadTheme.textSecondary)
                .multilineTextAlignment(.center)
                .frame(maxWidth: 420)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .padding(40)
    }

    // MARK: - Helpers

    private func resolveAspectRatio(view: ChangeView, before: NSImage?, after: NSImage?) -> CGFloat {
        if view.width > 0 && view.height > 0 {
            return CGFloat(view.width) / CGFloat(view.height)
        }
        if let size = after?.size ?? before?.size, size.width > 0, size.height > 0 {
            return size.width / size.height
        }
        return 16.0 / 10.0
    }

    private func openModelIn3D(modelPath: String) {
        let normalized = modelPath.lowercased()
        let filename = (modelPath as NSString).lastPathComponent.lowercased()

        if let model = store.overview.modelsList.first(where: {
            $0.key.lowercased() == normalized
                || $0.path.lowercased() == normalized
                || $0.path.lowercased().hasSuffix("/\(filename)")
                || ($0.path as NSString).lastPathComponent.lowercased() == filename
        }) {
            store.openPartTab(materialId: model.materialId ?? "", modelKey: model.key)
            return
        }

        if let mat = store.parts.first(where: { mat in
            mat.primaryModelKey?.lowercased() == normalized
                || mat.models.contains(where: {
                    $0.file.lowercased() == normalized
                        || ($0.file as NSString).lastPathComponent.lowercased() == filename
                })
        }) {
            store.openPartTab(materialId: mat.id, modelKey: mat.primaryModelKey ?? modelPath)
            return
        }

        store.openPartTab(materialId: "", modelKey: modelPath)
    }
}

// MARK: - Timeline Sidebar Card

private struct ChangeTimelineCard: View {
    let entry: ChangeEntry
    let rootPath: String
    let isSelected: Bool
    let onSelect: () -> Void

    @State private var isHovering = false

    var body: some View {
        Button(action: onSelect) {
            VStack(alignment: .leading, spacing: 10) {
                if let firstView = entry.views.first {
                    HStack(spacing: 4) {
                        thumbnailTile(path: firstView.beforePath, tag: "BEFORE")
                        thumbnailTile(path: firstView.afterPath, tag: "AFTER")
                    }
                    .frame(height: 82)
                }

                VStack(alignment: .leading, spacing: 4) {
                    HStack(spacing: 6) {
                        if !entry.displayDate.isEmpty {
                            Text(entry.displayDate)
                                .font(BomcadTheme.mono(10.5, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textTertiary)
                        }
                        Spacer()
                        if entry.views.count > 1 {
                            Text("\(entry.views.count) views")
                                .font(BomcadTheme.mono(10, weight: .medium))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textSecondary)
                        }
                    }

                    Text(entry.title)
                        .font(BomcadTheme.body(13.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(2)
                        .multilineTextAlignment(.leading)

                    if !entry.lede.isEmpty {
                        Text(entry.lede)
                            .font(BomcadTheme.body(11.5))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(2)
                            .multilineTextAlignment(.leading)
                    }
                }
            }
            .padding(11)
            .frame(maxWidth: .infinity, alignment: .leading)
            .background(
                RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                    .fill(isSelected ? BomcadTheme.cardBg : (isHovering ? BomcadTheme.cardBg.opacity(0.65) : BomcadTheme.windowBg.opacity(0.55)))
            )
            .overlay(
                RoundedRectangle(cornerRadius: BomcadTheme.cardRadius, style: .continuous)
                    .strokeBorder(
                        isSelected ? BomcadTheme.accent.opacity(0.75) : (isHovering ? BomcadTheme.hairlineStrong : BomcadTheme.hairline),
                        lineWidth: isSelected ? 1.5 : 1
                    )
            )
        }
        .buttonStyle(.plain)
        .onHover { isHovering = $0 }
    }

    private func thumbnailTile(path: String, tag: String) -> some View {
        ZStack(alignment: .bottomLeading) {
            if let img = BomcadLocalImageCache.image(at: path, rootPath: rootPath) {
                Image(nsImage: img)
                    .resizable()
                    .scaledToFill()
                    .frame(maxWidth: .infinity, maxHeight: .infinity)
                    .clipped()
            } else {
                Rectangle()
                    .fill(BomcadTheme.tabBarWell)
                    .overlay {
                        Image(systemName: "photo")
                            .font(.system(size: 14))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
            }

            Text(tag)
                .font(BomcadTheme.mono(8.5, weight: .bold))
                .foregroundStyle(BomcadTheme.textPrimary)
                .padding(.horizontal, 5)
                .padding(.vertical, 2)
                .background(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .fill(Color.black.opacity(0.65))
                )
                .padding(4)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .clipShape(RoundedRectangle(cornerRadius: 6, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 6, style: .continuous)
                .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
        )
    }
}

// MARK: - Curtain Wipe Interactive Comparison

private struct CurtainWipeView: View {
    let beforeImage: NSImage?
    let afterImage: NSImage?
    let aspectRatio: CGFloat
    let view: ChangeView
    @Binding var splitPosition: CGFloat
    let showMarks: Bool
    @Binding var hoveredMarkId: String?

    @State private var isDragging = false

    var body: some View {
        GeometryReader { geo in
            let w = max(1, geo.size.width)
            let h = max(1, geo.size.height)
            let dividerX = w * splitPosition

            ZStack {
                stageImage(afterImage, placeholder: "After image unavailable")
                    .frame(width: w, height: h)

                stageImage(beforeImage, placeholder: "Before image unavailable")
                    .frame(width: w, height: h)
                    .mask(alignment: .leading) {
                        Rectangle()
                            .frame(width: max(0, dividerX), height: h)
                    }

                if showMarks && !view.marks.isEmpty {
                    ChangeMarksOverlay(
                        marks: view.marks,
                        sourceWidth: view.width,
                        sourceHeight: view.height,
                        containerSize: geo.size,
                        hoveredMarkId: $hoveredMarkId
                    )
                }

                // Vertical curtain divider line & handle
                ZStack {
                    Rectangle()
                        .fill(Color.white.opacity(0.92))
                        .frame(width: 2, height: h)
                        .shadow(color: .black.opacity(0.55), radius: 4, x: 0, y: 0)

                    HStack(spacing: 3) {
                        Image(systemName: "chevron.left")
                        Image(systemName: "chevron.right")
                    }
                    .font(.system(size: 10.5, weight: .bold))
                    .foregroundStyle(isDragging ? BomcadTheme.accentInk : BomcadTheme.textPrimary)
                    .frame(width: 34, height: 34)
                    .background(
                        Circle()
                            .fill(isDragging ? BomcadTheme.accent : BomcadTheme.windowBg.opacity(0.92))
                    )
                    .overlay(
                        Circle()
                            .strokeBorder(isDragging ? Color.white : BomcadTheme.accent, lineWidth: 2)
                    )
                    .shadow(color: .black.opacity(0.45), radius: 8, x: 0, y: 2)
                }
                .position(x: dividerX, y: h / 2)

                // Corner BEFORE / AFTER tags
                VStack {
                    HStack {
                        cornerTag("BEFORE", tint: BomcadTheme.textSecondary)
                        Spacer()
                        cornerTag("AFTER", tint: BomcadTheme.accent)
                    }
                    Spacer()
                }
                .padding(12)
                .allowsHitTesting(false)
            }
            .contentShape(Rectangle())
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        isDragging = true
                        let clamped = min(max(value.location.x / w, 0.02), 0.98)
                        splitPosition = clamped
                    }
                    .onEnded { _ in
                        isDragging = false
                    }
            )
        }
        .aspectRatio(aspectRatio, contentMode: .fit)
        .frame(maxHeight: 560)
        .frame(maxWidth: .infinity)
        .background(BomcadTheme.tabBarWell)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
        )
    }
}

// MARK: - Side by Side Comparison

private struct SideBySideCompareView: View {
    let beforeImage: NSImage?
    let afterImage: NSImage?
    let aspectRatio: CGFloat
    let view: ChangeView
    let showMarks: Bool
    @Binding var hoveredMarkId: String?

    var body: some View {
        HStack(spacing: 14) {
            panel(image: beforeImage, label: "BEFORE", tint: BomcadTheme.textSecondary, fallback: "Before image unavailable")
            panel(image: afterImage, label: "AFTER", tint: BomcadTheme.accent, fallback: "After image unavailable")
        }
    }

    private func panel(image: NSImage?, label: String, tint: Color, fallback: String) -> some View {
        GeometryReader { geo in
            ZStack(alignment: .topLeading) {
                stageImage(image, placeholder: fallback)
                    .frame(width: geo.size.width, height: geo.size.height)

                if showMarks && !view.marks.isEmpty {
                    ChangeMarksOverlay(
                        marks: view.marks,
                        sourceWidth: view.width,
                        sourceHeight: view.height,
                        containerSize: geo.size,
                        hoveredMarkId: $hoveredMarkId
                    )
                }

                cornerTag(label, tint: tint)
                    .padding(10)
                    .allowsHitTesting(false)
            }
        }
        .aspectRatio(aspectRatio, contentMode: .fit)
        .frame(maxHeight: 460)
        .frame(maxWidth: .infinity)
        .background(BomcadTheme.tabBarWell)
        .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
        )
    }
}

// MARK: - Flip Comparison

private struct FlipCompareView: View {
    let beforeImage: NSImage?
    let afterImage: NSImage?
    let aspectRatio: CGFloat
    let view: ChangeView
    @Binding var showAfter: Bool
    let showMarks: Bool
    @Binding var hoveredMarkId: String?

    var body: some View {
        VStack(spacing: 10) {
            GeometryReader { geo in
                ZStack {
                    stageImage(
                        showAfter ? afterImage : beforeImage,
                        placeholder: showAfter ? "After image unavailable" : "Before image unavailable"
                    )
                    .frame(width: geo.size.width, height: geo.size.height)

                    if showMarks && !view.marks.isEmpty {
                        ChangeMarksOverlay(
                            marks: view.marks,
                            sourceWidth: view.width,
                            sourceHeight: view.height,
                            containerSize: geo.size,
                            hoveredMarkId: $hoveredMarkId
                        )
                    }

                    VStack {
                        HStack {
                            cornerTag(showAfter ? "AFTER" : "BEFORE", tint: showAfter ? BomcadTheme.accent : BomcadTheme.textSecondary)
                            Spacer()
                            Text("Click image or press ← / → to flip")
                                .font(BomcadTheme.mono(10.5, weight: .medium))
                                .foregroundStyle(BomcadTheme.textSecondary)
                                .frostedHUD(cornerRadius: 7, paddingHorizontal: 9, paddingVertical: 4)
                        }
                        Spacer()
                    }
                    .padding(12)
                    .allowsHitTesting(false)
                }
                .contentShape(Rectangle())
                .onTapGesture {
                    showAfter.toggle()
                }
            }
            .aspectRatio(aspectRatio, contentMode: .fit)
            .frame(maxHeight: 540)
            .frame(maxWidth: .infinity)
            .background(BomcadTheme.tabBarWell)
            .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 12, style: .continuous)
                    .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
            )

            HStack(spacing: 8) {
                Button {
                    showAfter = false
                } label: {
                    Label("Before (←)", systemImage: "arrow.left")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: !showAfter, compact: true))

                Button {
                    showAfter = true
                } label: {
                    Label("After (→)", systemImage: "arrow.right")
                }
                .buttonStyle(GlassChipButtonStyle(isSelected: showAfter, accentTint: BomcadTheme.accent, compact: true))
            }
        }
    }
}

// MARK: - Mark Circles & Callout Pills Overlay

private struct ChangeMarksOverlay: View {
    let marks: [ChangeMark]
    let sourceWidth: Int
    let sourceHeight: Int
    let containerSize: CGSize
    @Binding var hoveredMarkId: String?

    var body: some View {
        ZStack(alignment: .topLeading) {
            ForEach(Array(marks.enumerated()), id: \.element.id) { idx, mark in
                let geom = normalizedGeometry(for: mark)
                let cx = geom.nx * containerSize.width
                let cy = geom.ny * containerSize.height
                let diameter = max(24, min(140, geom.nr * min(containerSize.width, containerSize.height) * 2.0))
                let isHighlighted = hoveredMarkId == mark.id

                ZStack {
                    Circle()
                        .fill(BomcadTheme.accent.opacity(isHighlighted ? 0.22 : 0.08))
                        .frame(width: diameter, height: diameter)
                    Circle()
                        .strokeBorder(
                            isHighlighted ? Color.white : BomcadTheme.accent,
                            lineWidth: isHighlighted ? 2.5 : 2
                        )
                        .frame(width: diameter, height: diameter)
                        .shadow(color: .black.opacity(0.6), radius: 4, x: 0, y: 1)

                    if !mark.label.isEmpty {
                        HStack(spacing: 4) {
                            Text("\(idx + 1)")
                                .font(BomcadTheme.mono(9.5, weight: .bold))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.accentInk)
                                .frame(width: 15, height: 15)
                                .background(Circle().fill(BomcadTheme.accent))
                            Text(mark.label)
                                .font(BomcadTheme.body(11, weight: .semibold))
                                .foregroundStyle(BomcadTheme.textPrimary)
                                .lineLimit(1)
                        }
                        .padding(.horizontal, 7)
                        .padding(.vertical, 3.5)
                        .background(
                            Capsule(style: .continuous)
                                .fill(Color(hex: 0x0D1317, opacity: 0.88))
                        )
                        .overlay(
                            Capsule(style: .continuous)
                                .strokeBorder(BomcadTheme.accent.opacity(0.75), lineWidth: 1)
                        )
                        .shadow(color: .black.opacity(0.45), radius: 5, x: 0, y: 2)
                        .offset(y: (diameter / 2) + 14)
                    }
                }
                .position(x: cx, y: cy)
                .onHover { hovering in
                    hoveredMarkId = hovering ? mark.id : nil
                }
            }
        }
    }

    private func normalizedGeometry(for mark: ChangeMark) -> (nx: CGFloat, ny: CGFloat, nr: CGFloat) {
        if mark.x <= 1.0 && mark.y <= 1.0 {
            let rawR = mark.r ?? 0.045
            let nr = rawR > 1.0 && sourceWidth > 0
                ? rawR / Double(min(sourceWidth, max(1, sourceHeight)))
                : rawR
            return (CGFloat(mark.x), CGFloat(mark.y), CGFloat(nr))
        }
        if sourceWidth > 0 && sourceHeight > 0 {
            let nx = mark.x / Double(sourceWidth)
            let ny = mark.y / Double(sourceHeight)
            let rawR = mark.r ?? (Double(min(sourceWidth, sourceHeight)) * 0.045)
            let nr = rawR <= 1.0 ? rawR : rawR / Double(min(sourceWidth, sourceHeight))
            return (CGFloat(nx), CGFloat(ny), CGFloat(nr))
        }
        return (CGFloat(mark.x / 100.0), CGFloat(mark.y / 100.0), CGFloat((mark.r ?? 4.5) / 100.0))
    }
}

// MARK: - Stage Helpers

@MainActor
@ViewBuilder
private func stageImage(_ image: NSImage?, placeholder: String) -> some View {
    if let image {
        Image(nsImage: image)
            .resizable()
            .scaledToFit()
    } else {
        VStack(spacing: 8) {
            Image(systemName: "photo")
                .font(.system(size: 28, weight: .light))
                .foregroundStyle(BomcadTheme.textTertiary)
            Text(placeholder)
                .font(BomcadTheme.body(12))
                .foregroundStyle(BomcadTheme.textTertiary)
        }
        .frame(maxWidth: .infinity, maxHeight: .infinity)
        .background(BomcadTheme.stageOuter.opacity(0.25))
    }
}

@MainActor
private func cornerTag(_ title: String, tint: Color) -> some View {
    HStack(spacing: 5) {
        Circle()
            .fill(tint)
            .frame(width: 6, height: 6)
        Text(title)
            .font(BomcadTheme.mono(10.5, weight: .semibold))
            .foregroundStyle(BomcadTheme.textPrimary)
    }
    .frostedHUD(cornerRadius: 7, paddingHorizontal: 9, paddingVertical: 4.5)
}

// MARK: - Lightweight Markdown Renderer

private struct SimpleMarkdownBodyView: View {
    let markdown: String

    private enum Block: Identifiable {
        case heading(level: Int, text: String, idx: Int)
        case bullet(text: String, idx: Int)
        case quote(text: String, idx: Int)
        case code(text: String, idx: Int)
        case paragraph(text: String, idx: Int)

        var id: Int {
            switch self {
            case .heading(_, _, let idx),
                 .bullet(_, let idx),
                 .quote(_, let idx),
                 .code(_, let idx),
                 .paragraph(_, let idx):
                return idx
            }
        }
    }

    private var blocks: [Block] {
        var result: [Block] = []
        let lines = markdown.replacingOccurrences(of: "\r\n", with: "\n").components(separatedBy: "\n")
        var i = 0
        var blockIdx = 0

        while i < lines.count {
            let raw = lines[i]
            let trimmed = raw.trimmingCharacters(in: .whitespaces)
            if trimmed.isEmpty {
                i += 1
                continue
            }

            if trimmed.hasPrefix("```") {
                var codeLines: [String] = []
                i += 1
                while i < lines.count && !lines[i].trimmingCharacters(in: .whitespaces).hasPrefix("```") {
                    codeLines.append(lines[i])
                    i += 1
                }
                i += 1
                result.append(.code(text: codeLines.joined(separator: "\n"), idx: blockIdx))
                blockIdx += 1
                continue
            }

            if trimmed.hasPrefix("### ") {
                result.append(.heading(level: 3, text: String(trimmed.dropFirst(4)), idx: blockIdx))
                blockIdx += 1
                i += 1
                continue
            }
            if trimmed.hasPrefix("## ") {
                result.append(.heading(level: 2, text: String(trimmed.dropFirst(3)), idx: blockIdx))
                blockIdx += 1
                i += 1
                continue
            }
            if trimmed.hasPrefix("# ") {
                result.append(.heading(level: 1, text: String(trimmed.dropFirst(2)), idx: blockIdx))
                blockIdx += 1
                i += 1
                continue
            }

            if trimmed.hasPrefix("- ") || trimmed.hasPrefix("* ") {
                result.append(.bullet(text: String(trimmed.dropFirst(2)), idx: blockIdx))
                blockIdx += 1
                i += 1
                continue
            }

            if trimmed.hasPrefix("> ") {
                result.append(.quote(text: String(trimmed.dropFirst(2)), idx: blockIdx))
                blockIdx += 1
                i += 1
                continue
            }

            var paraLines = [trimmed]
            i += 1
            while i < lines.count {
                let next = lines[i].trimmingCharacters(in: .whitespaces)
                if next.isEmpty || next.hasPrefix("#") || next.hasPrefix("- ") || next.hasPrefix("* ") || next.hasPrefix("> ") || next.hasPrefix("```") {
                    break
                }
                paraLines.append(next)
                i += 1
            }
            result.append(.paragraph(text: paraLines.joined(separator: " "), idx: blockIdx))
            blockIdx += 1
        }
        return result
    }

    var body: some View {
        VStack(alignment: .leading, spacing: 10) {
            ForEach(blocks) { block in
                switch block {
                case .heading(let level, let text, _):
                    Text(inlineAttributed(text))
                        .font(BomcadTheme.display(level == 1 ? 19 : (level == 2 ? 16 : 14), weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .padding(.top, 4)
                        .textSelection(.enabled)
                case .bullet(let text, _):
                    HStack(alignment: .top, spacing: 8) {
                        Circle()
                            .fill(BomcadTheme.accent)
                            .frame(width: 5, height: 5)
                            .padding(.top, 6)
                        Text(inlineAttributed(text))
                            .font(BomcadTheme.body(13.5))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineSpacing(3)
                            .textSelection(.enabled)
                    }
                case .quote(let text, _):
                    HStack(spacing: 10) {
                        RoundedRectangle(cornerRadius: 1.5)
                            .fill(BomcadTheme.accent.opacity(0.75))
                            .frame(width: 3)
                        Text(inlineAttributed(text))
                            .font(BomcadTheme.body(13))
                            .italic()
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .textSelection(.enabled)
                    }
                    .padding(.vertical, 4)
                case .code(let text, _):
                    ScrollView(.horizontal, showsIndicators: false) {
                        Text(text)
                            .font(BomcadTheme.mono(12))
                            .foregroundStyle(BomcadTheme.textPrimary)
                            .textSelection(.enabled)
                            .padding(12)
                    }
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .background(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .fill(BomcadTheme.tabBarWell)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 8, style: .continuous)
                            .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                    )
                case .paragraph(let text, _):
                    Text(inlineAttributed(text))
                        .font(BomcadTheme.body(13.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                        .lineSpacing(4)
                        .textSelection(.enabled)
                }
            }
        }
    }

    private func inlineAttributed(_ raw: String) -> AttributedString {
        if let parsed = try? AttributedString(
            markdown: raw,
            options: AttributedString.MarkdownParsingOptions(interpretedSyntax: .inlineOnlyPreservingWhitespace)
        ) {
            return parsed
        }
        return AttributedString(raw)
    }
}

// MARK: - Reusable Wrapping Flow Layout

private struct ChangeMarkFlowLayout: Layout {
    var spacing: CGFloat = 8

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let maxWidth = proposal.width ?? .infinity
        var x: CGFloat = 0
        var y: CGFloat = 0
        var rowHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > 0 && x + size.width > maxWidth {
                x = 0
                y += rowHeight + spacing
                rowHeight = 0
            }
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
        return CGSize(width: min(maxWidth, x), height: y + rowHeight)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var x = bounds.minX
        var y = bounds.minY
        var rowHeight: CGFloat = 0

        for subview in subviews {
            let size = subview.sizeThatFits(.unspecified)
            if x > bounds.minX && x + size.width > bounds.maxX {
                x = bounds.minX
                y += rowHeight + spacing
                rowHeight = 0
            }
            subview.place(at: CGPoint(x: x, y: y), proposal: ProposedViewSize(size))
            x += size.width + spacing
            rowHeight = max(rowHeight, size.height)
        }
    }
}
