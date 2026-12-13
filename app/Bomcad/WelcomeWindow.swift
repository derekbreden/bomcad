import AppKit
import Design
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
    private static let icon: NSImage = Bundle.main.url(forResource: "AppIcon", withExtension: "icns")
        .flatMap { NSImage(contentsOf: $0) } ?? NSApp.applicationIconImage

    private var version: String {
        Bundle.main.object(forInfoDictionaryKey: "CFBundleShortVersionString") as? String ?? ""
    }

    var body: some View {
        let recent = app.existingRecent()
        HStack(spacing: 0) {
            VStack(spacing: 0) {
                HStack(spacing: 12) {
                    Image(nsImage: Self.icon)
                        .resizable()
                        .frame(width: 62, height: 62)
                        .accessibilityHidden(true)
                    VStack(alignment: .leading, spacing: 2) {
                        Text("Bomcad")
                            .font(.system(size: 31, weight: .semibold))
                        Text("Version \(version)")
                            .font(.callout.monospacedDigit())
                            .foregroundStyle(.secondary)
                    }
                }
                .padding(.bottom, 20)
                WelcomeAction(title: "Open Engineering…", detail: "Browse models, parts and prints.", symbol: WindowArea.engineering.symbol) {
                    app.chooseFolder()
                }
                WelcomeAction(title: "Open Operations…", detail: "Plan stock and review approvals.", symbol: WindowArea.operations.symbol) {
                    app.chooseFolder(then: ViewSpec(view: "erp"))
                }
                WelcomeAction(title: "Open Books", detail: "Manage private company accounts.", symbol: WindowArea.books.symbol) {
                    app.openBooksWorkspace()
                }
                if !recent.isEmpty {
                    WelcomeAction(title: "Open the Sample", detail: "Explore the pump mount assembly.", symbol: "cube") {
                        app.openSample()
                    }
                }
                WelcomeAction(title: "Connect an Agent…", detail: "Share views and measurements.", symbol: "point.3.connected.trianglepath.dotted") {
                    SettingsWindowController.shared.show(.agents)
                }
            }
            .frame(width: 300)
            .frame(maxWidth: .infinity, maxHeight: .infinity)
            Divider()
            if recent.isEmpty {
                VStack(spacing: 12) {
                    Image(.welcomeAssembly)
                        .resizable()
                        .scaledToFit()
                        .frame(width: 300, height: 214)
                        .accessibilityLabel("A pump and bracket under a vented copper cover")
                    Text("Pump mount").font(.title2.weight(.semibold))
                    Text("Inspect a fit, play a print layer by layer\nor follow the assembly guide.")
                        .foregroundStyle(.secondary)
                        .multilineTextAlignment(.center)
                        .lineSpacing(2)
                    Button("Open the Sample") { app.openSample() }
                        .buttonStyle(.borderedProminent)
                        .controlSize(.large)
                        .tint(Palette.enamel)
                        .padding(.top, 6)
                }
                .frame(width: 360)
                .frame(maxHeight: .infinity)
                .background { StageBackdrop() }
            } else {
                VStack(alignment: .leading, spacing: 12) {
                    Text("Recent Projects")
                        .font(.headline)
                        .padding(.horizontal, 18)
                        .padding(.top, 42)
                    RecentProjects(selection: $selection, recent: recent)
                }
                .frame(width: 336)
                .background(.background.secondary)
            }
        }
        .frame(width: 760, height: 440)
        .ignoresSafeArea()
    }
}

private struct WelcomeAction: View {
    let title: String
    let detail: String
    let symbol: String
    let action: () -> Void
    @State private var hovered = false

    var body: some View {
        Button(action: action) {
            HStack(spacing: 12) {
                Image(systemName: symbol)
                    .font(.title2)
                    .frame(width: 28)
                    .foregroundStyle(Palette.marine)
                VStack(alignment: .leading, spacing: 3) {
                    Text(title).font(.headline)
                    Text(detail).font(.callout).foregroundStyle(.secondary)
                }
                Spacer(minLength: 0)
                Image(systemName: "chevron.right")
                    .font(.callout.weight(.medium))
                    .foregroundStyle(.tertiary)
            }
            .padding(12)
            .background(Palette.marine.opacity(hovered ? 0.10 : 0), in: .rect(cornerRadius: 12))
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .onHover { hovered = $0 }
    }
}

/// The welcome window's list of recent projects.
struct RecentProjects: View {
    @Binding var selection: String?
    let recent: [FolderGrant]
    private var app: AppModel { AppModel.shared }

    var body: some View {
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
        .frame(maxHeight: .infinity)
    }
}
