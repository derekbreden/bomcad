import AppKit
import Engine
import SwiftUI

/// The welcome window: open a folder or the sample, reopen a recent project, connect an agent.
final class WelcomeWindowController: NSWindowController {
    static let shared = WelcomeWindowController()

    private init() {
        let window = NSWindow(
            contentRect: NSRect(x: 0, y: 0, width: 760, height: 440),
            styleMask: [.titled, .closable, .fullSizeContentView],
            backing: .buffered, defer: true)
        window.titlebarAppearsTransparent = true
        window.titleVisibility = .hidden
        window.title = "Welcome to Bomcad"
        window.isMovableByWindowBackground = true
        window.isRestorable = false
        window.tabbingMode = .disallowed
        window.standardWindowButton(.miniaturizeButton)?.isHidden = true
        window.standardWindowButton(.zoomButton)?.isHidden = true
        let host = NSHostingController(rootView: WelcomeView())
        host.sizingOptions = []
        window.contentViewController = host
        window.setContentSize(NSSize(width: 760, height: 440))
        window.center()
        super.init(window: window)
    }

    @available(*, unavailable)
    required init?(coder: NSCoder) { fatalError("WelcomeWindowController is made in code") }
}

struct WelcomeView: View {
    @State private var selection: String?

    private var app: AppModel { AppModel.shared }
    private var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
    }

    var body: some View {
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                Spacer()
                Image(nsImage: NSApp.applicationIconImage)
                    .resizable()
                    .frame(width: 112, height: 112)
                    .accessibilityHidden(true)
                Text("Bomcad")
                    .font(.largeTitle.weight(.semibold))
                    .padding(.top, 8)
                Text("Version \(version)")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .padding(.top, 2)
                Spacer()
                VStack(alignment: .leading, spacing: 10) {
                    WelcomeAction(title: "Open a Folder…", detail: "A project is a folder of models.", symbol: "folder") {
                        app.chooseFolder()
                    }
                    WelcomeAction(title: "Open the Sample", detail: "A small assembly to look around in.", symbol: "shippingbox") {
                        app.openSample()
                    }
                    WelcomeAction(title: "Connect your agent", detail: "Let agents hand you links.", symbol: "point.3.connected.trianglepath.dotted") {
                        SettingsWindowController.shared.show(.agents)
                    }
                }
                .frame(width: 300)
                Spacer()
            }
            .frame(maxWidth: .infinity)
            .padding(.horizontal, 32)

            RecentProjects(selection: $selection)
                .frame(width: 280)
        }
        .frame(minWidth: 760, minHeight: 440)
    }
}

/// One of the welcome window's actions: a large plain button with a symbol and a line of detail.
struct WelcomeAction: View {
    let title: String
    let detail: String
    let symbol: String
    let action: () -> Void

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: symbol)
                    .font(.title2)
                    .frame(width: 32)
                    .foregroundStyle(.tint)
                VStack(alignment: .leading, spacing: 1) {
                    Text(title).font(.headline)
                    Text(detail).font(.callout).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
            }
            .padding(.horizontal, 10)
            .padding(.vertical, 8)
            .contentShape(.rect)
        }
        .buttonStyle(.borderless)
        .controlSize(.large)
        .accessibilityElement(children: .combine)
        .accessibilityLabel(title)
        .accessibilityHint(detail)
    }
}

/// The welcome window's list of recent projects.
struct RecentProjects: View {
    @Binding var selection: String?
    private var app: AppModel { AppModel.shared }

    var body: some View {
        let recent = app.bookmarks.recent
        Group {
            if recent.isEmpty {
                ContentUnavailableView("No recent projects", systemImage: "clock", description: Text("Folders you open appear here."))
            } else {
                List(recent, id: \.path, selection: $selection) { grant in
                    HStack(spacing: 10) {
                        Image(systemName: "folder")
                            .font(.title3)
                            .foregroundStyle(.secondary)
                            .frame(width: 24)
                            .accessibilityHidden(true)
                        VStack(alignment: .leading, spacing: 1) {
                            Text(grant.name).lineLimit(1)
                            Text((grant.path as NSString).abbreviatingWithTildeInPath)
                                .font(.caption)
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                                .truncationMode(.middle)
                        }
                    }
                    .padding(.vertical, 3)
                    .accessibilityElement(children: .combine)
                    .accessibilityLabel(grant.name)
                    .accessibilityValue(grant.path)
                }
                .contextMenu(forSelectionType: String.self) { paths in
                    Button("Open") { paths.forEach { app.openRecent(path: $0) } }
                    Button("Remove from Recent Projects") { paths.forEach { app.forgetRecent(path: $0) } }
                } primaryAction: { paths in
                    paths.forEach { app.openRecent(path: $0) }
                }
                .onKeyPress(.return) {
                    guard let selection else { return .ignored }
                    app.openRecent(path: selection)
                    return .handled
                }
                .accessibilityLabel("Recent projects")
            }
        }
        .frame(maxHeight: .infinity)
        .background(.background.secondary)
    }
}
