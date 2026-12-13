import AppKit
import Engine

/// The menu bar. Items with no target go to the key window's tab, then to the app delegate.
enum MainMenu {
    static func make() -> NSMenu {
        let main = NSMenu()
        main.addItem(submenu(appMenu()))
        main.addItem(submenu(fileMenu()))
        main.addItem(submenu(editMenu()))
        main.addItem(submenu(viewMenu()))
        main.addItem(submenu(goMenu()))
        let window = windowMenu()
        main.addItem(submenu(window))
        NSApp.windowsMenu = window
        let help = helpMenu()
        main.addItem(submenu(help))
        NSApp.helpMenu = help
        return main
    }

    private static func submenu(_ menu: NSMenu) -> NSMenuItem {
        let item = NSMenuItem(title: menu.title, action: nil, keyEquivalent: "")
        item.submenu = menu
        return item
    }

    private static func item(
        _ title: String, _ action: Selector?, _ key: String = "", _ modifiers: NSEvent.ModifierFlags = .command,
        symbol: String? = nil, tag: Int = 0, object: Any? = nil
    ) -> NSMenuItem {
        let item = NSMenuItem(title: title, action: action, keyEquivalent: key)
        item.keyEquivalentModifierMask = key.isEmpty ? [] : modifiers
        if let symbol { item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: nil) }
        item.tag = tag
        item.representedObject = object
        return item
    }

    private static func appMenu() -> NSMenu {
        let menu = NSMenu(title: "Bomcad")
        menu.addItem(item("About Bomcad", #selector(NSApplication.orderFrontStandardAboutPanel(_:))))
        menu.addItem(.separator())
        menu.addItem(item("Settings…", #selector(AppDelegate.showSettings(_:)), ","))
        menu.addItem(.separator())
        let services = item("Services", nil)
        services.submenu = NSMenu(title: "Services")
        NSApp.servicesMenu = services.submenu
        menu.addItem(services)
        menu.addItem(.separator())
        menu.addItem(item("Hide Bomcad", #selector(NSApplication.hide(_:)), "h"))
        menu.addItem(item("Hide Others", #selector(NSApplication.hideOtherApplications(_:)), "h", [.command, .option]))
        menu.addItem(item("Show All", #selector(NSApplication.unhideAllApplications(_:))))
        menu.addItem(.separator())
        menu.addItem(item("Quit Bomcad", #selector(NSApplication.terminate(_:)), "q"))
        return menu
    }

    private static func fileMenu() -> NSMenu {
        let menu = NSMenu(title: "File")
        menu.addItem(item("New Tab", #selector(NSResponder.newWindowForTab(_:)), "t"))
        menu.addItem(item("Open Folder…", #selector(AppDelegate.openFolder(_:)), "o"))
        menu.addItem(item("Open Operations…", #selector(AppDelegate.openOperations(_:)), symbol: WindowArea.operations.symbol))
        menu.addItem(item("Open Books", #selector(AppDelegate.openBooks(_:)), "b", [.command, .shift], symbol: "books.vertical"))
        let recent = item("Open Recent", nil)
        let recentMenu = NSMenu(title: "Open Recent")
        recentMenu.delegate = RecentMenu.shared
        recent.submenu = recentMenu
        menu.addItem(recent)
        menu.addItem(item("Open the Sample", #selector(AppDelegate.openSample(_:))))
        menu.addItem(item("Save a Copy of the Sample…", #selector(AppDelegate.saveSampleCopy(_:))))
        menu.addItem(.separator())
        menu.addItem(item("Close", #selector(NSWindow.performClose(_:)), "w"))
        menu.addItem(item("Close Window", #selector(ProjectWindowController.closeTabGroup(_:)), "w", [.command, .shift]))
        menu.addItem(.separator())
        menu.addItem(item("Reveal in Finder", #selector(ProjectWindowController.revealInFinder(_:)), "r", [.command, .shift]))
        return menu
    }

    private static func editMenu() -> NSMenu {
        let menu = NSMenu(title: "Edit")
        menu.addItem(item("Undo", Selector(("undo:")), "z"))
        menu.addItem(item("Redo", Selector(("redo:")), "z", [.command, .shift]))
        menu.addItem(.separator())
        menu.addItem(item("Cut", #selector(NSText.cut(_:)), "x"))
        menu.addItem(item("Copy", #selector(NSText.copy(_:)), "c"))
        menu.addItem(item("Paste", #selector(NSText.paste(_:)), "v"))
        menu.addItem(item("Select All", #selector(NSText.selectAll(_:)), "a"))
        menu.addItem(.separator())
        menu.addItem(item("Copy Link", #selector(ProjectWindowController.copyLink(_:)), "c", [.command, .shift]))
        menu.addItem(item("Copy Pick", #selector(ProjectWindowController.copyPick(_:)), "c", [.command, .option]))
        menu.addItem(item("Copy Picture", #selector(ProjectWindowController.copyPicture(_:))))
        menu.addItem(item("Save Picture…", #selector(ProjectWindowController.savePicture(_:)), "s", [.command, .shift]))
        return menu
    }

    private static func viewMenu() -> NSMenu {
        let menu = NSMenu(title: "View")
        menu.addItem(item("Show Sidebar", #selector(NSSplitViewController.toggleSidebar(_:)), "s", [.command, .control]))
        menu.addItem(item("Show Details", #selector(ProjectWindowController.toggleDetails(_:)), "i", [.command, .option]))
        menu.addItem(.separator())
        menu.addItem(item("Parts as Grid", #selector(AppDelegate.setPartsLayout(_:)), object: "grid"))
        menu.addItem(item("Parts as List", #selector(AppDelegate.setPartsLayout(_:)), object: "list"))
        menu.addItem(.separator())
        for (index, mode) in stageModes.enumerated() {
            menu.addItem(item(Place.title(of: mode), #selector(ProjectWindowController.showMode(_:)), "\(index + 1)", tag: index))
        }
        menu.addItem(.separator())
        menu.addItem(item("Back", #selector(ProjectWindowController.goBack(_:)), "["))
        menu.addItem(item("Forward", #selector(ProjectWindowController.goForward(_:)), "]"))
        menu.addItem(.separator())
        menu.addItem(item("Compare with Previous Version", #selector(ProjectWindowController.compareWithPrevious(_:)), "p", [.command, .option]))
        menu.addItem(.separator())
        return menu
    }

    private static func goMenu() -> NSMenu {
        let menu = NSMenu(title: "Go")
        for (index, area) in WindowArea.allCases.enumerated() {
            menu.addItem(
                item(
                    area.rawValue, #selector(ProjectWindowController.goToArea(_:)), "\(index + 1)", [.command, .control],
                    symbol: area.symbol, object: area.rawValue))
        }
        menu.addItem(.separator())
        for (index, place) in Place.all.enumerated() {
            menu.addItem(
                item(
                    Place.title(of: place), #selector(ProjectWindowController.goToPlace(_:)), "\(index + 1)", [.command, .option],
                    symbol: Place.symbol(of: place), object: place))
        }
        menu.addItem(.separator())
        menu.addItem(item("Open Quickly…", #selector(ProjectWindowController.openQuickly(_:)), "o", [.command, .shift]))
        return menu
    }

    private static func windowMenu() -> NSMenu {
        let menu = NSMenu(title: "Window")
        menu.addItem(item("Minimize", #selector(NSWindow.performMiniaturize(_:)), "m"))
        menu.addItem(item("Zoom", #selector(NSWindow.performZoom(_:))))
        menu.addItem(.separator())
        menu.addItem(item("Welcome to Bomcad", #selector(AppDelegate.showWelcome(_:)), "1", [.command, .shift]))
        menu.addItem(.separator())
        menu.addItem(item("Bring All to Front", #selector(NSApplication.arrangeInFront(_:))))
        return menu
    }

    private static func helpMenu() -> NSMenu {
        let menu = NSMenu(title: "Help")
        menu.addItem(item("Bomcad Help", #selector(AppDelegate.showHelp(_:)), "?"))
        return menu
    }
}

/// File › Open Recent, filled from the granted folders each time it opens.
final class RecentMenu: NSObject, NSMenuDelegate {
    static let shared = RecentMenu()

    func menuNeedsUpdate(_ menu: NSMenu) {
        menu.removeAllItems()
        let recent = AppModel.shared?.existingRecent() ?? []
        for grant in recent {
            let item = NSMenuItem(title: grant.name, action: #selector(AppDelegate.openRecentProject(_:)), keyEquivalent: "")
            item.representedObject = grant.path
            item.toolTip = grant.path
            item.image = NSImage(systemSymbolName: "folder", accessibilityDescription: nil)
            menu.addItem(item)
        }
        if !recent.isEmpty { menu.addItem(.separator()) }
        menu.addItem(NSMenuItem(title: "Clear Menu", action: #selector(AppDelegate.clearRecentProjects(_:)), keyEquivalent: ""))
    }
}
