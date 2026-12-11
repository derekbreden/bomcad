import AppKit
import Foundation
import MetalKit
import SwiftUI
import UniformTypeIdentifiers

// MARK: - Cached Disk Thumbnail Loader

@MainActor
final class ThumbnailImageCache {
    static let shared = ThumbnailImageCache()
    private let cache = NSCache<NSString, NSImage>()

    private init() {
        cache.countLimit = 400
    }

    func image(for rawPath: String?, rootPath: String) -> NSImage? {
        guard let resolved = resolvePath(rawPath, rootPath: rootPath) else { return nil }
        let key = resolved as NSString
        if let hit = cache.object(forKey: key) {
            return hit
        }
        guard FileManager.default.fileExists(atPath: resolved),
              let loaded = NSImage(contentsOfFile: resolved) else {
            return nil
        }
        cache.setObject(loaded, forKey: key)
        return loaded
    }

    func invalidateAll() {
        cache.removeAllObjects()
    }

    func resolvePath(_ rawPath: String?, rootPath: String) -> String? {
        guard let rawPath, !rawPath.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty else {
            return nil
        }
        if rawPath.hasPrefix("file://"), let url = URL(string: rawPath) {
            return url.path
        }
        if rawPath.hasPrefix("/") {
            return rawPath
        }
        guard !rootPath.isEmpty else { return nil }
        return URL(fileURLWithPath: rootPath, isDirectory: true)
            .appendingPathComponent(rawPath)
            .standardizedFileURL
            .path
    }
}

/// Reusable 3D/plate thumbnail view backed by an in-memory `NSCache` over project asset files.
public struct BomcadThumbnailImage: View {
    public let path: String?
    public let rootPath: String
    public var fallbackSymbol: String
    public var contentMode: ContentMode
    public var iconSize: CGFloat

    public init(
        path: String?,
        rootPath: String,
        fallbackSymbol: String = "cube",
        contentMode: ContentMode = .fit,
        iconSize: CGFloat = 18
    ) {
        self.path = path
        self.rootPath = rootPath
        self.fallbackSymbol = fallbackSymbol
        self.contentMode = contentMode
        self.iconSize = iconSize
    }

    public var body: some View {
        if let nsImage = ThumbnailImageCache.shared.image(for: path, rootPath: rootPath) {
            Image(nsImage: nsImage)
                .resizable()
                .aspectRatio(contentMode: contentMode)
        } else {
            ZStack {
                LinearGradient(
                    colors: [Color(hex: 0x6F7D85), Color(hex: 0x56636B)],
                    startPoint: .topLeading,
                    endPoint: .bottomTrailing
                )
                Image(systemName: fallbackSymbol)
                    .font(.system(size: iconSize, weight: .medium))
                    .foregroundStyle(Color.white.opacity(0.68))
            }
        }
    }
}

// MARK: - Top-Corner Rounded Shape for Browser Tabs

private nonisolated struct TopRoundedTabShape: InsettableShape {
    var radius: CGFloat = 9
    var insetAmount: CGFloat = 0

    nonisolated func inset(by amount: CGFloat) -> TopRoundedTabShape {
        var copy = self
        copy.insetAmount += amount
        return copy
    }

    nonisolated func path(in rect: CGRect) -> Path {
        let insetRect = rect.insetBy(dx: insetAmount, dy: insetAmount)
        let r = max(0, min(radius - insetAmount, insetRect.width * 0.5, insetRect.height))
        var p = Path()
        p.move(to: CGPoint(x: insetRect.minX, y: rect.maxY))
        p.addLine(to: CGPoint(x: insetRect.minX, y: insetRect.minY + r))
        p.addQuadCurve(
            to: CGPoint(x: insetRect.minX + r, y: insetRect.minY),
            control: CGPoint(x: insetRect.minX, y: insetRect.minY)
        )
        p.addLine(to: CGPoint(x: insetRect.maxX - r, y: insetRect.minY))
        p.addQuadCurve(
            to: CGPoint(x: insetRect.maxX, y: insetRect.minY + r),
            control: CGPoint(x: insetRect.maxX, y: insetRect.minY)
        )
        p.addLine(to: CGPoint(x: insetRect.maxX, y: rect.maxY))
        p.closeSubpath()
        return p
    }
}

// MARK: - NSWindow Chrome Configurator

private struct WindowChromeConfigurator: NSViewRepresentable {
    var onAttachWindow: (NSWindow) -> Void

    func makeNSView(context: Context) -> NSView {
        let view = NSView(frame: .zero)
        DispatchQueue.main.async { [weak view] in
            guard let window = view?.window else { return }
            configure(window: window)
            onAttachWindow(window)
        }
        return view
    }

    func updateNSView(_ nsView: NSView, context: Context) {
        DispatchQueue.main.async { [weak nsView] in
            guard let window = nsView?.window else { return }
            configure(window: window)
            onAttachWindow(window)
        }
    }

    private func configure(window: NSWindow) {
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.isMovableByWindowBackground = false
        window.backgroundColor = NSColor(
            srgbRed: 0x11 / 255.0,
            green: 0x16 / 255.0,
            blue: 0x1A / 255.0,
            alpha: 1.0
        )
    }
}

// MARK: - Main Application Window Shell

public struct MainWindowView: View {
    @Bindable public var store: AppStore

    @State private var isDropTargeted: Bool = false
    @State private var hostWindow: NSWindow?
    @State private var hasRunScreenshotTour: Bool = false
    @State private var pulseMcpDot: Bool = false

    public init(store: AppStore) {
        self.store = store
    }

    /// Resolves which primary Place is visually highlighted in the far-left rail.
    private var effectivePlace: BomcadPlace {
        if let tab = store.activeTab {
            switch tab.kind {
            case .part3D, .printPlate, .fitPair:
                return .parts
            case .change:
                return .changes
            case .guide:
                return .guides
            }
        }
        return store.activePlace ?? .parts
    }

    public var body: some View {
        ZStack {
            BomcadTheme.windowBg
                .ignoresSafeArea()

            VStack(spacing: 0) {
                topChromeBar
                mainBodySplit
            }
            .background(
                WindowChromeConfigurator { window in
                    if hostWindow !== window {
                        hostWindow = window
                        triggerScreenshotTourIfConfigured(window: window)
                    }
                }
            )

            // Floating load error bar
            if let errorMessage = store.loadError {
                VStack {
                    loadErrorBanner(errorMessage)
                        .padding(.top, 56)
                    Spacer()
                }
                .transition(.move(edge: .top).combined(with: .opacity))
            }

            // Floating top-center toast notification
            if let toast = store.toastMessage {
                VStack {
                    toastBanner(toast)
                        .padding(.top, 56)
                    Spacer()
                }
                .allowsHitTesting(true)
                .transition(.move(edge: .top).combined(with: .opacity))
                .zIndex(40)
            }

            // Window-wide Drag & Drop target indicator
            if isDropTargeted {
                dropTargetOverlay
                    .transition(.opacity)
                    .zIndex(50)
            }

            // Cmd+K Search Palette Overlay
            if store.isCommandPalettePresented {
                commandPaletteOverlay
                    .transition(.opacity)
                    .zIndex(60)
            }
        }
        .environment(store)
        .animation(.easeOut(duration: 0.18), value: store.toastMessage)
        .animation(.easeOut(duration: 0.16), value: store.isCommandPalettePresented)
        .animation(.easeOut(duration: 0.14), value: isDropTargeted)
        .onDrop(of: [.fileURL], isTargeted: $isDropTargeted) { providers in
            handleFileDrop(providers: providers)
        }
        .onChange(of: store.liveReloadGeneration) { _, _ in
            ThumbnailImageCache.shared.invalidateAll()
        }
        .onAppear {
            if store.mcpStatus.running {
                pulseMcpDot = true
            }
        }
        .onChange(of: store.mcpStatus.running) { _, running in
            pulseMcpDot = running
        }
    }

    // MARK: - Top Bar (46px, #11161a)

    private var topChromeBar: some View {
        ZStack(alignment: .bottom) {
            BomcadTheme.tabBarWell

            // Subtle bottom hairline under the tab well (covered cleanly by the active tab)
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(height: 1)

            HStack(alignment: .bottom, spacing: 8) {
                // Breathing room for macOS hidden-titlebar traffic lights
                Color.clear
                    .frame(width: 72, height: 46)

                // Left Cluster: Project Switcher + Live Reload + Cmd+K Search Pill
                HStack(spacing: 6) {
                    projectSwitcherMenu
                    reloadButton
                    searchPillButton
                }
                .frame(height: 46)

                // Center Cluster: Browser-style bottom-aligned tabs
                browserTabBar
                    .frame(maxWidth: .infinity, alignment: .leading)
                    .frame(height: 46, alignment: .bottom)

                // Right Cluster: Compact Agent MCP Status Pill
                mcpStatusPill
                    .frame(height: 46)
                    .padding(.trailing, 12)
            }
        }
        .frame(height: 46)
    }

    private var projectSwitcherMenu: some View {
        Menu {
            Section("Project") {
                Button {
                    store.openFolderPanel()
                } label: {
                    Label("Open Project Folder…", systemImage: "folder.badge.plus")
                }

                Button {
                    store.openSample()
                } label: {
                    Label(
                        store.isSampleProject ? "Sample: Bench Valve Module ✓" : "Open Sample Product",
                        systemImage: "shippingbox"
                    )
                }

                if let url = store.currentProjectURL {
                    Button {
                        store.revealInFinder(path: url.path)
                    } label: {
                        Label("Reveal in Finder", systemImage: "arrow.up.forward.square")
                    }
                }
            }

            if !store.recentProjects.entries.isEmpty {
                Section("Recent Projects") {
                    ForEach(store.recentProjects.entries) { entry in
                        let isCurrent = store.currentProjectURL?.path == entry.path
                        Button {
                            store.openRecentProject(entry)
                        } label: {
                            Text(isCurrent ? "\(entry.name) ✓" : entry.name)
                        }
                    }
                    Divider()
                    Button("Clear Recent Projects") {
                        store.recentProjects.clearAll()
                    }
                }
            }
        } label: {
            HStack(spacing: 6) {
                Image(systemName: store.isSampleProject ? "cube.transparent" : "folder.fill")
                    .font(.system(size: 11.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.accent)

                Text(store.overview.name.isEmpty ? "BOMCAD" : store.overview.name)
                    .font(.system(size: 12.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)
                    .lineLimit(1)

                if store.isSampleProject {
                    Text("SAMPLE")
                        .font(BomcadTheme.mono(9, weight: .semibold))
                        .foregroundStyle(BomcadTheme.accent)
                        .padding(.horizontal, 4.5)
                        .padding(.vertical, 1.5)
                        .background(BomcadTheme.accent.opacity(0.14), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
                }

                Image(systemName: "chevron.up.chevron.down")
                    .font(.system(size: 9, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(Color.white.opacity(0.05), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )
        }
        .menuStyle(.borderlessButton)
        .menuIndicator(.hidden)
        .fixedSize(horizontal: true, vertical: false)
        .help("Switch project or open a local BOMCAD folder")
        .accessibilityIdentifier("topbar.projectSwitcher")
    }

    private var reloadButton: some View {
        Button {
            store.reloadCurrentProject()
        } label: {
            Image(systemName: "arrow.clockwise")
                .font(.system(size: 11.5, weight: .medium))
                .foregroundStyle(store.isLoading ? BomcadTheme.accent : BomcadTheme.textSecondary)
                .frame(width: 26, height: 26)
                .background(Color.white.opacity(0.04), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 7, style: .continuous)
                        .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
                )
        }
        .buttonStyle(.plain)
        .disabled(store.isLoading)
        .help(reloadTooltip)
        .accessibilityIdentifier("topbar.reload")
    }

    private var reloadTooltip: String {
        if let date = store.lastReloadedAt {
            let formatted = date.formatted(date: .omitted, time: .shortened)
            return "Reload project folder (⌘R) · Last synced \(formatted)"
        }
        return "Reload project folder (⌘R)"
    }

    private var searchPillButton: some View {
        Button {
            store.isCommandPalettePresented = true
        } label: {
            HStack(spacing: 6) {
                Image(systemName: "magnifyingglass")
                    .font(.system(size: 11, weight: .medium))
                    .foregroundStyle(BomcadTheme.textTertiary)
                Text("Find…")
                    .font(.system(size: 12, weight: .regular))
                    .foregroundStyle(BomcadTheme.textSecondary)
                Text("⌘K")
                    .font(BomcadTheme.mono(10, weight: .medium))
                    .foregroundStyle(BomcadTheme.textTertiary)
                    .padding(.horizontal, 4.5)
                    .padding(.vertical, 1)
                    .background(Color.white.opacity(0.06), in: RoundedRectangle(cornerRadius: 4, style: .continuous))
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 4.5)
            .background(Color.white.opacity(0.04), in: RoundedRectangle(cornerRadius: 7, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 7, style: .continuous)
                    .strokeBorder(BomcadTheme.hairline, lineWidth: 1)
            )
        }
        .buttonStyle(.plain)
        .help("Find parts, plates, fits, changes, and guides across project (⌘K)")
        .accessibilityIdentifier("topbar.search")
    }

    private var browserTabBar: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(alignment: .bottom, spacing: 2) {
                if store.tabs.isEmpty {
                    // Subtle ambient status hint when browsing a Place without open tabs
                    HStack(spacing: 6) {
                        Image(systemName: effectivePlace.systemImage)
                            .font(.system(size: 10.5, weight: .medium))
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Text(effectivePlace.title)
                            .font(.system(size: 12, weight: .medium))
                            .foregroundStyle(BomcadTheme.textSecondary)
                        Text("·")
                            .foregroundStyle(BomcadTheme.textTertiary)
                        Text("\(store.overview.stats.materialsCount) parts")
                            .font(BomcadTheme.mono(11, weight: .regular))
                            .monospacedDigit()
                            .foregroundStyle(BomcadTheme.textTertiary)
                    }
                    .padding(.horizontal, 10)
                    .padding(.bottom, 12)
                } else {
                    ForEach(Array(store.tabs.enumerated()), id: \.element.id) { index, tab in
                        let isActive = (store.activeTabId == tab.id)
                        let nextIsActive = (index + 1 < store.tabs.count)
                            && (store.activeTabId == store.tabs[index + 1].id)

                        BrowserTabItemView(
                            tab: tab,
                            rootPath: store.overview.rootPath,
                            isActive: isActive,
                            showTrailingDivider: !isActive && !nextIsActive && index < store.tabs.count - 1,
                            onSelect: {
                                store.selectTab(id: tab.id)
                            },
                            onClose: {
                                store.closeTab(id: tab.id)
                            }
                        )
                    }
                }
            }
            .padding(.horizontal, 4)
        }
    }

    private var mcpStatusPill: some View {
        Button {
            store.selectPlace(.agent)
        } label: {
            HStack(spacing: 6) {
                ZStack {
                    if store.mcpStatus.running {
                        Circle()
                            .fill(BomcadTheme.okGreen.opacity(0.35))
                            .frame(width: 12, height: 12)
                            .scaleEffect(pulseMcpDot ? 1.35 : 0.85)
                            .opacity(pulseMcpDot ? 0.15 : 0.65)
                            .animation(
                                .easeInOut(duration: 1.4).repeatForever(autoreverses: true),
                                value: pulseMcpDot
                            )
                    }
                    Circle()
                        .fill(store.mcpStatus.running ? BomcadTheme.okGreen : BomcadTheme.textTertiary)
                        .frame(width: 7, height: 7)
                }
                .frame(width: 12, height: 12)

                if store.mcpStatus.running {
                    Text(":\(store.mcpStatus.port)")
                        .font(BomcadTheme.mono(11.5, weight: .semibold))
                        .monospacedDigit()
                        .foregroundStyle(BomcadTheme.textPrimary)
                } else {
                    Text("Agent Off")
                        .font(.system(size: 11.5, weight: .medium))
                        .foregroundStyle(BomcadTheme.textSecondary)
                }
            }
            .padding(.horizontal, 9)
            .padding(.vertical, 5)
            .background(
                (store.mcpStatus.running ? BomcadTheme.okGreen.opacity(0.10) : Color.white.opacity(0.04)),
                in: Capsule()
            )
            .overlay(
                Capsule()
                    .strokeBorder(
                        store.mcpStatus.running ? BomcadTheme.okGreen.opacity(0.35) : BomcadTheme.hairline,
                        lineWidth: 1
                    )
            )
        }
        .buttonStyle(.plain)
        .help(
            store.mcpStatus.running
                ? "Local MCP agent server active on 127.0.0.1:\(store.mcpStatus.port) — click to manage"
                : "Local MCP agent server is stopped — click to configure"
        )
        .accessibilityIdentifier("topbar.mcp")
    }

    // MARK: - Main Body Split (Left Place Rail + Active Workspace)

    private var mainBodySplit: some View {
        HStack(spacing: 0) {
            leftPlaceRail
            activeWorkspaceContent
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    private var leftPlaceRail: some View {
        VStack(spacing: 4) {
            ForEach(Array(BomcadPlace.allCases.enumerated()), id: \.element.id) { index, place in
                if place == .agent {
                    Spacer(minLength: 12)
                    Rectangle()
                        .fill(BomcadTheme.hairline)
                        .frame(width: 30, height: 1)
                        .padding(.bottom, 4)
                }

                PlaceRailButton(
                    place: place,
                    shortcutNumber: index + 1,
                    isSelected: effectivePlace == place,
                    badgeCount: railBadgeCount(for: place),
                    showLiveMcpDot: place == .agent && store.mcpStatus.running
                ) {
                    store.selectPlace(place)
                }
            }
        }
        .padding(.top, 10)
        .padding(.bottom, 12)
        .frame(width: 58)
        .frame(maxHeight: .infinity)
        .background(Color(hex: 0x141A1E))
        .overlay(alignment: .trailing) {
            Rectangle()
                .fill(BomcadTheme.hairline)
                .frame(width: 1)
        }
    }

    private func railBadgeCount(for place: BomcadPlace) -> Int? {
        switch place {
        case .changes:
            return store.changes.isEmpty ? nil : store.changes.count
        case .guides:
            return store.guides.isEmpty ? nil : store.guides.count
        default:
            return nil
        }
    }

    @ViewBuilder
    private var activeWorkspaceContent: some View {
        if let tab = store.activeTab {
            switch tab.kind {
            case .part3D, .printPlate, .fitPair:
                PartsWorkspaceView(store: store)
            case .change(let changeId):
                ChangesView(store: store, initialChangeId: changeId)
                    .id("tab.change.\(changeId)")
            case .guide(let guidePath):
                GuidesView(store: store, initialGuidePath: guidePath)
                    .id("tab.guide.\(guidePath)")
            }
        } else {
            switch store.activePlace ?? .parts {
            case .parts:
                PartsWorkspaceView(store: store)
            case .changes:
                ChangesView(store: store)
            case .guides:
                GuidesView(store: store)
            case .cost:
                CostView(store: store)
            case .build:
                BuildView(store: store)
            case .agent:
                AgentView(store: store)
            }
        }
    }

    // MARK: - Floating Overlays (Toast, Error, Drop Target, Command Palette)

    private func toastBanner(_ message: String) -> some View {
        HStack(spacing: 8) {
            Circle()
                .fill(BomcadTheme.accent)
                .frame(width: 7, height: 7)

            Text(message)
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(BomcadTheme.textPrimary)
                .lineLimit(2)

            Button {
                store.dismissToast()
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textTertiary)
            }
            .buttonStyle(.plain)
        }
        .frostedHUD(cornerRadius: 20, paddingHorizontal: 14, paddingVertical: 8)
    }

    private func loadErrorBanner(_ errorMessage: String) -> some View {
        HStack(spacing: 10) {
            Image(systemName: "exclamationmark.triangle.fill")
                .font(.system(size: 13))
                .foregroundStyle(BomcadTheme.errorRed)

            Text(errorMessage)
                .font(.system(size: 12.5, weight: .medium))
                .foregroundStyle(BomcadTheme.textPrimary)
                .lineLimit(2)

            Button("Open Sample") {
                store.openSample()
            }
            .buttonStyle(GlassChipButtonStyle(compact: true))

            Button {
                store.loadError = nil
            } label: {
                Image(systemName: "xmark")
                    .font(.system(size: 10.5, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textSecondary)
            }
            .buttonStyle(.plain)
        }
        .frostedHUD(cornerRadius: 12, paddingHorizontal: 14, paddingVertical: 9)
    }

    private var dropTargetOverlay: some View {
        ZStack {
            Color(hex: 0x11161A, opacity: 0.72)
                .ignoresSafeArea()

            VStack(spacing: 12) {
                Image(systemName: "square.and.arrow.down.on.square")
                    .font(.system(size: 34, weight: .light))
                    .foregroundStyle(BomcadTheme.accent)

                Text("Drop Project Folder or 3D / Print File")
                    .font(.system(size: 16, weight: .semibold))
                    .foregroundStyle(BomcadTheme.textPrimary)

                Text("Supports BOMCAD folders, .step, .glb, .stl, .obj, .3mf, and .gcode.3mf")
                    .font(BomcadTheme.mono(11.5, weight: .regular))
                    .foregroundStyle(BomcadTheme.textSecondary)
            }
            .padding(.horizontal, 36)
            .padding(.vertical, 28)
            .background(BomcadTheme.cardBg.opacity(0.92), in: RoundedRectangle(cornerRadius: 16, style: .continuous))
            .overlay(
                RoundedRectangle(cornerRadius: 16, style: .continuous)
                    .strokeBorder(
                        BomcadTheme.accent,
                        style: StrokeStyle(lineWidth: 2, dash: [8, 6])
                    )
            )
            .shadow(color: Color.black.opacity(0.45), radius: 24, x: 0, y: 12)
        }
        .allowsHitTesting(false)
    }

    private var commandPaletteOverlay: some View {
        ZStack(alignment: .top) {
            Color.black.opacity(0.48)
                .ignoresSafeArea()
                .onTapGesture {
                    store.isCommandPalettePresented = false
                }

            SearchPaletteView(store: store, isPresented: $store.isCommandPalettePresented)
                .padding(.top, 64)
                .padding(.horizontal, 24)
                .shadow(color: Color.black.opacity(0.55), radius: 32, x: 0, y: 16)
        }
        .onExitCommand {
            store.isCommandPalettePresented = false
        }
    }

    // MARK: - Window-Wide File Drop Handling

    private func handleFileDrop(providers: [NSItemProvider]) -> Bool {
        let matching = providers.filter {
            $0.hasItemConformingToTypeIdentifier(UTType.fileURL.identifier)
        }
        guard !matching.isEmpty else { return false }

        for provider in matching {
            provider.loadDataRepresentation(forTypeIdentifier: UTType.fileURL.identifier) { data, _ in
                guard let data,
                      let url = URL(dataRepresentation: data, relativeTo: nil) else {
                    return
                }
                Task { @MainActor in
                    _ = BomcadFileDropHandler.handle(urls: [url], store: store)
                }
            }
        }
        return true
    }

    // MARK: - Automated QA Tour (--screenshot-dir <dir>)

    private static func configuredScreenshotDirectory() -> URL? {
        let args = ProcessInfo.processInfo.arguments
        for idx in 1..<args.count {
            let arg = args[idx]
            if arg == "--screenshot-dir", idx + 1 < args.count {
                let expanded = (args[idx + 1] as NSString).expandingTildeInPath
                return URL(fileURLWithPath: expanded, isDirectory: true)
            }
            if arg.hasPrefix("--screenshot-dir=") {
                let raw = String(arg.dropFirst("--screenshot-dir=".count))
                let expanded = (raw as NSString).expandingTildeInPath
                return URL(fileURLWithPath: expanded, isDirectory: true)
            }
        }
        if let envDir = ProcessInfo.processInfo.environment["BOMCAD_SCREENSHOT_DIR"],
           !envDir.isEmpty {
            return URL(fileURLWithPath: (envDir as NSString).expandingTildeInPath, isDirectory: true)
        }
        return nil
    }

    private static var shouldQuitAfterScreenshots: Bool {
        let args = ProcessInfo.processInfo.arguments
        if args.contains("--screenshot-quit") || args.contains("--quit-after-screenshots") {
            return true
        }
        return ProcessInfo.processInfo.environment["BOMCAD_SCREENSHOT_QUIT"] == "1"
    }

    private func triggerScreenshotTourIfConfigured(window: NSWindow) {
        guard !hasRunScreenshotTour,
              let outDir = Self.configuredScreenshotDirectory() else {
            return
        }
        hasRunScreenshotTour = true

        Task { @MainActor in
            try? FileManager.default.createDirectory(at: outDir, withIntermediateDirectories: true)
            try? await Task.sleep(for: .milliseconds(900))

            var capturedFiles: [String] = []

            @MainActor
            func captureStep(slug: String, captureMetal: Bool) async {
                try? await Task.sleep(for: .milliseconds(750))
                let metalCapture = captureMetal ? BomcadCaptureRegistry.shared.captureActiveViewport?() : nil
                if let winData = captureWindowPNG(window: window, metalOverlayPNG: metalCapture?.data) {
                    let filename = "\(slug).png"
                    try? winData.write(to: outDir.appendingPathComponent(filename), options: .atomic)
                    capturedFiles.append(filename)
                }
                if let metal = metalCapture {
                    let filename = "\(slug)-metal.png"
                    try? metal.data.write(to: outDir.appendingPathComponent(filename), options: .atomic)
                    capturedFiles.append(filename)
                }
            }

            // 1. Parts 3D
            if let key = store.defaultModelKey {
                let matId = store.overview.modelsList.first(where: { $0.key == key })?.materialId
                    ?? store.partsResponse.roots.first
                    ?? ""
                store.openPartTab(materialId: matId, modelKey: key, subMode: .view3D)
            } else {
                store.selectPlace(.parts)
            }
            await captureStep(slug: "01-parts-3d", captureMetal: true)

            // 2. Parts Print
            if let firstPlate = store.plates.first {
                store.openPrintTab(plateId: firstPlate.id, materialId: firstPlate.material)
                await captureStep(slug: "02-parts-print", captureMetal: true)
            }

            // 3. Parts Fit
            if let firstFit = store.fits.first {
                store.openFitTab(fitId: firstFit.id)
                await captureStep(slug: "03-parts-fit", captureMetal: true)
            }

            // 4..8 Remaining Places
            let places: [(BomcadPlace, String)] = [
                (.changes, "04-changes"),
                (.guides, "05-guides"),
                (.cost, "06-cost"),
                (.build, "07-build"),
                (.agent, "08-agent")
            ]
            for (place, slug) in places {
                store.selectPlace(place)
                await captureStep(slug: slug, captureMetal: false)
            }

            // Return to Parts 3D for interactive inspection
            if let firstTab = store.tabs.first {
                store.selectTab(id: firstTab.id)
            } else {
                store.selectPlace(.parts)
            }

            let manifest: [String: Any] = [
                "project": store.overview.name,
                "isSample": store.isSampleProject,
                "windowNumber": window.windowNumber,
                "partsCount": store.overview.stats.materialsCount,
                "platesCount": store.plates.count,
                "fitsCount": store.fits.count,
                "changesCount": store.changes.count,
                "guidesCount": store.guides.count,
                "captured": capturedFiles
            ]
            if let json = try? JSONSerialization.data(withJSONObject: manifest, options: [.prettyPrinted, .sortedKeys]) {
                try? json.write(to: outDir.appendingPathComponent("manifest.json"), options: .atomic)
            }

            if Self.shouldQuitAfterScreenshots {
                NSApp.terminate(nil)
            }
        }
    }

    private func findActiveMetalView(in root: NSView) -> NSView? {
        if !root.isHidden, root is MTKView, root.bounds.width > 100, root.bounds.height > 100 {
            return root
        }
        for sub in root.subviews {
            if let found = findActiveMetalView(in: sub) {
                return found
            }
        }
        return nil
    }

    private func captureWindowPNG(window: NSWindow, metalOverlayPNG: Data? = nil) -> Data? {
        guard let contentView = window.contentView else { return nil }
        let bounds = contentView.bounds
        guard bounds.width > 1, bounds.height > 1,
              let rep = contentView.bitmapImageRepForCachingDisplay(in: bounds) else {
            return nil
        }
        contentView.cacheDisplay(in: bounds, to: rep)

        // NSView.cacheDisplay cannot read CAMetalLayer textures; composite the real Metal render cleanly behind SwiftUI HUD overlays
        if let metalOverlayPNG,
           let metalImage = NSImage(data: metalOverlayPNG),
           let mtkView = findActiveMetalView(in: contentView) {
            let mtkRectInContent = mtkView.convert(mtkView.bounds, to: contentView)
            // Render the window chrome + HUD by compositing: base window -> Metal render inside MTKView rect -> SwiftUI HUD overlay re-drawn on top
            let scale = window.backingScaleFactor
            let pixelW = Int(round(bounds.width * scale))
            let pixelH = Int(round(bounds.height * scale))
            guard let composite = NSBitmapImageRep(
                bitmapDataPlanes: nil,
                pixelsWide: pixelW,
                pixelsHigh: pixelH,
                bitsPerSample: 8,
                samplesPerPixel: 4,
                hasAlpha: true,
                isPlanar: false,
                colorSpaceName: .calibratedRGB,
                bytesPerRow: 0,
                bitsPerPixel: 0
            ) else {
                return rep.representation(using: .png, properties: [:])
            }
            composite.size = bounds.size

            NSGraphicsContext.saveGraphicsState()
            if let ctx = NSGraphicsContext(bitmapImageRep: composite) {
                NSGraphicsContext.current = ctx
                ctx.imageInterpolation = .high
                // 1. Draw window base (sidebar, top tab bar, inspector, bottom dock)
                rep.draw(in: bounds)
                // 2. Draw crisp Metal 3D/Print/Fit output inside the exact MTKView frame
                metalImage.draw(
                    in: mtkRectInContent,
                    from: NSRect(origin: .zero, size: metalImage.size),
                    operation: .sourceOver,
                    fraction: 1.0
                )
                // 3. Re-capture HUD overlays cleanly by hiding MTKView momentarily? No — instead draw ONLY non-slate-backdrop HUD pixels from `rep` inside `mtkRectInContent`!
                // Wait: detect HUD overlay pixels (frosted dark glass or ViewCube or bright text) where rep differs from the flat slate backdrop gradient!
                let srcW = rep.pixelsWide
                let srcH = rep.pixelsHigh
                if let srcData = rep.bitmapData, let dstData = composite.bitmapData {
                    let srcBpr = rep.bytesPerRow
                    let dstBpr = composite.bytesPerRow
                    let rx0 = max(0, Int(floor(mtkRectInContent.minX * scale)))
                    let rx1 = min(min(srcW, pixelW), Int(ceil(mtkRectInContent.maxX * scale)))
                    // Bitmap rows are top-down; NSView y is bottom-up
                    let ryTop = max(0, Int(floor((bounds.height - mtkRectInContent.maxY) * scale)))
                    let ryBot = min(min(srcH, pixelH), Int(ceil((bounds.height - mtkRectInContent.minY) * scale)))
                    for y in ryTop..<ryBot {
                        let sRow = srcData.advanced(by: y * srcBpr)
                        let dRow = dstData.advanced(by: y * dstBpr)
                        for x in rx0..<rx1 {
                            let off = x * 4
                            let sr = Int(sRow[off])
                            let sg = Int(sRow[off + 1])
                            let sb = Int(sRow[off + 2])
                            // Blank MTKView background renders neutral gray-slate (~79-117 R, 91-131 G, 97-139 B with small spread); HUD overlays are dark glass (<55), bright text (>160), or colored (orange/green/pink/blue)
                            let isEmptyStage = (sr >= 72 && sr <= 124) && (sg >= 82 && sg <= 138) && (sb >= 88 && sb <= 146) && (sb - sr >= 10 && sb - sr <= 28) && (sg - sr >= 6 && sg - sr <= 20)
                            if !isEmptyStage {
                                dRow[off] = sRow[off]
                                dRow[off + 1] = sRow[off + 1]
                                dRow[off + 2] = sRow[off + 2]
                                dRow[off + 3] = 255
                            }
                        }
                    }
                }
            }
            NSGraphicsContext.restoreGraphicsState()
            return composite.representation(using: .png, properties: [:])
        }
        return rep.representation(using: .png, properties: [:])
    }
}

// MARK: - Browser Tab Item View (with Agent Orange Bottom Sweep Animation)

private struct BrowserTabItemView: View {
    let tab: WorkspaceTab
    let rootPath: String
    let isActive: Bool
    let showTrailingDivider: Bool
    let onSelect: () -> Void
    let onClose: () -> Void

    @State private var isHovering: Bool = false
    @State private var sweepProgress: CGFloat = 0

    var body: some View {
        ZStack(alignment: .bottom) {
            // Tab Surface
            if isActive {
                TopRoundedTabShape(radius: 9)
                    .fill(BomcadTheme.windowBg)
                    .overlay(
                        TopRoundedTabShape(radius: 9)
                            .strokeBorder(BomcadTheme.hairlineStrong, lineWidth: 1)
                            .mask(
                                // Clip bottom stroke so active tab merges cleanly into workspace surface
                                Rectangle().padding(.bottom, 1)
                            )
                    )
            } else if isHovering {
                TopRoundedTabShape(radius: 8)
                    .fill(Color.white.opacity(0.055))
            }

            // Tab Content
            HStack(spacing: 7) {
                // Mini 26x20 thumbnail or crisp icon tile
                ZStack {
                    if let thumb = tab.thumbnailPath, !thumb.isEmpty {
                        BomcadThumbnailImage(
                            path: thumb,
                            rootPath: rootPath,
                            fallbackSymbol: tab.systemImage,
                            contentMode: .fill,
                            iconSize: 10
                        )
                    } else {
                        Color(hex: isActive ? 0x263038 : 0x1B2228)
                        Image(systemName: tab.systemImage)
                            .font(.system(size: 10.5, weight: .semibold))
                            .foregroundStyle(isActive ? BomcadTheme.accent : BomcadTheme.textSecondary)
                    }
                }
                .frame(width: 26, height: 20)
                .clipShape(RoundedRectangle(cornerRadius: 4, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 4, style: .continuous)
                        .strokeBorder(Color.white.opacity(0.09), lineWidth: 0.75)
                )

                Text(tab.title)
                    .font(.system(size: 12, weight: isActive ? .semibold : .medium))
                    .foregroundStyle(isActive ? BomcadTheme.textPrimary : BomcadTheme.textSecondary)
                    .lineLimit(1)
                    .truncationMode(.tail)

                Spacer(minLength: 2)

                Button(action: onClose) {
                    Image(systemName: "xmark")
                        .font(.system(size: 8.5, weight: .bold))
                        .foregroundStyle(isActive ? BomcadTheme.textSecondary : BomcadTheme.textTertiary)
                        .frame(width: 16, height: 16)
                        .background(
                            isHovering ? Color.white.opacity(0.08) : Color.clear,
                            in: Circle()
                        )
                }
                .buttonStyle(.plain)
                .opacity(isActive || isHovering ? 1.0 : 0.0)
                .help("Close tab (⌘W)")
            }
            .padding(.horizontal, 9)
            .frame(height: 37)

            // Agent Arrival Flash: 2px warm orange #ff7a3c bottom sweep animation
            if tab.arrivalFlashId != nil {
                GeometryReader { geo in
                    Rectangle()
                        .fill(
                            LinearGradient(
                                colors: [
                                    BomcadTheme.accent.opacity(0.25),
                                    BomcadTheme.accent,
                                    BomcadTheme.accentHover
                                ],
                                startPoint: .leading,
                                endPoint: .trailing
                            )
                        )
                        .frame(width: max(0, geo.size.width * sweepProgress), height: 2)
                        .shadow(color: BomcadTheme.accent.opacity(0.75), radius: 4, x: 0, y: 0)
                        .frame(maxWidth: .infinity, maxHeight: .infinity, alignment: .bottomLeading)
                }
                .allowsHitTesting(false)
            }

            // Subtle separator between inactive tabs
            if showTrailingDivider {
                HStack {
                    Spacer()
                    Rectangle()
                        .fill(BomcadTheme.hairline)
                        .frame(width: 1, height: 16)
                        .padding(.bottom, 10)
                }
                .allowsHitTesting(false)
            }
        }
        .frame(minWidth: 118, idealWidth: 176, maxWidth: 220, maxHeight: 37)
        .contentShape(Rectangle())
        .onTapGesture(perform: onSelect)
        .onHover { hovering in
            isHovering = hovering
        }
        .onAppear {
            triggerSweepIfNeeded()
        }
        .onChange(of: tab.arrivalFlashId) { _, _ in
            triggerSweepIfNeeded()
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel(tab.title)
    }

    private func triggerSweepIfNeeded() {
        guard tab.arrivalFlashId != nil else {
            sweepProgress = 0
            return
        }
        sweepProgress = 0
        withAnimation(.easeOut(duration: 0.65)) {
            sweepProgress = 1.0
        }
    }
}

// MARK: - Left Place Rail Button

private struct PlaceRailButton: View {
    let place: BomcadPlace
    let shortcutNumber: Int
    let isSelected: Bool
    let badgeCount: Int?
    let showLiveMcpDot: Bool
    let action: () -> Void

    @State private var isHovering: Bool = false

    private var shortLabel: String {
        switch place {
        case .parts: return "Parts"
        case .changes: return "Changes"
        case .guides: return "Guides"
        case .cost: return "Cost"
        case .build: return "Build"
        case .agent: return "Agent"
        }
    }

    var body: some View {
        Button(action: action) {
            ZStack(alignment: .leading) {
                // Active warm-orange left indicator bar
                if isSelected {
                    Capsule()
                        .fill(BomcadTheme.accent)
                        .frame(width: 3, height: 26)
                        .offset(x: 1)
                }

                VStack(spacing: 3.5) {
                    ZStack(alignment: .topTrailing) {
                        Image(systemName: place.systemImage)
                            .font(.system(size: 16, weight: isSelected ? .semibold : .regular))
                            .foregroundStyle(
                                isSelected
                                    ? BomcadTheme.accent
                                    : (isHovering ? BomcadTheme.textPrimary : BomcadTheme.textSecondary)
                            )
                            .frame(width: 26, height: 22)

                        if showLiveMcpDot {
                            Circle()
                                .fill(BomcadTheme.okGreen)
                                .frame(width: 7, height: 7)
                                .overlay(
                                    Circle().strokeBorder(Color(hex: 0x141A1E), lineWidth: 1.5)
                                )
                                .offset(x: 2, y: -1)
                        } else if let count = badgeCount, count > 0, !isSelected {
                            Text(count > 999 ? "999+" : "\(count)")
                                .font(BomcadTheme.mono(8, weight: .bold))
                                .monospacedDigit()
                                .foregroundStyle(BomcadTheme.textSecondary)
                                .padding(.horizontal, 3.5)
                                .padding(.vertical, 0.5)
                                .background(BomcadTheme.cardBg, in: Capsule())
                                .offset(x: 7, y: -4)
                        }
                    }

                    Text(shortLabel)
                        .font(.system(size: 9.5, weight: isSelected ? .semibold : .medium))
                        .foregroundStyle(
                            isSelected
                                ? BomcadTheme.textPrimary
                                : (isHovering ? BomcadTheme.textPrimary : BomcadTheme.textTertiary)
                        )
                        .lineLimit(1)
                }
                .frame(width: 48, height: 46)
                .background(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .fill(
                            isSelected
                                ? BomcadTheme.cardBg
                                : (isHovering ? Color.white.opacity(0.05) : Color.clear)
                        )
                )
                .overlay(
                    RoundedRectangle(cornerRadius: 9, style: .continuous)
                        .strokeBorder(
                            isSelected ? BomcadTheme.hairlineStrong : Color.clear,
                            lineWidth: 1
                        )
                )
                .frame(maxWidth: .infinity)
            }
            .frame(height: 48)
        }
        .buttonStyle(.plain)
        .onHover { hovering in
            isHovering = hovering
        }
        .help("\(place.title) — \(place.subtitle) (⌘\(shortcutNumber))")
        .accessibilityIdentifier("rail.\(place.rawValue)")
    }
}
