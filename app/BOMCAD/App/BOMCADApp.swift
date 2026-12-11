import AppKit
import Foundation
import SwiftUI

// MARK: - Active Viewport Capture Registry

/// Bridges File -> Save Picture (Cmd+Shift+E) and automated QA capture to whichever
/// live Metal viewport (3D CAD, Print playback, or Fit bench) is currently mounted.
@MainActor
public final class BomcadCaptureRegistry {
    public static let shared = BomcadCaptureRegistry()

    public var captureActiveViewport: (@MainActor () -> (data: Data, suggestedName: String)?)?
    public var captureMetalOverlay: (@MainActor () -> (data: Data, frameInWindow: NSRect)?)?

    private init() {}

    public func saveActivePicture(store: AppStore) {
        if let capture = captureActiveViewport?() {
            store.savePictureDialog(pngData: capture.data, suggestedName: capture.suggestedName)
            return
        }

        if let modelKey = store.activeTab?.kind.modelKey ?? store.defaultModelKey,
           let data = store.renderPNG(modelKey: modelKey) {
            let suggested = store.activeTab?.title ?? store.overview.name
            store.savePictureDialog(pngData: data, suggestedName: suggested)
            return
        }

        store.showToast("Open a 3D, Print, or Fit view to save a picture")
    }
}

// MARK: - Unified URL, File & Folder Drop Handler

@MainActor
public enum BomcadFileDropHandler {
    private static let supportedSingleExtensions: Set<String> = [
        "stl", "3mf", "glb", "gltf", "obj", "step", "stp", "gcode", "mesh"
    ]

    public static func isSupportedCADOrPrintFile(_ url: URL) -> Bool {
        guard url.isFileURL else { return false }
        let name = url.lastPathComponent.lowercased()
        if name.hasSuffix(".gcode.3mf") || name.hasSuffix(".step.mesh") {
            return true
        }
        return supportedSingleExtensions.contains(url.pathExtension.lowercased())
    }

    public static func isPrintFile(_ url: URL) -> Bool {
        let name = url.lastPathComponent.lowercased()
        return name.hasSuffix(".gcode.3mf") || name.hasSuffix(".gcode")
    }

    public static func isDirectory(_ url: URL) -> Bool {
        guard url.isFileURL else { return false }
        let values = try? url.resourceValues(forKeys: [.isDirectoryKey])
        return values?.isDirectory == true
    }

    @discardableResult
    public static func handle(urls: [URL], store: AppStore) -> Bool {
        var handledAny = false

        for url in urls {
            if let scheme = url.scheme?.lowercased(),
               scheme == "bomcad" || scheme == "https" || scheme == "http" {
                if DeepLinkRouter.parse(url) != nil {
                    store.handleDeepLink(url: url)
                    handledAny = true
                    continue
                }
            }

            guard url.isFileURL else { continue }
            let standardized = url.standardizedFileURL

            if isDirectory(standardized) {
                store.openFolder(url: standardized)
                handledAny = true
                continue
            }

            if standardized.pathExtension.lowercased() == "pdf" {
                if openPDFIfInsideProject(standardized, store: store) {
                    handledAny = true
                    continue
                }
            }

            if isSupportedCADOrPrintFile(standardized) {
                openSingleCADOrPrintFile(standardized, store: store)
                handledAny = true
            }
        }

        return handledAny
    }

    private static func openPDFIfInsideProject(_ url: URL, store: AppStore) -> Bool {
        let path = url.path
        if let guide = store.guides.first(where: {
            $0.absolutePath == path || $0.path == path || ($0.path as NSString).lastPathComponent == url.lastPathComponent
        }) {
            store.openGuideTab(guidePath: guide.path)
            return true
        }
        return false
    }

    private static func openSingleCADOrPrintFile(_ fileURL: URL, store: AppStore) {
        let path = fileURL.path
        let fileName = fileURL.lastPathComponent

        // If already inside the open project, focus matching plate or model without reloading.
        if let projectRoot = store.currentProjectURL?.standardizedFileURL.path,
           path.hasPrefix(projectRoot) {
            if openMatchingItemInLoadedProject(fileURL: fileURL, store: store) {
                return
            }
        }

        // Try opening the file directly (supported when core accepts single-file paths).
        store.openFolder(url: fileURL)
        if store.loadError != nil {
            // Fall back to opening the enclosing directory so the project/folder loads cleanly.
            store.openFolder(url: fileURL.deletingLastPathComponent())
        }

        if openMatchingItemInLoadedProject(fileURL: fileURL, store: store) {
            return
        }

        // Open the first available plate or 3D model in the newly loaded session.
        if isPrintFile(fileURL), let firstPlate = store.plates.first {
            store.openPrintTab(plateId: firstPlate.id, materialId: firstPlate.material)
        } else if let defaultKey = store.defaultModelKey {
            store.openPartTab(materialId: "", modelKey: defaultKey, subMode: .view3D)
        } else {
            store.showToast("Opened \(fileName)")
        }
    }

    private static func openMatchingItemInLoadedProject(fileURL: URL, store: AppStore) -> Bool {
        let fullPath = fileURL.path
        let fileName = fileURL.lastPathComponent.lowercased()
        let stem = fileURL.deletingPathExtension().lastPathComponent.lowercased()

        if isPrintFile(fileURL) || fileName.hasSuffix(".3mf") {
            if let matchedPlate = store.plates.first(where: { plate in
                plate.replayPath == fullPath
                    || plate.resolvedOpenPath == fullPath
                    || (plate.replayPath as NSString?)?.lastPathComponent.lowercased() == fileName
                    || (plate.resolvedOpenPath as NSString?)?.lastPathComponent.lowercased() == fileName
                    || plate.id.lowercased() == stem
            }) {
                store.openPrintTab(plateId: matchedPlate.id, materialId: matchedPlate.material)
                return true
            }
        }

        if let matchedModel = store.overview.modelsList.first(where: { model in
            model.path == fullPath
                || (model.path as NSString).lastPathComponent.lowercased() == fileName
                || model.key.lowercased() == stem
        }) {
            store.openPartTab(
                materialId: matchedModel.materialId ?? "",
                modelKey: matchedModel.key,
                subMode: .view3D
            )
            return true
        }

        return false
    }
}

// MARK: - AppKit Delegate (URL Schemes, Universal Links & Finder Drops)

@MainActor
public final class BomcadAppDelegate: NSObject, NSApplicationDelegate {
    public weak var store: AppStore?
    private var pendingURLs: [URL] = []

    public func bind(store: AppStore) {
        self.store = store
        NSApp.appearance = NSAppearance(named: .darkAqua)

        if !pendingURLs.isEmpty {
            let queued = pendingURLs
            pendingURLs.removeAll()
            _ = BomcadFileDropHandler.handle(urls: queued, store: store)
        }
    }

    public func applicationDidFinishLaunching(_ notification: Notification) {
        NSApp.appearance = NSAppearance(named: .darkAqua)
    }

    public func application(_ application: NSApplication, open urls: [URL]) {
        guard !urls.isEmpty else { return }
        if let store {
            _ = BomcadFileDropHandler.handle(urls: urls, store: store)
        } else {
            pendingURLs.append(contentsOf: urls)
        }
    }

    public func application(_ sender: NSApplication, openFile filename: String) -> Bool {
        let url = URL(fileURLWithPath: filename)
        application(sender, open: [url])
        return true
    }

    public func application(_ sender: NSApplication, openFiles filenames: [String]) {
        let urls = filenames.map { URL(fileURLWithPath: $0) }
        application(sender, open: urls)
        sender.reply(toOpenOrPrint: .success)
    }

    public func application(
        _ application: NSApplication,
        continue userActivity: NSUserActivity,
        restorationHandler: @escaping ([any NSUserActivityRestoring]) -> Void
    ) -> Bool {
        guard userActivity.activityType == NSUserActivityTypeBrowsingWeb,
              let url = userActivity.webpageURL else {
            return false
        }
        if let store {
            store.handleDeepLink(url: url)
        } else {
            pendingURLs.append(url)
        }
        return true
    }

    public func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool {
        true
    }
}

// MARK: - Application Entry Point

@main
public struct BOMCADApp: App {
    @NSApplicationDelegateAdaptor(BomcadAppDelegate.self) private var appDelegate
    @State private var store = AppStore()

    public init() {}

    public var body: some Scene {
        WindowGroup {
            MainWindowView(store: store)
                .frame(minWidth: 1024, minHeight: 680)
                .preferredColorScheme(.dark)
                .onAppear {
                    appDelegate.bind(store: store)
                }
                .onOpenURL { url in
                    _ = BomcadFileDropHandler.handle(urls: [url], store: store)
                }
                .onContinueUserActivity(NSUserActivityTypeBrowsingWeb) { activity in
                    if let url = activity.webpageURL {
                        store.handleDeepLink(url: url)
                    }
                }
        }
        .windowStyle(.hiddenTitleBar)
        .defaultSize(width: 1440, height: 900)
        .commands {
            // MARK: File Menu
            CommandGroup(replacing: .newItem) {
                Button("Open Project Folder…") {
                    store.openFolderPanel()
                }
                .keyboardShortcut("o", modifiers: .command)

                Button("Open Sample Product") {
                    store.openSample()
                }

                Menu("Open Recent") {
                    if store.recentProjects.entries.isEmpty {
                        Text("No Recent Projects")
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(store.recentProjects.entries) { entry in
                            Button(entry.name) {
                                store.openRecentProject(entry)
                            }
                        }
                        Divider()
                        Button("Clear Recent") {
                            store.recentProjects.clearAll()
                        }
                    }
                }

                Divider()

                Button("Reload Folder") {
                    store.reloadCurrentProject()
                }
                .keyboardShortcut("r", modifiers: .command)

                Button("Close Tab") {
                    if let activeId = store.activeTabId {
                        store.closeTab(id: activeId)
                    }
                }
                .keyboardShortcut("w", modifiers: .command)
                .disabled(store.activeTabId == nil)

                Divider()

                Button("Save Picture…") {
                    BomcadCaptureRegistry.shared.saveActivePicture(store: store)
                }
                .keyboardShortcut("e", modifiers: [.command, .shift])
            }

            // MARK: View Menu
            CommandGroup(after: .toolbar) {
                Button("Find Across Project…") {
                    store.isCommandPalettePresented = true
                }
                .keyboardShortcut("k", modifiers: .command)

                Divider()

                Button("Jump to Parts") {
                    store.selectPlace(.parts)
                }
                .keyboardShortcut("1", modifiers: .command)

                Button("Changes") {
                    store.selectPlace(.changes)
                }
                .keyboardShortcut("2", modifiers: .command)

                Button("Guides") {
                    store.selectPlace(.guides)
                }
                .keyboardShortcut("3", modifiers: .command)

                Button("Cost") {
                    store.selectPlace(.cost)
                }
                .keyboardShortcut("4", modifiers: .command)

                Button("Build") {
                    store.selectPlace(.build)
                }
                .keyboardShortcut("5", modifiers: .command)

                Button("Your Agent") {
                    store.selectPlace(.agent)
                }
                .keyboardShortcut("6", modifiers: .command)
            }

            // MARK: Agent Menu
            CommandMenu("Agent") {
                Button(
                    store.mcpStatus.running
                        ? "Stop Local MCP Server (:\(store.mcpStatus.port))"
                        : "Start Local MCP Server"
                ) {
                    store.toggleMcpServer()
                }

                Button("Copy Agent Connect Command") {
                    store.copyMcpConnectCommand()
                }
                .disabled(!store.mcpStatus.running)

                Divider()

                Button("Open Your Agent") {
                    store.selectPlace(.agent)
                }
            }
        }
    }
}
