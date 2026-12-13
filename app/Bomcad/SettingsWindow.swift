import Agents
import AppKit
import Engine
import PartPrint
import Remote
import SwiftUI

/// Settings: General, Printing, Agents and Remote, as toolbar tabs.
final class SettingsWindowController: NSWindowController {
    enum Pane: Int {
        case general
        case printing
        case agents
        case remote
    }

    static let shared = SettingsWindowController()
    private let tabs = NSTabViewController()

    private init() {
        tabs.tabStyle = .toolbar
        tabs.canPropagateSelectedChildViewControllerTitle = true
        tabs.addTabViewItem(Self.item("General", symbol: "gearshape", GeneralSettings()))
        tabs.addTabViewItem(Self.item("Printing", symbol: "printer", PrintSettingsView().frame(width: 480).fixedSize(horizontal: false, vertical: true)))
        tabs.addTabViewItem(Self.item("Agents", symbol: "point.3.connected.trianglepath.dotted", AgentsPane()))
        tabs.addTabViewItem(Self.item("Remote", symbol: "ipad.and.iphone", RemotePane()))
        let window = NSWindow(contentViewController: tabs)
        window.styleMask = [.titled, .closable]
        window.tabbingMode = .disallowed
        window.isRestorable = false
        super.init(window: window)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("SettingsWindowController is made in code") }

    private static func item<Content: View>(_ label: String, symbol: String, _ view: Content) -> NSTabViewItem {
        let host = NSHostingController(rootView: view)
        host.sizingOptions = .preferredContentSize
        host.title = label
        let item = NSTabViewItem(viewController: host)
        item.label = label
        item.image = NSImage(systemSymbolName: symbol, accessibilityDescription: label)
        return item
    }

    func show(_ pane: Pane) {
        tabs.selectedTabViewItemIndex = pane.rawValue
        if window?.isVisible != true { window?.center() }
        showWindow(nil)
        window?.makeKeyAndOrderFront(nil)
    }
}

/// Settings › General.
struct GeneralSettings: View {
    @AppStorage(Preferences.scrollPans) private var scrollPans = false
    @AppStorage(Preferences.appearance) private var appearance = AppearanceChoice.system.rawValue

    var body: some View {
        Form {
            Picker("Appearance", selection: $appearance) {
                ForEach(AppearanceChoice.allCases) { Text($0.title).tag($0.rawValue) }
            }
            .onChange(of: appearance) { _, _ in AppearanceChoice.applySaved() }
            Picker("Two-finger scroll", selection: $scrollPans) {
                Text("Zooms").tag(false)
                Text("Pans").tag(true)
            }
            .pickerStyle(.radioGroup)
            Text("Pinch always zooms. Drag with the right button or with Shift held to pan.")
                .font(.callout)
                .foregroundStyle(.secondary)
            EarlierVersionsSettings()
        }
        .formStyle(.grouped)
        .frame(width: 480)
        .fixedSize(horizontal: false, vertical: true)
    }
}

/// Settings › Agents, hosting the Agents area's view.
struct AgentsPane: View {
    var body: some View {
        AgentsSettingsView(engine: AppModel.shared.engine)
            .frame(width: 480)
            .frame(minHeight: 360)
    }
}

/// Settings › Remote, hosting the Remote area's view.
struct RemotePane: View {
    var body: some View {
        let projects = AppModel.shared.sessions.values
            .filter { !$0.isBooks }
            .compactMap(\.info)
            .sorted { $0.root.localizedStandardCompare($1.root) == .orderedAscending }
        RemoteSettingsView(engine: AppModel.shared.engine, projects: projects)
            .frame(width: 480)
            .frame(minHeight: 420)
    }
}
