import AppKit
import Design
import Engine
import SwiftUI

/// What turning the connection on does, in one sentence.
private let promise = "Agent apps on this Mac can ask bomcad about your open projects. Nothing leaves this Mac."

/// The switch that turns the connection on, with what it does and, when it could not, why.
private struct ConnectionSwitch: View {
    let model: AgentsModel

    var body: some View {
        Toggle(isOn: Binding(get: { model.wantsOn }, set: { on in Task { await model.turn(on: on) } })) {
            VStack(alignment: .leading, spacing: Spacing.xxs) {
                Text("Let agents connect")
                Text(promise)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
        }
        .toggleStyle(.switch)
        if let failure = model.failure {
            Label(failure, systemImage: "exclamationmark.triangle.fill")
                .font(.callout)
                .foregroundStyle(Palette.warning)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}

/// Settings › Agents: the switch, the line to paste into each agent app, and what agents asked.
public struct AgentsSettingsView: View {
    private let model: AgentsModel
    @State private var confirmingNewToken = false

    public init(engine: Engine) {
        model = AgentsModel.shared(for: engine)
    }

    /// The view over a connection made elsewhere, such as a demo's.
    public init(model: AgentsModel) {
        self.model = model
    }

    public var body: some View {
        Form {
            Section {
                ConnectionSwitch(model: model)
            }
            if model.isOn {
                Section("Connect an agent app") {
                    Picker("Agent app", selection: Binding(get: { model.chosenLine?.app ?? model.chosenApp }, set: { model.chosenApp = $0 })) {
                        ForEach(model.lines) { line in
                            Text(line.name).tag(line.app)
                        }
                    }
                    if let line = model.chosenLine, model.cannotRun(line) {
                        Label(AgentsModel.installCommand, systemImage: "terminal")
                            .font(.callout)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    } else if let line = model.chosenLine {
                        Text(line.text)
                            .font(.system(.callout, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .fixedSize(horizontal: false, vertical: true)
                        HStack(alignment: .firstTextBaseline) {
                            Text([line.whereToPaste, line.note].compactMap { $0 }.joined(separator: " "))
                                .font(.callout)
                                .foregroundStyle(.secondary)
                                .fixedSize(horizontal: false, vertical: true)
                            Spacer()
                            CopyButton(text: line.text)
                        }
                    }
                }
                if let line = model.chosenLine, let pluginText = line.pluginText {
                    Section("First-party 3D plugin") {
                        Text(pluginText)
                            .font(.system(.callout, design: .monospaced))
                            .textSelection(.enabled)
                            .frame(maxWidth: .infinity, alignment: .leading)
                            .fixedSize(horizontal: false, vertical: true)
                        HStack(alignment: .firstTextBaseline) {
                            if let pluginNote = line.pluginNote {
                                Text(pluginNote)
                                    .font(.callout)
                                    .foregroundStyle(.secondary)
                                    .fixedSize(horizontal: false, vertical: true)
                            }
                            Spacer()
                            CopyButton(text: pluginText)
                        }
                        if let docs = URL(string: "https://bomcad.com/reference/plugin/") {
                            Link("Plugin reference", destination: docs)
                                .font(.callout)
                        }
                    }
                }
                Section {
                    HStack {
                        VStack(alignment: .leading, spacing: Spacing.xxs) {
                            Text("Token")
                            Text("A new token disconnects every agent app until you paste its new line.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                        Spacer()
                        Button("New Token…") { confirmingNewToken = true }
                    }
                }
                Section("Recent requests") {
                    if model.recent.isEmpty {
                        Text("No requests yet.")
                            .foregroundStyle(.secondary)
                    } else {
                        ForEach(model.recent) { request in
                            RequestRow(request: request)
                        }
                    }
                }
            }
        }
        .formStyle(.grouped)
        .animation(.default, value: model.isOn)
        .confirmationDialog("Make a new token?", isPresented: $confirmingNewToken) {
            Button("New Token", role: .destructive) { Task { await model.newToken() } }
        } message: {
            Text("Agent apps set up with the current line stop connecting until you paste the new one.")
        }
    }
}

/// One request in the activity list: the tool, when, and whether it answered.
private struct RequestRow: View {
    let request: AgentRequest

    var body: some View {
        HStack(spacing: Spacing.s) {
            StateMark(request.ok ? .pass : .fail)
            Text(request.tool)
                .font(.system(.body, design: .monospaced))
            Spacer()
            Text(request.date, format: .dateTime.hour().minute().second())
                .numberRole()
                .foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(request.tool), \(request.ok ? "answered" : "failed")")
    }
}

/// The connection popover: the switch, the setup lines to copy, and the way to Settings.
public struct AgentsPopover: View {
    private let model: AgentsModel
    private let openSettings: () -> Void

    public init(model: AgentsModel, openSettings: @escaping () -> Void) {
        self.model = model
        self.openSettings = openSettings
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            ConnectionSwitch(model: model)
            Divider()
            HStack {
                Menu("Copy Setup Line") {
                    ForEach(model.lines) { line in
                        Button(model.cannotRun(line) ? "\(line.name) (install the bomcad command first)" : line.name) {
                            NSPasteboard.general.clearContents()
                            NSPasteboard.general.setString(line.text, forType: .string)
                        }
                        .disabled(model.cannotRun(line))
                    }
                }
                .fixedSize()
                .disabled(!model.isOn || model.lines.isEmpty)
                Spacer()
                Button("Settings…", action: openSettings)
            }
        }
        .padding(Spacing.l)
        .frame(width: 320)
    }
}

/// The sidebar footer's one quiet row: whether agents can connect. Opens the connection popover.
public struct AgentsStatusButton: View {
    private let model: AgentsModel
    private let openSettings: () -> Void
    @State private var showing = false

    /// `openSettings` shows Settings › Agents; by default it sends `showAgentsSettings:`, or
    /// `showSettings:` when nothing answers that, up the responder chain.
    public init(engine: Engine, openSettings: (() -> Void)? = nil) {
        model = AgentsModel.shared(for: engine)
        self.openSettings = openSettings ?? Self.sendShowSettings
    }

    /// The row over a connection made elsewhere, such as a demo's.
    public init(model: AgentsModel, openSettings: @escaping () -> Void) {
        self.model = model
        self.openSettings = openSettings
    }

    private static func sendShowSettings() {
        if !NSApp.sendAction(Selector(("showAgentsSettings:")), to: nil, from: nil) {
            NSApp.sendAction(Selector(("showSettings:")), to: nil, from: nil)
        }
    }

    public var body: some View {
        Button {
            showing.toggle()
        } label: {
            HStack(spacing: Spacing.s) {
                Image(systemName: "point.3.connected.trianglepath.dotted")
                    .font(.system(size: 15))
                    .accessibilityHidden(true)
                Text("Agent connection")
                Spacer()
                Circle()
                    .fill(model.isOn ? AnyShapeStyle(Palette.pass) : AnyShapeStyle(.tertiary))
                    .frame(width: 6, height: 6)
                    .accessibilityHidden(true)
                Text(model.isOn ? "On" : "Off")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Image(systemName: "chevron.up")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .help(model.isOn ? "Agent apps on this Mac can connect" : model.failure ?? "Agent apps can't connect")
        .accessibilityLabel("Agent connection")
        .accessibilityValue(model.isOn ? "On" : "Off")
        .accessibilityHint("Shows the agent connection")
        .task { await model.refresh() }
        .popover(isPresented: $showing, arrowEdge: .top) {
            AgentsPopover(model: model) {
                showing = false
                openSettings()
            }
        }
    }
}
