import AppKit
import Engine
import Part3D
import Stage
import SwiftUI

/// The app's window frame around a tab's stage: a toolbar, a sidebar and Details beside the
/// content column, so the stage is laid out, framed and handled as it is in the app.
@MainActor
enum AppFrame {
    static func host(_ tab: TabModel, in window: NSWindow) {
        func hosted<Content: View>(_ view: Content) -> NSHostingController<Content> {
            let controller = NSHostingController(rootView: view)
            controller.sizingOptions = []
            return controller
        }
        let split = NSSplitViewController()
        let sidebar = NSSplitViewItem(sidebarWithViewController: hosted(Column(title: "Sidebar")))
        sidebar.minimumThickness = 264
        let content = NSSplitViewItem(viewController: hosted(Router(tab: tab)))
        content.automaticallyAdjustsSafeAreaInsets = true
        content.minimumThickness = 360
        let inspector = NSSplitViewItem(inspectorWithViewController: hosted(Column(title: "Details")))
        inspector.minimumThickness = 260
        split.splitViewItems = [sidebar, content, inspector]
        window.styleMask.insert(.fullSizeContentView)
        window.toolbarStyle = .unified
        window.toolbar = NSToolbar(identifier: "exercise")
        window.contentViewController = split
        window.setContentSize(NSSize(width: 1280, height: 800))
    }

    /// The sidebar and Details, standing in for the app's.
    private struct Column: View {
        let title: String
        var body: some View {
            Text(title)
                .foregroundStyle(.secondary)
                .frame(maxWidth: .infinity, maxHeight: .infinity)
        }
    }

    /// The tab's view, by its mode: the 3D tools, or a stage alone for Print and Fit.
    private struct Router: View {
        let tab: TabModel
        var body: some View {
            if tab.current.view == "3d" {
                Part3DView(tab: tab)
            } else {
                TabStage(tab: tab)
            }
        }
    }
}
