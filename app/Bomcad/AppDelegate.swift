import Agents
import AppKit
import Engine

/// Starts the app, and hands it the folders, links and web pages the system opens in it.
final class AppDelegate: NSObject, NSApplicationDelegate {
    private var model: AppModel?
    private let snapshot = SnapshotRequest(arguments: CommandLine.arguments)

    func applicationWillFinishLaunching(_ notification: Notification) {
        NSWindow.allowsAutomaticWindowTabbing = true
        if let appearance = snapshot?.appearance { NSApp.appearance = appearance }
        do {
            model = try AppModel(restoresWindows: snapshot == nil)
            NSApp.mainMenu = MainMenu.make()
        } catch {
            let alert = NSAlert()
            alert.messageText = "Bomcad couldn't start"
            alert.informativeText = "\(error) Quit and open Bomcad again; if this keeps happening, reinstall it."
            alert.runModal()
            NSApp.terminate(nil)
        }
    }

    func applicationDidFinishLaunching(_ notification: Notification) {
        guard let model else { return }
        if let snapshot {
            snapshot.run(model: model)
            return
        }
        // The agent connection the person left on comes back on without a window asking for it.
        _ = AgentsModel.shared(for: model.engine)
        model.restoreWindows()
        DispatchQueue.main.asyncAfter(deadline: .now() + 0.3) {
            if !model.hasProjectWindows, !model.isOpeningSomething { WelcomeWindowController.shared.showWindow(nil) }
        }
    }

    func applicationShouldHandleReopen(_ sender: NSApplication, hasVisibleWindows: Bool) -> Bool {
        if !hasVisibleWindows { WelcomeWindowController.shared.showWindow(nil) }
        return true
    }

    func applicationShouldTerminateAfterLastWindowClosed(_ sender: NSApplication) -> Bool { false }

    func applicationWillTerminate(_ notification: Notification) {
        model?.prepareToQuit()
    }

    func applicationSupportsSecureRestorableState(_ app: NSApplication) -> Bool { true }

    /// Folders dropped on the Dock icon or opened with Bomcad, and `bomcad:` links.
    func application(_ application: NSApplication, open urls: [URL]) {
        guard let model else { return }
        for url in urls {
            if url.isFileURL {
                model.grantAndOpen(folder: url)
            } else {
                model.open(link: url.absoluteString)
            }
        }
    }

    /// Web links (`https://bomcad.com/open#…`) the system routes to the app.
    func application(
        _ application: NSApplication, continue userActivity: NSUserActivity,
        restorationHandler: @escaping ([any NSUserActivityRestoring]) -> Void
    ) -> Bool {
        guard userActivity.activityType == NSUserActivityTypeBrowsingWeb, let url = userActivity.webpageURL, let model else {
            return false
        }
        model.open(link: url.absoluteString)
        return true
    }

    // MARK: Menu actions with no window to answer them

    @objc func openFolder(_ sender: Any?) { model?.chooseFolder() }

    @objc func openSample(_ sender: Any?) { model?.openSample() }

    @objc func openRecentProject(_ sender: NSMenuItem) {
        guard let path = sender.representedObject as? String else { return }
        model?.openRecent(path: path)
    }

    @objc func clearRecentProjects(_ sender: Any?) { model?.forgetRecentProjects() }

    @objc func showWelcome(_ sender: Any?) { WelcomeWindowController.shared.showWindow(nil) }

    @objc func showSettings(_ sender: Any?) { SettingsWindowController.shared.show(.general) }

    @objc func showAgentsSettings(_ sender: Any?) { SettingsWindowController.shared.show(.agents) }

    @objc func setPartsLayout(_ sender: NSMenuItem) {
        guard let layout = sender.representedObject as? String else { return }
        UserDefaults.standard.set(layout, forKey: Preferences.partsLayout)
    }

    @objc func showHelp(_ sender: Any?) {
        if let url = URL(string: "https://bomcad.com") { NSWorkspace.shared.open(url) }
    }
}

extension AppDelegate: NSMenuItemValidation {
    func validateMenuItem(_ menuItem: NSMenuItem) -> Bool {
        if menuItem.action == #selector(setPartsLayout(_:)) {
            let layout = UserDefaults.standard.string(forKey: Preferences.partsLayout) ?? "grid"
            menuItem.state = (menuItem.representedObject as? String) == layout ? .on : .off
        }
        if menuItem.action == #selector(clearRecentProjects(_:)) {
            return !(model?.bookmarks.recent.isEmpty ?? true)
        }
        return model != nil || menuItem.action == #selector(showHelp(_:))
    }
}
