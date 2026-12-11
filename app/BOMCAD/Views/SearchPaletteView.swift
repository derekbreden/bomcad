import AppKit
import SwiftUI

// MARK: - Global Cmd+K Spotlight Search Palette

public struct SearchPaletteView: View {
    @Environment(AppStore.self) private var envStore: AppStore?
    private let injectedStore: AppStore?
    private var externalIsPresented: Binding<Bool>?

    @State private var query: String = ""
    @State private var selectedCategory: PaletteCategory = .all
    @State private var selectedIndex: Int = 0
    @FocusState private var isSearchFieldFocused: Bool

    public enum PaletteCategory: String, CaseIterable, Identifiable {
        case all = "All"
        case parts = "Parts"
        case locations = "Locations"
        case plates = "Plates"
        case guides = "Guides"
        case fits = "Fits"
        case changes = "Changes"

        public var id: String { rawValue }

        var apiCategoryValue: String? {
            switch self {
            case .all: return nil
            case .parts: return "material"
            case .locations: return "location"
            case .plates: return "plate"
            case .guides: return "guide"
            case .fits: return "fit"
            case .changes: return "change"
            }
        }

        func matches(_ hit: SearchHit) -> Bool {
            let t = hit.itemType.lowercased()
            let c = hit.category.lowercased()
            switch self {
            case .all: return true
            case .parts: return t == "material" || c.contains("part")
            case .locations: return t == "location" || c.contains("location")
            case .plates: return t == "plate" || c.contains("plate")
            case .guides: return t == "guide" || t == "drawing" || c.contains("guide") || c.contains("drawing")
            case .fits: return t == "fit" || c.contains("fit")
            case .changes: return t == "change" || c.contains("change")
            }
        }
    }

    private enum PaletteRow: Identifiable, Hashable {
        case hit(SearchHit)
        case place(BomcadPlace)

        var id: String {
            switch self {
            case .hit(let h): return "hit:\(h.id)"
            case .place(let p): return "place:\(p.id)"
            }
        }
    }

    public init(store: AppStore? = nil, isPresented: Binding<Bool>? = nil) {
        self.injectedStore = store
        self.externalIsPresented = isPresented
    }

    private var store: AppStore {
        guard let resolved = injectedStore ?? envStore else {
            preconditionFailure("SearchPaletteView requires AppStore in environment or initializer.")
        }
        return resolved
    }

    private var displayedRows: [PaletteRow] {
        let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty {
            return emptyQuerySuggestions()
        }
        return store.searchResponse.hits
            .filter { selectedCategory.matches($0) }
            .map { PaletteRow.hit($0) }
    }

    public var body: some View {
        // Floating 640px frosted glass Spotlight modal
        VStack(spacing: 0) {
            searchInputHeader
            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
            categoryChipBar
            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
            resultsList
            Rectangle().fill(BomcadTheme.hairline).frame(height: 1)
            footerBar
        }
        .frame(width: 640)
        .frame(maxHeight: 540)
        .background {
            ZStack {
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(.ultraThinMaterial)
                RoundedRectangle(cornerRadius: 14, style: .continuous)
                    .fill(BomcadTheme.sidebarBg.opacity(0.92))
            }
        }
        .clipShape(RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
        )
        .onAppear {
            query = store.searchQuery
            selectedIndex = 0
            if !query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                store.runSearch(query: query, category: selectedCategory.apiCategoryValue, limit: 60)
            }
            Task { @MainActor in
                isSearchFieldFocused = true
            }
        }
        .onChange(of: query) { _, newValue in
            selectedIndex = 0
            let trimmed = newValue.trimmingCharacters(in: .whitespacesAndNewlines)
            if trimmed.isEmpty {
                store.searchQuery = ""
                store.searchResponse = SearchResponse()
            } else {
                store.runSearch(query: trimmed, category: selectedCategory.apiCategoryValue, limit: 60)
            }
        }
        .onChange(of: selectedCategory) { _, newCat in
            selectedIndex = 0
            let trimmed = query.trimmingCharacters(in: .whitespacesAndNewlines)
            if !trimmed.isEmpty {
                store.runSearch(query: trimmed, category: newCat.apiCategoryValue, limit: 60)
            }
        }
        .onKeyPress(.upArrow) {
            moveSelection(delta: -1)
            return .handled
        }
        .onKeyPress(.downArrow) {
            moveSelection(delta: 1)
            return .handled
        }
        .onKeyPress(.return) {
            activateSelectedRow()
            return .handled
        }
        .onKeyPress(.escape) {
            dismissPalette()
            return .handled
        }
        .onKeyPress(.tab) {
            cycleCategory()
            return .handled
        }
    }

    // MARK: - Search Input Header

    private var searchInputHeader: some View {
        HStack(spacing: 12) {
            Image(systemName: "magnifyingglass")
                .font(.system(size: 16, weight: .semibold))
                .foregroundStyle(BomcadTheme.accent)

            TextField(
                "Search parts, locations, print plates, guides, fits, changes…",
                text: $query
            )
            .textFieldStyle(.plain)
            .font(BomcadTheme.body(15, weight: .regular))
            .foregroundStyle(BomcadTheme.textPrimary)
            .focused($isSearchFieldFocused)
            .onSubmit {
                activateSelectedRow()
            }

            if !query.isEmpty {
                Button {
                    query = ""
                } label: {
                    Image(systemName: "xmark.circle.fill")
                        .font(.system(size: 14))
                        .foregroundStyle(BomcadTheme.textTertiary)
                }
                .buttonStyle(.plain)
            }

            Button {
                dismissPalette()
            } label: {
                Text("ESC")
                    .font(BomcadTheme.mono(10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.horizontal, 6)
                    .padding(.vertical, 3)
                    .background(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .fill(BomcadTheme.windowBg)
                    )
                    .overlay(
                        RoundedRectangle(cornerRadius: 5, style: .continuous)
                            .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                    )
            }
            .buttonStyle(.plain)
        }
        .padding(.horizontal, 16)
        .padding(.vertical, 14)
    }

    // MARK: - Category Filter Chips

    private var categoryChipBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(PaletteCategory.allCases) { cat in
                    Button(cat.rawValue) {
                        withAnimation(.easeOut(duration: 0.12)) {
                            selectedCategory = cat
                        }
                    }
                    .buttonStyle(GlassChipButtonStyle(isSelected: selectedCategory == cat, compact: true))
                }
            }
            .padding(.horizontal, 14)
            .padding(.vertical, 9)
        }
        .background(BomcadTheme.tabBarWell.opacity(0.5))
    }

    // MARK: - Results List

    private var resultsList: some View {
        let rows = displayedRows
        return Group {
            if rows.isEmpty {
                VStack(spacing: 10) {
                    Image(systemName: "magnifyingglass")
                        .font(.system(size: 26, weight: .light))
                        .foregroundStyle(BomcadTheme.textTertiary)
                    Text("No results for \"\(query)\"")
                        .font(BomcadTheme.body(13.5, weight: .medium))
                        .foregroundStyle(BomcadTheme.textSecondary)
                    if selectedCategory != .all {
                        Button("Search in All Categories") {
                            selectedCategory = .all
                        }
                        .buttonStyle(GlassChipButtonStyle(compact: true))
                    }
                }
                .frame(maxWidth: .infinity, minHeight: 200)
                .padding(24)
            } else {
                ScrollViewReader { proxy in
                    ScrollView {
                        LazyVStack(spacing: 3) {
                            if query.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                                Text("QUICK JUMP")
                                    .font(BomcadTheme.mono(10, weight: .semibold))
                                    .foregroundStyle(BomcadTheme.textTertiary)
                                    .frame(maxWidth: .infinity, alignment: .leading)
                                    .padding(.horizontal, 10)
                                    .padding(.top, 6)
                                    .padding(.bottom, 2)
                            }

                            ForEach(Array(rows.enumerated()), id: \.element.id) { idx, row in
                                paletteRowView(row: row, isSelected: idx == selectedIndex)
                                    .id(row.id)
                                    .onTapGesture {
                                        selectedIndex = idx
                                        activate(row: row)
                                    }
                            }
                        }
                        .padding(8)
                    }
                    .frame(minHeight: 220, maxHeight: 370)
                    .onChange(of: selectedIndex) { _, newIdx in
                        if rows.indices.contains(newIdx) {
                            withAnimation(.easeOut(duration: 0.1)) {
                                proxy.scrollTo(rows[newIdx].id, anchor: .center)
                            }
                        }
                    }
                }
            }
        }
    }

    @ViewBuilder
    private func paletteRowView(row: PaletteRow, isSelected: Bool) -> some View {
        switch row {
        case .place(let place):
            HStack(spacing: 12) {
                ZStack {
                    RoundedRectangle(cornerRadius: 8, style: .continuous)
                        .fill(BomcadTheme.accent.opacity(0.15))
                    Image(systemName: place.systemImage)
                        .font(.system(size: 14, weight: .semibold))
                        .foregroundStyle(BomcadTheme.accent)
                }
                .frame(width: 36, height: 36)

                VStack(alignment: .leading, spacing: 2) {
                    Text(place.title)
                        .font(BomcadTheme.body(13.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                    Text(place.subtitle)
                        .font(BomcadTheme.body(11.5))
                        .foregroundStyle(BomcadTheme.textSecondary)
                        .lineLimit(1)
                }

                Spacer()

                MonospaceBadge("PLACE", tint: BomcadTheme.textSecondary, fontSize: 9.5)

                if isSelected {
                    Image(systemName: "return")
                        .font(.system(size: 11, weight: .semibold))
                        .foregroundStyle(BomcadTheme.accent)
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(isSelected ? BomcadTheme.accent.opacity(0.16) : Color.clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(isSelected ? BomcadTheme.accent.opacity(0.45) : Color.clear, lineWidth: 1)
            )
            .contentShape(Rectangle())

        case .hit(let hit):
            let accent = hitAccentColor(for: hit)
            HStack(spacing: 12) {
                hitThumbnail(hit: hit, accent: accent)

                VStack(alignment: .leading, spacing: 2) {
                    Text(hit.title)
                        .font(BomcadTheme.body(13.5, weight: .semibold))
                        .foregroundStyle(BomcadTheme.textPrimary)
                        .lineLimit(1)

                    if !hit.subtitle.isEmpty {
                        Text(hit.subtitle)
                            .font(BomcadTheme.body(11.5))
                            .foregroundStyle(BomcadTheme.textSecondary)
                            .lineLimit(1)
                    }
                }

                Spacer(minLength: 8)

                HStack(spacing: 6) {
                    if !hit.badge.isEmpty {
                        MonospaceBadge(hit.badge, tint: accent, fontSize: 10)
                    }
                    if !hit.category.isEmpty {
                        Text(hit.category)
                            .font(BomcadTheme.body(10.5))
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    if isSelected {
                        Image(systemName: "return")
                            .font(.system(size: 11, weight: .semibold))
                            .foregroundStyle(BomcadTheme.accent)
                    }
                }
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .background(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .fill(isSelected ? BomcadTheme.accent.opacity(0.16) : Color.clear)
            )
            .overlay(
                RoundedRectangle(cornerRadius: 9, style: .continuous)
                    .strokeBorder(isSelected ? BomcadTheme.accent.opacity(0.45) : Color.clear, lineWidth: 1)
            )
            .contentShape(Rectangle())
        }
    }

    @ViewBuilder
    private func hitThumbnail(hit: SearchHit, accent: Color) -> some View {
        if let thumb = BomcadLocalImageCache.image(at: hit.thumbPath, rootPath: store.overview.rootPath) {
            Image(nsImage: thumb)
                .resizable()
                .scaledToFill()
                .frame(width: 36, height: 36)
                .clipShape(RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
        } else {
            ZStack {
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .fill(accent.opacity(0.14))
                Image(systemName: hitSystemImage(for: hit))
                    .font(.system(size: 14, weight: .semibold))
                    .foregroundStyle(accent)
            }
            .frame(width: 36, height: 36)
        }
    }

    // MARK: - Footer Bar

    private var footerBar: some View {
        HStack(spacing: 14) {
            HStack(spacing: 10) {
                keyHint("↑↓", "Navigate")
                keyHint("↩", "Open")
                keyHint("Tab", "Filter")
                keyHint("Esc", "Close")
            }

            Spacer()

            Text("\(displayedRows.count) result\(displayedRows.count == 1 ? "" : "s")")
                .font(BomcadTheme.mono(11, weight: .medium))
                .monospacedDigit()
                .foregroundStyle(BomcadTheme.textTertiary)
        }
        .padding(.horizontal, 14)
        .padding(.vertical, 9)
        .background(BomcadTheme.tabBarWell.opacity(0.7))
    }

    private func keyHint(_ key: String, _ label: String) -> some View {
        HStack(spacing: 4) {
            Text(key)
                .font(BomcadTheme.mono(10, weight: .semibold))
                .foregroundStyle(BomcadTheme.textSecondary)
                .padding(.horizontal, 5)
                .padding(.vertical, 1.5)
                .background(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .fill(BomcadTheme.windowBg)
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
            Text(label)
                .font(BomcadTheme.body(11))
                .foregroundStyle(BomcadTheme.textTertiary)
        }
    }

    // MARK: - Empty-Query Curated Suggestions

    private func emptyQuerySuggestions() -> [PaletteRow] {
        var rows: [PaletteRow] = []
        if selectedCategory == .all {
            rows.append(contentsOf: BomcadPlace.allCases.map { .place($0) })
        }

        if selectedCategory == .all || selectedCategory == .parts {
            let rootParts = store.parts.prefix(selectedCategory == .all ? 6 : 20)
            for mat in rootParts {
                rows.append(
                    .hit(
                        SearchHit(
                            uid: "material:\(mat.id)",
                            itemType: "material",
                            category: "Parts & Materials",
                            badge: mat.id,
                            title: mat.displayName,
                            subtitle: mat.acquisitionLabel,
                            materialId: mat.id,
                            modelKey: mat.primaryModelKey,
                            targetId: mat.id,
                            thumbPath: mat.thumbnailPath
                        )
                    )
                )
            }
        }

        if selectedCategory == .plates {
            for plate in store.plates.prefix(20) {
                rows.append(
                    .hit(
                        SearchHit(
                            uid: "plate:\(plate.id)",
                            itemType: "plate",
                            category: "Print Plates",
                            badge: "PRINT",
                            title: plate.label,
                            subtitle: "\(plate.filament) · \(plate.layers) layers",
                            materialId: plate.parts.first?.material,
                            targetId: plate.id,
                            thumbPath: plate.thumbnailPath
                        )
                    )
                )
            }
        }

        if selectedCategory == .guides {
            for doc in store.guides.prefix(20) {
                rows.append(
                    .hit(
                        SearchHit(
                            uid: "\(doc.kind):\(doc.id)",
                            itemType: doc.kind,
                            category: doc.isDrawing ? "Drawings" : "Guides",
                            badge: doc.isDrawing ? "DRAWING" : "GUIDE",
                            title: doc.title,
                            subtitle: doc.subtitle.isEmpty ? "\(doc.pages) pages" : doc.subtitle,
                            materialId: doc.ownerMaterialId,
                            targetId: doc.path,
                            thumbPath: doc.coverPath
                        )
                    )
                )
            }
        }

        if selectedCategory == .fits {
            for fit in store.fits.prefix(20) {
                rows.append(
                    .hit(
                        SearchHit(
                            uid: "fit:\(fit.id)",
                            itemType: "fit",
                            category: "Fits",
                            badge: "FIT",
                            title: fit.title,
                            subtitle: "\(fit.hostName) ↔ \(fit.mateName)",
                            materialId: fit.hostMaterial,
                            modelKey: fit.modelKey,
                            targetId: fit.id
                        )
                    )
                )
            }
        }

        if selectedCategory == .changes {
            for ch in store.changes.prefix(20) {
                rows.append(
                    .hit(
                        SearchHit(
                            uid: "change:\(ch.id)",
                            itemType: "change",
                            category: "Changes",
                            badge: "CHANGE",
                            title: ch.title,
                            subtitle: ch.lede.isEmpty ? ch.displayDate : ch.lede,
                            modelKey: ch.modelPath,
                            targetId: ch.id,
                            thumbPath: ch.views.first?.afterPath
                        )
                    )
                )
            }
        }

        return rows
    }

    // MARK: - Keyboard Navigation & Hit Routing

    private func moveSelection(delta: Int) {
        let count = displayedRows.count
        guard count > 0 else { return }
        selectedIndex = (selectedIndex + delta + count) % count
    }

    private func cycleCategory() {
        let all = PaletteCategory.allCases
        if let idx = all.firstIndex(of: selectedCategory) {
            selectedCategory = all[(idx + 1) % all.count]
        }
    }

    private func activateSelectedRow() {
        let rows = displayedRows
        guard rows.indices.contains(selectedIndex) else { return }
        activate(row: rows[selectedIndex])
    }

    private func activate(row: PaletteRow) {
        switch row {
        case .place(let place):
            store.selectPlace(place)
        case .hit(let hit):
            openSearchHit(hit)
        }
        dismissPalette()
    }

    private func openSearchHit(_ hit: SearchHit) {
        switch hit.itemType.lowercased() {
        case "material", "part":
            store.openPartTab(
                materialId: hit.materialId ?? hit.targetId ?? "",
                modelKey: hit.modelKey
            )
        case "location":
            if let body = hit.targetId, !body.isEmpty {
                store.selectedSolidName = body
            }
            store.openPartTab(
                materialId: hit.materialId ?? "",
                modelKey: hit.modelKey
            )
        case "plate", "print":
            store.openPrintTab(
                plateId: hit.targetId ?? "",
                materialId: hit.materialId
            )
        case "guide", "drawing":
            store.openGuideTab(guidePath: hit.targetId ?? "")
        case "fit":
            store.openFitTab(
                fitId: hit.targetId,
                modelKey: hit.modelKey
            )
        case "change":
            if let changeId = hit.targetId, !changeId.isEmpty {
                store.openChangeTab(changeId: changeId)
            } else {
                store.selectPlace(.changes)
            }
        default:
            if let matId = hit.materialId, !matId.isEmpty {
                store.openPartTab(materialId: matId, modelKey: hit.modelKey)
            } else if let viewRaw = hit.view, let place = BomcadPlace(deepLinkValue: viewRaw) {
                store.selectPlace(place)
            }
        }
    }

    private func dismissPalette() {
        externalIsPresented?.wrappedValue = false
        store.isCommandPalettePresented = false
    }

    // MARK: - Styling Helpers

    private func hitAccentColor(for hit: SearchHit) -> Color {
        switch hit.itemType.lowercased() {
        case "material", "part": return BomcadTheme.accent
        case "location": return BomcadTheme.okGreen
        case "plate", "print": return Color(hex: 0x56B8C4)
        case "guide": return BomcadTheme.warnAmber
        case "drawing": return BomcadTheme.linkBlue
        case "fit": return BomcadTheme.fitHostMagenta
        case "change": return BomcadTheme.linkBlue
        default: return BomcadTheme.textSecondary
        }
    }

    private func hitSystemImage(for hit: SearchHit) -> String {
        switch hit.itemType.lowercased() {
        case "material", "part": return "cube"
        case "location": return "mappin.and.ellipse"
        case "plate", "print": return "printer"
        case "guide": return "book.closed"
        case "drawing": return "doc.richtext"
        case "fit": return "ruler"
        case "change": return "arrow.left.arrow.right.square"
        default: return "magnifyingglass"
        }
    }
}
