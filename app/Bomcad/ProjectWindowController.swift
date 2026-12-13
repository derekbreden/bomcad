import AppKit
import Engine
import Part3D
import Places
import Remote
import Stage
import SwiftUI
import UniformTypeIdentifiers

extension NSToolbarItem.Identifier {
    static let navigation = Self("navigation")
    static let mode = Self("mode")
    static let browserWorkbench = Self("browserWorkbench")
    static let share = Self("share")
}

/// One tab: a window in its project's tab group, with the sidebar, the view and Details.
final class ProjectWindowController: NSWindowController, NSWindowDelegate {
    let session: ProjectSession
    let slot = TabSlot()
    private var pendingView: ViewSpec?
    private var pendingHistory: TabModel.History
    private let split = ProjectSplitViewController()
    private var inspectorVisibility: NSKeyValueObservation?
    private var navigation: NSToolbarItemGroup?
    private var modeGroup: NSToolbarItemGroup?
    private var modes: [String] = []
    private var shownModes: [String] = []
    private var resolved: ResolvedView?
    /// A readable title for the view, when the engine's own title is its raw name.
    private var readableTitle: String?
    private var watching: Task<Void, Never>?
    private var resolving: Task<Void, Never>?

    init(session: ProjectSession, view: ViewSpec?, history: TabModel.History) {
        self.session = session
        // A view of a model with no model named (left by an older version) opens the project's
        // first view instead, so no tab is titled by its mode alone.
        pendingView = view.flatMap { ["3d", "print", "fit"].contains($0.view) && $0.name == nil ? nil : $0 }
        pendingHistory = history
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 1280, height: 800),
            styleMask: [.titled, .closable, .miniaturizable, .resizable, .fullSizeContentView],
            backing: .buffered, defer: true)
        window.tabbingMode = .preferred
        window.tabbingIdentifier = "project:" + session.root.path(percentEncoded: false)
        window.toolbarStyle = .unifiedCompact
        window.isRestorable = false
        window.minSize = NSSize(width: 760, height: 480)
        window.title = session.folderName
        super.init(window: window)
        window.delegate = self
        slot.folderName = session.folderName
        slot.retry = { [weak session] in session?.retry() }
        slot.chooseFolder = { [weak session] in
            guard let session else { return }
            AppModel.shared.chooseFolder(replacing: session)
        }
        slot.close = { [weak window] in window?.performClose(nil) }
        buildPanes()
        buildToolbar()
        window.initialFirstResponder = contentView
        window.setContentSize(NSSize(width: 1280, height: 800))
        sessionDidChange()
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("ProjectWindowController is made in code") }

    var tab: TabModel? { slot.tab }

    /// What the tab shows, or will show once the project is open.
    var currentView: ViewSpec { tab?.current ?? pendingView ?? ViewSpec(view: "parts") }

    var savedTab: SavedWindows.Tab {
        SavedWindows.Tab(view: tab?.viewAsItStands ?? pendingView, history: tab?.history ?? pendingHistory)
    }

    /// The content column's view: where the stage is.
    var contentView: NSView? { split.splitViewItems.count > 1 ? split.splitViewItems[1].viewController.view : nil }

    /// Puts keyboard focus on what the tab shows, its stage when it has one, rather than on the
    /// sidebar's search field, once the content has had a moment to appear.
    func focusContent() {
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) { [weak self] in
            guard let self, let window, let content = contentView else { return }
            if let stage = Self.stage(in: content), window.makeFirstResponder(stage) { return }
            if !window.makeFirstResponder(content) { window.makeFirstResponder(nil) }
        }
    }

    private static func stage(in view: NSView) -> NSView? {
        if view is StageLayerView { return view }
        return view.subviews.lazy.compactMap { stage(in: $0) }.first
    }

    // MARK: Building the window

    private func buildPanes() {
        func host<Content: View>(_ view: Content) -> NSHostingController<Content> {
            let controller = NSHostingController(rootView: view)
            controller.sizingOptions = []
            return controller
        }
        let sidebar = NSSplitViewItem(sidebarWithViewController: host(SidebarPane(slot: slot)))
        sidebar.minimumThickness = 238
        sidebar.maximumThickness = 420
        sidebar.preferredThicknessFraction = 0.215

        let content = NSSplitViewItem(viewController: host(ContentPane(slot: slot)))
        content.automaticallyAdjustsSafeAreaInsets = true
        content.minimumThickness = 360

        let inspector = NSSplitViewItem(inspectorWithViewController: host(InspectorPane(slot: slot)))
        inspector.minimumThickness = 268
        inspector.maximumThickness = 420

        split.splitViewItems = [sidebar, content, inspector]
        split.splitView.autosaveName = "ProjectWindowSplit"
        inspectorVisibility = inspector.observe(\.isCollapsed, options: [.initial, .new]) { [weak slot] _, change in
            guard let collapsed = change.newValue else { return }
            Task { @MainActor in slot?.fit.inspectorVisible = !collapsed }
        }
        window?.contentViewController = split
    }

    private func buildToolbar() {
        let toolbar = NSToolbar(identifier: "ProjectWindow")
        toolbar.delegate = self
        toolbar.displayMode = .iconOnly
        toolbar.allowsUserCustomization = true
        toolbar.centeredItemIdentifiers = [.mode]
        window?.toolbar = toolbar
    }

    // MARK: The project and the tab

    /// Follows the project as it opens, fails or opens again.
    func sessionDidChange() {
        switch session.state {
        case .opening:
            slot.phase = .waiting("Opening “\(session.folderName)”…")
        case .failed(let error):
            if let tab {
                pendingView = tab.current
                pendingHistory = tab.history
            }
            slot.phase = .failed(error)
        case .open(let info):
            if let tab, tab.project == info { break }
            if let view = pendingView {
                makeTab(info, view)
            } else {
                slot.phase = .waiting("Looking for the project's parts…")
                Task {
                    let view = await session.firstView()
                    if case .open(let now) = session.state, now == info, tab == nil { makeTab(info, view) }
                }
            }
        }
        updateChrome()
    }

    private func makeTab(_ info: ProjectInfo, _ view: ViewSpec) {
        let tab = TabModel(engine: session.engine, project: info, view: view)
        tab.restore(pendingHistory)
        tab.onOpenTab = { [weak self] view in
            guard let self else { return }
            session.openTab(view, beside: window)
        }
        tab.onCopyLink = { [weak self] view in self?.copyLink(of: view) }
        pendingView = nil
        slot.phase = .ready(tab)
        watching?.cancel()
        watching = Task { [weak self] in
            var previous: ViewSpec?
            for await current in Observations({ tab.current }) {
                if previous?.showsSameThing(as: current) != true {
                    self?.resolved = nil
                    self?.readableTitle = nil
                    self?.modes = stageModes.contains(current.view) ? stageModes : []
                    self?.updateChrome()
                    self?.resolveTitle()
                    self?.reportRemoteView()
                    previous = current
                }
                AppModel.shared.stateDidChange()
            }
        }
    }

    /// Shows a view in this tab, now or once the project is open.
    func show(_ view: ViewSpec) {
        if let tab {
            tab.show(view)
        } else {
            pendingView = view
        }
    }

    private func resolveTitle() {
        resolving?.cancel()
        guard let tab else { return }
        let view = tab.current
        if view.view == "books" {
            self.resolved = nil
            readableTitle = "Books"
            self.modes = []
            updateChrome()
            return
        }
        if view.view == "erp" {
            self.resolved = nil
            readableTitle = "Enterprise ERP"
            self.modes = []
            updateChrome()
            return
        }
        if view.options["file"]?.string != nil {
            self.resolved = nil
            readableTitle = view.name ?? "3D Variant"
            self.modes = ["3d"]
            updateChrome()
            return
        }
        let project = tab.project.project
        let engine = session.engine
        resolving = Task { [weak self] in
            let resolved = try? await engine.call(
                "view.resolve", ["project": project, "view": JSONValue.object(view.object).any], as: ResolvedView.self)
            let readable = await ViewTitles.readable(view, resolved: resolved?.title, project: project, engine: engine)
            var modes = view.view == "3d" ? stageModes : [view.view]
            if ["print", "fit"].contains(view.view), let name = view.name,
                let details = try? await engine.call("part.details", ["project": project, "name": name], as: PartDetails.self)
            {
                modes = details.item.views.contains("3d") ? stageModes : details.item.views
            }
            guard !Task.isCancelled, let self else { return }
            self.resolved = resolved
            readableTitle = readable
            self.modes = stageModes.filter { modes.contains($0) || $0 == view.view }
            updateChrome()
            reportRemoteView()
        }
    }

    /// Title, subtitle, back and forward, and the mode picker, for what the tab shows now.
    private func updateChrome() {
        guard let window else { return }
        guard let tab else {
            setTitle(session.folderName)
            window.subtitle = ""
            navigation?.subitems.forEach { $0.isEnabled = false }
            setModes([], selected: nil)
            return
        }
        let view = tab.current
        let title = readableTitle ?? resolved?.title ?? ViewTitles.placeholder(for: view)
        setTitle(title, tab: view.tabTitle(title))
        window.subtitle = ""

        if let navigation, navigation.subitems.count == 2 {
            navigation.subitems[0].isEnabled = tab.canGoBack
            navigation.subitems[1].isEnabled = tab.canGoForward
        }

        let shown = stageModes.contains(view.view) ? (modes.contains(view.view) ? modes : [view.view]) : []
        setModes(shown, selected: view.view)
    }

    /// The window's title and its tab's (`tab`, when it differs), the tab's cut in the middle
    /// when it is long.
    private func setTitle(_ title: String, tab: String? = nil) {
        guard let window else { return }
        let tabTitle = tab ?? title
        window.title = ViewTitles.middleTruncated(title, limit: 72)
        let style = NSMutableParagraphStyle()
        style.lineBreakMode = .byTruncatingMiddle
        style.alignment = .center
        window.tab.attributedTitle = NSAttributedString(string: tabTitle, attributes: [.paragraphStyle: style])
        window.tab.toolTip = tabTitle
    }

    /// All three modes stay in place as the user moves between models.
    private func setModes(_ modes: [String], selected: String?) {
        guard let modeGroup else {
            shownModes = modes
            return
        }
        if modes != shownModes {
            shownModes = modes
            modeGroup.subitems = modes.map { mode in
                let item = NSToolbarItem(itemIdentifier: NSToolbarItem.Identifier("mode." + mode))
                item.label = Place.title(of: mode)
                item.title = Place.title(of: mode)
                item.toolTip = "Show \(Place.title(of: mode))"
                return item
            }
        }
        modeGroup.selectedIndex = selected.flatMap { modes.firstIndex(of: $0) } ?? -1
        modeGroup.isHidden = modes.count < 2
    }

    private func show(mode: String) {
        guard let tab, stageModes.contains(mode), tab.current.view != mode else { return }
        tab.switchMode(to: mode)
    }

    // MARK: Window

    func windowWillClose(_ notification: Notification) {
        watching?.cancel()
        resolving?.cancel()
        session.windowDidClose(self)
    }

    func windowDidBecomeKey(_ notification: Notification) {
        AppModel.shared.stateDidChange()
        reportRemoteView()
    }

    private func reportRemoteView() {
        guard let tab, window?.isKeyWindow == true || window == NSApp.mainWindow else { return }
        let view = tab.viewAsItStands
        let title = readableTitle ?? resolved?.title ?? ViewTitles.placeholder(for: view)
        RemoteModel.shared(for: session.engine).reportActiveView(
            project: tab.project.project,
            view: view,
            title: title
        )
    }

    // MARK: Actions

    /// ⌘T and the tab bar's +: a new tab on what this tab shows.
    @IBAction override func newWindowForTab(_ sender: Any?) {
        session.openTab(tab?.viewAsItStands ?? pendingView, beside: window)
    }

    @objc func closeTabGroup(_ sender: Any?) {
        for window in window?.tabbedWindows ?? [window].compactMap(\.self) { window.performClose(sender) }
    }

    @objc func goBack(_ sender: Any?) { tab?.goBack() }

    @objc func goForward(_ sender: Any?) { tab?.goForward() }

    @objc func navigate(_ sender: NSToolbarItemGroup) {
        sender.selectedIndex == 0 ? tab?.goBack() : tab?.goForward()
    }

    @objc func modeChosen(_ sender: NSToolbarItemGroup) {
        if shownModes.indices.contains(sender.selectedIndex) { show(mode: shownModes[sender.selectedIndex]) }
    }

    /// View › 3D, Print, Fit: the menu item's tag indexes `stageModes`.
    @objc func showMode(_ sender: NSMenuItem) {
        guard stageModes.indices.contains(sender.tag) else { return }
        show(mode: stageModes[sender.tag])
    }

    /// Go › a place: the menu item's represented object is the place.
    @objc func goToPlace(_ sender: NSMenuItem) {
        guard let place = sender.representedObject as? String, let tab else { return }
        tab.show(ViewSpec(view: Place.view(of: place)))
    }

    @objc func toggleDetails(_ sender: Any?) { split.toggleInspector(sender) }

    @objc func openQuickly(_ sender: Any?) {
        guard let tab, let window else { return }
        OpenQuicklyController.show(for: tab, over: window)
    }

    @objc func copyLink(_ sender: Any?) {
        guard let tab else { return }
        copyLink(of: tab.viewAsItStands)
    }

    /// Writes a view as a link, with the project it is in, and puts it on the pasteboard.
    func copyLink(of view: ViewSpec) {
        guard let tab, let info = session.info else { return }
        var view = view
        if view == tab.current { view = tab.viewAsItStands }
        view.options["in"] = .string(session.root.path(percentEncoded: false))
        view.options["project"] = .string(info.id)
        let engine = session.engine
        Task {
            do {
                let formatted: FormattedLink = try await engine.call("link.format", ["view": JSONValue.object(view.object).any])
                let pasteboard = NSPasteboard.general
                pasteboard.clearContents()
                pasteboard.setString(formatted.link, forType: .string)
                pasteboard.setString(formatted.link, forType: .URL)
            } catch {
                presentFailure("Couldn't copy the link", error, in: window)
            }
        }
    }

    /// Edit › Copy with nothing else to copy: the pick, when something is selected.
    @objc func copy(_ sender: Any?) { copyPick(sender) }

    @objc func copyPick(_ sender: Any?) {
        guard let pick = tab?.pick else { return }
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(pick, forType: .string)
    }

    @objc func copyPicture(_ sender: Any?) {
        Task {
            guard let png = await picture() else {
                presentFailure("Couldn't copy the picture", EngineError(code: "internal", message: "The view could not be drawn."), in: window)
                return
            }
            NSPasteboard.general.clearContents()
            NSPasteboard.general.setData(png, forType: .png)
        }
    }

    @objc func savePicture(_ sender: Any?) {
        guard let window else { return }
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.png]
        panel.nameFieldStringValue = window.title + ".png"
        panel.beginSheetModal(for: window) { [weak self] response in
            guard response == .OK, let url = panel.url, let self else { return }
            Task {
                do {
                    guard let png = await self.picture() else {
                        throw EngineError(code: "internal", message: "The view could not be drawn.")
                    }
                    try png.write(to: url, options: .atomic)
                } catch {
                    presentFailure("Couldn't save the picture", error, in: window)
                }
            }
        }
    }

    /// The tab's view as PNG: the stage's own drawing where there is a stage, else the content column.
    func picture() async -> Data? {
        guard let view = contentView else { return nil }
        let scale = window?.backingScaleFactor ?? 2
        if let stage = tab?.stagePicture,
            let png = await stage(Int(view.bounds.width * scale), Int(view.bounds.height * scale))
        {
            return png
        }
        guard let rep = view.bitmapImageRepForCachingDisplay(in: view.bounds) else { return nil }
        view.cacheDisplay(in: view.bounds, to: rep)
        return rep.representation(using: .png, properties: [:])
    }

    @objc func revealInFinder(_ sender: Any?) {
        let root = session.root
        guard let tab else {
            NSWorkspace.shared.activateFileViewerSelecting([root])
            return
        }
        let engine = session.engine
        let view = tab.current
        Task {
            let resolved = try? await engine.call(
                "view.resolve", ["project": tab.project.project, "view": JSONValue.object(view.object).any], as: ResolvedView.self)
            let file = resolved?.sceneFile.map { URL(fileURLWithPath: $0) }
            NSWorkspace.shared.activateFileViewerSelecting([file ?? root])
        }
    }

    @objc func revealProject(_ sender: Any?) {
        NSWorkspace.shared.activateFileViewerSelecting([session.root])
    }

    @objc func openBrowserWorkbench(_ sender: Any?) {
        let workspace = session.root.path(percentEncoded: false)
        Task {
            let outcome = await ErpBrowserLauncher.openWorkbench(workspace: workspace)
            if case .needsManualLaunch(let url, let command) = outcome {
                let alert = NSAlert()
                alert.messageText = "Open Browser ERP Workbench"
                alert.informativeText = "Start the local BOMCAD server in Terminal:\n\n\(command)\n\nOr open \(url.absoluteString) directly if it is already running."
                alert.addButton(withTitle: "Copy Command & Open URL")
                alert.addButton(withTitle: "Copy Command")
                alert.addButton(withTitle: "Cancel")
                let choice = alert.runModal()
                if choice == .alertFirstButtonReturn || choice == .alertSecondButtonReturn {
                    NSPasteboard.general.clearContents()
                    NSPasteboard.general.setString(command, forType: .string)
                }
                if choice == .alertFirstButtonReturn {
                    NSWorkspace.shared.open(url)
                }
            }
        }
    }
}

// MARK: - Menus

extension ProjectWindowController: NSMenuItemValidation {
    func validateMenuItem(_ item: NSMenuItem) -> Bool {
        switch item.action {
        case #selector(goBack(_:)): return tab?.canGoBack ?? false
        case #selector(goForward(_:)): return tab?.canGoForward ?? false
        case #selector(showMode(_:)):
            guard let tab, stageModes.indices.contains(item.tag) else { return false }
            let mode = stageModes[item.tag]
            item.state = tab.current.view == mode ? .on : .off
            return stageModes.contains(tab.current.view) && (modes.contains(mode) || tab.current.view == mode)
        case #selector(goToPlace(_:)):
            guard let place = item.representedObject as? String, let tab else { return false }
            item.state = Place.view(of: place) == tab.current.view ? .on : .off
            return place == "books" || place == "erp" || tab.project.places.contains(place)
        case #selector(copy(_:)), #selector(copyPick(_:)): return tab?.pick != nil
        case #selector(compareWithPrevious(_:)): return tab.map { PreviousVersions.of($0).held() } ?? false
        case #selector(copyLink(_:)), #selector(copyPicture(_:)), #selector(savePicture(_:)), #selector(openQuickly(_:)):
            return tab != nil
        case #selector(toggleDetails(_:)):
            let collapsed = split.splitViewItems.last?.isCollapsed ?? true
            item.title = collapsed ? "Show Details" : "Hide Details"
            return true
        default: return true
        }
    }
}

// MARK: - Toolbar

extension ProjectWindowController: NSToolbarDelegate {
    func toolbarDefaultItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        [
            .flexibleSpace, .toggleSidebar, .sidebarTrackingSeparator, .navigation, .mode, .flexibleSpace,
            .browserWorkbench, .share,
            .inspectorTrackingSeparator, .flexibleSpace, .toggleInspector,
        ]
    }

    func toolbarAllowedItemIdentifiers(_ toolbar: NSToolbar) -> [NSToolbarItem.Identifier] {
        toolbarDefaultItemIdentifiers(toolbar) + [.space]
    }

    func toolbar(
        _ toolbar: NSToolbar, itemForItemIdentifier identifier: NSToolbarItem.Identifier, willBeInsertedIntoToolbar flag: Bool
    ) -> NSToolbarItem? {
        switch identifier {
        case .navigation:
            let group = NSToolbarItemGroup(
                itemIdentifier: identifier,
                images: [
                    NSImage(systemSymbolName: "chevron.backward", accessibilityDescription: "Back")!,
                    NSImage(systemSymbolName: "chevron.forward", accessibilityDescription: "Forward")!,
                ],
                selectionMode: .momentary, labels: ["Back", "Forward"], target: self, action: #selector(navigate(_:)))
            group.label = "Back/Forward"
            group.paletteLabel = "Back/Forward"
            group.toolTip = "See the views this tab showed before"
            group.isNavigational = true
            group.autovalidates = false
            group.subitems.forEach { $0.isEnabled = false }
            navigation = group
            updateChrome()
            return group
        case .mode:
            let titles = stageModes.map(Place.title(of:))
            let group = NSToolbarItemGroup(
                itemIdentifier: identifier, titles: titles, selectionMode: .selectOne, labels: titles, target: self,
                action: #selector(modeChosen(_:)))
            group.label = "Mode"
            group.controlRepresentation = .expanded
            group.visibilityPriority = .user
            group.paletteLabel = "Mode"
            group.toolTip = "Show this part in 3D, as a print, or where it fits"
            group.autovalidates = false
            modeGroup = group
            let shown = shownModes
            shownModes = stageModes
            setModes(shown, selected: tab?.current.view)
            updateChrome()
            return group
        case .browserWorkbench:
            let item = NSToolbarItem(itemIdentifier: identifier)
            item.image = NSImage(systemSymbolName: "globe", accessibilityDescription: "Open Browser Workbench")
            item.label = "Browser Workbench"
            item.paletteLabel = "Open Browser Workbench"
            item.toolTip = "Launch or open bomcad serve ERP workbench in your browser"
            item.target = self
            item.action = #selector(openBrowserWorkbench(_:))
            return item
        case .share:
            let item = NSMenuToolbarItem(itemIdentifier: identifier)
            item.image = NSImage(systemSymbolName: "square.and.arrow.up", accessibilityDescription: "Share")
            item.label = "Share"
            item.paletteLabel = "Share"
            item.toolTip = "Copy a link or a picture of this view"
            item.showsIndicator = false
            let menu = NSMenu()
            menu.addItem(withTitle: "Copy Link", action: #selector(copyLink(_:)), keyEquivalent: "")
            menu.addItem(withTitle: "Copy Picture", action: #selector(copyPicture(_:)), keyEquivalent: "")
            menu.addItem(withTitle: "Save Picture…", action: #selector(savePicture(_:)), keyEquivalent: "")
            menu.addItem(.separator())
            menu.addItem(withTitle: "Reveal in Finder", action: #selector(revealInFinder(_:)), keyEquivalent: "")
            item.menu = menu
            return item
        default:
            return nil
        }
    }
}

/// The places of a project and the names people see for views.
enum Place {
    /// Places in the order the Go menu shows them, as `project.open` names them. A `cost` view
    /// opens Materials, so it is not a place of its own.
    static let all = ["parts", "checks", "changes", "guides", "build", "books", "erp"]

    /// The link view that shows a place.
    static func view(of place: String) -> String {
        switch place {
        case "checks": "check"
        case "changes": "change"
        case "guides": "guide"
        default: place
        }
    }

    static func title(of viewOrPlace: String) -> String {
        switch viewOrPlace {
        case "3d": "3D"
        case "print": "Print"
        case "fit": "Fit"
        case "parts": "Parts"
        case "check", "checks": "Checks"
        case "change", "changes": "Changes"
        case "guide", "guides": "Guides"
        case "cost", "build": "Materials"
        case "books": "Books"
        case "erp": "Enterprise ERP"
        default: viewOrPlace.capitalized
        }
    }

    static func symbol(of place: String) -> String {
        switch place {
        case "parts": "cube"
        case "checks": "checkmark.circle"
        case "changes": "clock.arrow.circlepath"
        case "guides": "book"
        case "build": "list.bullet.rectangle"
        case "books": "books.vertical"
        case "erp": "building.2"
        default: "circle"
        }
    }
}

/// The window's columns: sidebar, content and Details. Opening Details makes room for it, so
/// the button always shows something: the window widens when the screen has room, else the
/// sidebar steps aside, and comes back when Details closes.
final class ProjectSplitViewController: NSSplitViewController {
    /// The sidebar was hidden to make room for Details.
    private var hidSidebar = false

    override func toggleInspector(_ sender: Any?) {
        guard splitViewItems.count == 3, let window = view.window else { return super.toggleInspector(sender) }
        let (sidebar, content, inspector) = (splitViewItems[0], splitViewItems[1], splitViewItems[2])
        guard inspector.isCollapsed else {
            super.toggleInspector(sender)
            if hidSidebar {
                hidSidebar = false
                sidebar.animator().isCollapsed = false
            }
            return
        }
        let dividers = splitView.dividerThickness * 2
        let sidebarWidth = sidebar.isCollapsed ? 0 : sidebar.viewController.view.frame.width
        let missing = sidebarWidth + content.minimumThickness + inspector.minimumThickness + dividers - view.bounds.width
        if missing > 0 {
            let screen = window.screen?.visibleFrame ?? .zero
            var frame = window.frame
            frame.size.width += missing
            if frame.maxX > screen.maxX { frame.origin.x = max(screen.minX, screen.maxX - frame.width) }
            if frame.width <= screen.width {
                window.setFrame(frame, display: true, animate: true)
            } else if !sidebar.isCollapsed {
                hidSidebar = true
                sidebar.animator().isCollapsed = true
            }
        }
        super.toggleInspector(sender)
    }
}
