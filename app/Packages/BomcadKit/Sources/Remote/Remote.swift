import AppKit
import Design
import Engine
import SwiftUI

private let remotePromise =
    "Serve open projects straight from this Mac to paired phones and tablets, coordinated through bomcad.com. End-to-end encrypted; bomcad.com never sees your files or keys."

/// Settings › Remote: master switch, pairing, paired devices & keys, activity, and relay options.
public struct RemoteSettingsView: View {
    private let model: RemoteModel
    private let projects: [ProjectInfo]

    @State private var showingPairingSheet = false
    @State private var managingAccess: RemoteDevice?
    @State private var deviceToRevoke: RemoteDevice?
    @State private var confirmingRevokeAll = false
    @State private var showAdvanced = false
    @State private var relayDraft = ""
    @State private var webDraft = ""

    public init(engine: Engine, projects: [ProjectInfo] = []) {
        model = RemoteModel.shared(for: engine)
        self.projects = projects
    }

    /// View over a model created elsewhere, such as a demo or preview.
    public init(model: RemoteModel, projects: [ProjectInfo] = []) {
        self.model = model
        self.projects = projects
    }

    public var body: some View {
        Form {
            masterSection
            pairSection
            devicesSection
            if !model.recentActivity.isEmpty {
                activitySection
            }
            advancedSection
        }
        .formStyle(.grouped)
        .animation(.default, value: model.isOn)
        .animation(.default, value: model.devices.count)
        .onAppear {
            relayDraft = model.relayURL
            webDraft = model.webURL
        }
        .onChange(of: model.relayURL) { _, value in relayDraft = value }
        .onChange(of: model.webURL) { _, value in webDraft = value }
        .task { await model.refresh() }
        .sheet(isPresented: $showingPairingSheet, onDismiss: { model.endPairingSession() }) {
            PairingSheet(model: model)
        }
        .sheet(item: $managingAccess) { device in
            ApplicationAccessSheet(model: model, device: device, projects: projects)
        }
        .confirmationDialog(
            "Revoke “\(deviceToRevoke?.label ?? "Device")”?",
            isPresented: Binding(
                get: { deviceToRevoke != nil },
                set: { if !$0 { deviceToRevoke = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Revoke", role: .destructive) {
                if let target = deviceToRevoke {
                    Task { await model.revokeDevice(id: target.id) }
                }
                deviceToRevoke = nil
            }
        } message: {
            Text("This device will be disconnected immediately and must be paired again to reconnect.")
        }
        .confirmationDialog(
            "Revoke all \(model.devices.count) devices?",
            isPresented: $confirmingRevokeAll,
            titleVisibility: .visible
        ) {
            Button("Revoke All", role: .destructive) {
                Task { await model.revokeAllDevices() }
            }
        } message: {
            Text("Every paired device and pending pairing link will be disconnected and invalidated immediately.")
        }
    }

    // MARK: Section 1 — Master Control

    private var masterSection: some View {
        Section {
            Toggle(
                isOn: Binding(
                    get: { model.wantsOn },
                    set: { on in Task { await model.setOn(on) } }
                )
            ) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text("Allow remote access")
                    Text(remotePromise)
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .toggleStyle(.switch)

            if model.wantsOn || model.isOn || model.failure != nil {
                connectionStatusRow
            }

            Toggle(
                isOn: Binding(
                    get: { model.preventSleep },
                    set: { model.setPreventSleep($0) }
                )
            ) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text("Prevent sleep while remote access is on")
                    Text("Keep this Mac awake so paired devices stay connected.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                }
            }
            .toggleStyle(.switch)
            .disabled(!model.wantsOn && !model.isOn)
        }
    }

    @ViewBuilder
    private var connectionStatusRow: some View {
        if let failure = model.failure, model.connectionState == .error || !model.isOn {
            HStack(alignment: .center, spacing: Spacing.s) {
                Image(systemName: "exclamationmark.triangle.fill")
                    .foregroundStyle(Palette.warning)
                    .accessibilityHidden(true)
                Text(failure)
                    .font(.callout)
                    .foregroundStyle(Palette.warning)
                    .fixedSize(horizontal: false, vertical: true)
                Spacer(minLength: Spacing.s)
                Button("Retry") {
                    Task { await model.retry() }
                }
                .controlSize(.small)
            }
        } else if model.isBusy || model.connectionState == .connecting {
            HStack(spacing: Spacing.s) {
                ProgressView()
                    .controlSize(.small)
                Text("Connecting…")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        } else if model.isOn && model.connectionState == .connected {
            HStack(spacing: Spacing.s) {
                Circle()
                    .fill(Palette.pass)
                    .frame(width: 7, height: 7)
                    .accessibilityHidden(true)
                if let port = model.localRelayPort {
                    Text("Local relay on port \(port)")
                        .font(.callout)
                        .numberRole()
                } else {
                    Text("Connected via \(model.relayDisplayHost)")
                        .font(.callout)
                }
                Spacer()
                if model.connectedCount > 0 {
                    Text(model.connectedCount == 1 ? "1 device active" : "\(model.connectedCount) devices active")
                        .font(.callout)
                        .numberRole()
                        .foregroundStyle(.secondary)
                }
            }
        } else if model.wantsOn {
            HStack(spacing: Spacing.s) {
                Circle()
                    .fill(.tertiary)
                    .frame(width: 7, height: 7)
                    .accessibilityHidden(true)
                Text("Disconnected — reconnecting…")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
    }

    // MARK: Section 2 — Pair a Device

    private var pairSection: some View {
        Section("Pair a device") {
            HStack(alignment: .center, spacing: Spacing.m) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text("Scan the QR code on your phone or tablet to open bomcad and add it to your Home Screen.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                    if !model.isOn {
                        Text("Turn on remote access first to generate a pairing link.")
                            .font(.caption)
                            .foregroundStyle(.tertiary)
                    }
                }
                Spacer(minLength: Spacing.s)
                Button("Pair New Device…") {
                    model.endPairingSession()
                    showingPairingSheet = true
                }
                .buttonStyle(.borderedProminent)
                .tint(Palette.enamel)
                .disabled(!model.isOn)
            }
        }
    }

    // MARK: Section 3 — Devices & Keys

    private var devicesSection: some View {
        Section("Devices & keys") {
            if model.orderedDevices.isEmpty {
                Text("No devices paired yet.")
                    .foregroundStyle(.secondary)
            } else {
                Text("Pairing allows project viewing. To share Operations or Books, choose Access on a connected device.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
                TimelineView(.periodic(from: .now, by: 30)) { context in
                    ForEach(model.orderedDevices) { device in
                        DeviceRow(
                            device: device,
                            now: context.date,
                            access: model.applications.filter { $0.deviceID == device.id }.map { grant in
                                let name = projects.first { $0.project == grant.project }?.name ?? grant.project
                                let areas = [grant.scope.operations.map { _ in "Operations" }, grant.scope.books.map { _ in "Books" }]
                                return "\(name) · " + areas.compactMap { $0 }.joined(separator: " and ")
                            },
                            canManage: model.isConnected(device),
                            onAccess: { managingAccess = device },
                            onRename: { newLabel in
                                Task { await model.renameDevice(id: device.id, label: newLabel) }
                            },
                            onRevoke: {
                                deviceToRevoke = device
                            }
                        )
                    }
                }
                if model.devices.count >= 2 {
                    HStack {
                        Spacer()
                        Button("Revoke All Devices…", role: .destructive) {
                            confirmingRevokeAll = true
                        }
                    }
                }
            }
        }
    }

    // MARK: Section 4 — Recent Activity

    private var activitySection: some View {
        Section("Recent activity") {
            ForEach(model.recentActivity) { entry in
                ActivityRow(entry: entry)
            }
        }
    }

    // MARK: Section 5 — Advanced Connection

    private var advancedSection: some View {
        Section {
            DisclosureGroup("Advanced connection", isExpanded: $showAdvanced) {
                LabeledContent("Coordinator relay") {
                    TextField(RemoteModel.defaultRelayURL, text: $relayDraft)
                        .font(.system(.callout, design: .monospaced))
                        .textFieldStyle(.roundedBorder)
                        .accessibilityLabel("Coordinator relay URL")
                        .onSubmit { applyDrafts() }
                }

                LabeledContent("Web entry URL") {
                    TextField(RemoteModel.defaultWebURL, text: $webDraft)
                        .font(.system(.callout, design: .monospaced))
                        .textFieldStyle(.roundedBorder)
                        .accessibilityLabel("Web entry URL")
                        .onSubmit { applyDrafts() }
                }

                Toggle(
                    isOn: Binding(
                        get: { model.useLocalRelay },
                        set: { useLocal in Task { await model.setUseLocalRelay(useLocal) } }
                    )
                ) {
                    VStack(alignment: .leading, spacing: Spacing.xxs) {
                        Text("Use built-in local relay (same network / dev)")
                        if let port = model.localRelayPort, model.useLocalRelay {
                            Text("Listening locally on port \(port).")
                                .font(.callout)
                                .numberRole()
                                .foregroundStyle(.secondary)
                        } else {
                            Text("Serve the relay straight from this Mac over your local network.")
                                .font(.callout)
                                .foregroundStyle(.secondary)
                        }
                    }
                }
                .toggleStyle(.switch)

                HStack {
                    Button("Reset Defaults") {
                        Task {
                            await model.resetConnectionDefaults()
                            relayDraft = model.relayURL
                            webDraft = model.webURL
                        }
                    }
                    .disabled(
                        !model.hasCustomConnectionSettings
                            && relayDraft == RemoteModel.defaultRelayURL
                            && webDraft == RemoteModel.defaultWebURL
                    )
                    Spacer()
                    if hasUnappliedURLChanges {
                        Button("Apply") { applyDrafts() }
                            .buttonStyle(.borderedProminent)
                            .tint(Palette.enamel)
                    }
                }
            }
        }
    }

    private var hasUnappliedURLChanges: Bool {
        relayDraft.trimmingCharacters(in: .whitespacesAndNewlines) != model.relayURL
            || webDraft.trimmingCharacters(in: .whitespacesAndNewlines) != model.webURL
    }

    private func applyDrafts() {
        let nextRelay = relayDraft
        let nextWeb = webDraft
        Task {
            await model.setRelayURL(nextRelay)
            await model.setWebURL(nextWeb)
        }
    }
}

// MARK: - Device Row

private struct DeviceRow: View {
    let device: RemoteDevice
    let now: Date
    let access: [String]
    let canManage: Bool
    let onAccess: () -> Void
    let onRename: (String) -> Void
    let onRevoke: () -> Void

    @State private var renaming = false
    @State private var draftLabel = ""

    var body: some View {
        HStack(spacing: Spacing.m) {
            Image(systemName: device.platformSymbol)
                .font(.system(size: 18, weight: .regular))
                .foregroundStyle(device.status == .connected ? Palette.marine : .secondary)
                .frame(width: 24)
                .accessibilityHidden(true)

            VStack(alignment: .leading, spacing: 3) {
                HStack(spacing: Spacing.s) {
                    Text(device.label)
                        .font(.body.weight(.medium))
                        .lineLimit(1)
                    DeviceStatusBadge(status: device.status)
                }

                HStack(spacing: Spacing.xs) {
                    Text("\(device.prefix)…")
                        .font(.system(.caption, design: .monospaced))
                        .foregroundStyle(.secondary)
                    if let env = device.environmentSummary {
                        Text("·").foregroundStyle(.tertiary)
                        Text(env)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                    if let timing = timingText {
                        Text("·").foregroundStyle(.tertiary)
                        Text(timing)
                            .font(.caption)
                            .numberRole()
                            .foregroundStyle(.secondary)
                    }
                }
                .lineLimit(1)
                if !access.isEmpty {
                    Text(access.joined(separator: "\n"))
                        .font(.caption)
                        .foregroundStyle(Palette.marine)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }

            Spacer(minLength: Spacing.s)

            if canManage {
                Button("Access…", action: onAccess)
                    .controlSize(.small)
                    .accessibilityLabel("Manage access for \(device.label)")
            }

            Button {
                draftLabel = device.label
                renaming = true
            } label: {
                Image(systemName: "pencil")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
            .buttonStyle(.borderless)
            .help("Rename \(device.label)")
            .accessibilityLabel("Rename \(device.label)")
            .popover(isPresented: $renaming, arrowEdge: .bottom) {
                VStack(alignment: .leading, spacing: Spacing.m) {
                    Text("Rename device")
                        .font(.headline)
                    TextField("Device name", text: $draftLabel)
                        .textFieldStyle(.roundedBorder)
                        .accessibilityLabel("Device name")
                        .frame(width: 220)
                        .onSubmit { saveRename() }
                    HStack {
                        Spacer()
                        Button("Cancel") { renaming = false }
                            .keyboardShortcut(.cancelAction)
                        Button("Save") { saveRename() }
                            .keyboardShortcut(.defaultAction)
                            .buttonStyle(.borderedProminent)
                            .tint(Palette.enamel)
                            .disabled(draftLabel.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    }
                }
                .padding(Spacing.m)
            }

            Button("Revoke", role: .destructive, action: onRevoke)
                .controlSize(.small)
                .accessibilityLabel("Revoke \(device.label)")
        }
        .padding(.vertical, 2)
    }

    private func saveRename() {
        let trimmed = draftLabel.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return }
        onRename(trimmed)
        renaming = false
    }

    private var timingText: String? {
        if device.status == .pending, let expires = device.expiresDate {
            let remaining = Int(ceil(expires.timeIntervalSince(now)))
            if remaining <= 0 { return "Expired" }
            if remaining < 60 { return "Expires in \(remaining)s" }
            return "Expires in \((remaining + 59) / 60)m"
        }
        if let lastSeen = device.lastSeenDate {
            return "Last active \(RelativeTime.short(from: lastSeen, to: now))"
        }
        return nil
    }
}

private struct DeviceStatusBadge: View {
    let status: RemoteDevice.Status

    var body: some View {
        switch status {
        case .connected:
            HStack(spacing: 4) {
                Circle()
                    .fill(Palette.pass)
                    .frame(width: 5, height: 5)
                    .accessibilityHidden(true)
                Text("Connected")
            }
            .font(.caption2.weight(.semibold))
            .foregroundStyle(Palette.pass)
            .padding(.horizontal, 6)
            .padding(.vertical, 2)
            .background(Palette.pass.opacity(0.14), in: Capsule())
        case .paired:
            Text("Paired")
                .font(.caption2.weight(.medium))
                .foregroundStyle(.secondary)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(.quaternary, in: Capsule())
        case .pending:
            Text("Pending")
                .font(.caption2.weight(.semibold))
                .foregroundStyle(Palette.warning)
                .padding(.horizontal, 6)
                .padding(.vertical, 2)
                .background(Palette.warning.opacity(0.16), in: Capsule())
        }
    }
}

// MARK: - Activity Row

private struct ActivityRow: View {
    let entry: RemoteActivity

    var body: some View {
        HStack(spacing: Spacing.s) {
            StateMark(entry.ok ? .pass : .fail)
            VStack(alignment: .leading, spacing: 1) {
                Text(entry.label)
                    .font(.body)
                    .lineLimit(1)
                Text(entry.summary)
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .lineLimit(1)
            }
            Spacer()
            Text(entry.date, format: .dateTime.hour().minute().second())
                .font(.callout)
                .numberRole()
                .foregroundStyle(.secondary)
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(entry.label), \(entry.summary)")
    }
}

// MARK: - Sidebar Status Button & Popover

/// Compact popover opened from the sidebar Remote row.
public struct RemotePopover: View {
    private let model: RemoteModel
    private let onPair: () -> Void
    private let openSettings: () -> Void
    @State private var deviceToRevoke: RemoteDevice?

    public init(model: RemoteModel, onPair: @escaping () -> Void, openSettings: @escaping () -> Void) {
        self.model = model
        self.onPair = onPair
        self.openSettings = openSettings
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: Spacing.m) {
            Toggle(
                isOn: Binding(
                    get: { model.wantsOn },
                    set: { on in Task { await model.setOn(on) } }
                )
            ) {
                VStack(alignment: .leading, spacing: Spacing.xxs) {
                    Text("Allow remote access")
                    Text("View open projects on paired phones and tablets.")
                        .font(.callout)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            .toggleStyle(.switch)

            if let failure = model.failure, model.connectionState == .error || !model.isOn {
                HStack(alignment: .top, spacing: Spacing.s) {
                    Image(systemName: "exclamationmark.triangle.fill")
                        .foregroundStyle(Palette.warning)
                        .accessibilityHidden(true)
                    Text(failure)
                        .font(.callout)
                        .foregroundStyle(Palette.warning)
                        .fixedSize(horizontal: false, vertical: true)
                }
            } else if model.isOn {
                HStack(spacing: Spacing.s) {
                    Circle()
                        .fill(model.connectionState == .connected ? Palette.pass : Palette.warning)
                        .frame(width: 6, height: 6)
                        .accessibilityHidden(true)
                    Text(
                        model.connectionState == .connected
                            ? "Connected via \(model.relayDisplayHost)"
                            : "Connecting…"
                    )
                    .font(.callout)
                    .foregroundStyle(.secondary)
                }
            }

            if !model.orderedDevices.isEmpty {
                Divider()
                VStack(alignment: .leading, spacing: Spacing.s) {
                    ForEach(model.orderedDevices.prefix(4)) { device in
                        HStack(spacing: Spacing.s) {
                            Image(systemName: device.platformSymbol)
                                .font(.callout)
                                .foregroundStyle(device.status == .connected ? Palette.marine : .secondary)
                                .frame(width: 16)
                                .accessibilityHidden(true)
                            VStack(alignment: .leading, spacing: 1) {
                                HStack(spacing: Spacing.xs) {
                                    Text(device.label)
                                        .font(.callout.weight(.medium))
                                        .lineLimit(1)
                                    if device.status == .connected {
                                        Circle()
                                            .fill(Palette.pass)
                                            .frame(width: 6, height: 6)
                                            .accessibilityLabel("Connected")
                                    } else if device.status == .pending {
                                        Text("Pending")
                                            .font(.caption2.weight(.medium))
                                            .foregroundStyle(Palette.warning)
                                    }
                                }
                                Text("\(device.prefix)…")
                                    .font(.system(.caption2, design: .monospaced))
                                    .foregroundStyle(.secondary)
                            }
                            Spacer(minLength: Spacing.xs)
                            Button("Revoke", role: .destructive) {
                                deviceToRevoke = device
                            }
                            .buttonStyle(.borderless)
                            .foregroundStyle(Palette.fail)
                            .font(.callout)
                            .accessibilityLabel("Revoke \(device.label)")
                        }
                    }
                    if model.orderedDevices.count > 4 {
                        Text("+\(model.orderedDevices.count - 4) more in Remote Settings")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }

            Divider()

            HStack {
                Button("Pair New Device…", action: onPair)
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .controlSize(.small)
                    .disabled(!model.isOn)
                Spacer()
                Button("Remote Settings…", action: openSettings)
                    .controlSize(.small)
            }
        }
        .padding(Spacing.l)
        .frame(width: 320)
        .confirmationDialog(
            "Revoke “\(deviceToRevoke?.label ?? "Device")”?",
            isPresented: Binding(
                get: { deviceToRevoke != nil },
                set: { if !$0 { deviceToRevoke = nil } }
            ),
            titleVisibility: .visible
        ) {
            Button("Revoke", role: .destructive) {
                if let target = deviceToRevoke {
                    Task { await model.revokeDevice(id: target.id) }
                }
                deviceToRevoke = nil
            }
        } message: {
            Text("This device will be disconnected immediately and must be paired again to reconnect.")
        }
    }
}

/// Sidebar footer row showing Remote Access state and opening `RemotePopover`.
public struct RemoteStatusButton: View {
    private let model: RemoteModel
    private let openSettings: () -> Void
    @State private var showingPopover = false
    @State private var showingPairingSheet = false

    /// `openSettings` opens Settings › Remote; defaults to sending `showRemoteSettings:` (falling
    /// back to `showSettings:`) up the responder chain.
    public init(engine: Engine, openSettings: (() -> Void)? = nil) {
        model = RemoteModel.shared(for: engine)
        self.openSettings = openSettings ?? Self.sendShowSettings
    }

    /// Row backed by a model constructed elsewhere, such as a demo or preview.
    public init(model: RemoteModel, openSettings: @escaping () -> Void) {
        self.model = model
        self.openSettings = openSettings
    }

    private static func sendShowSettings() {
        if !NSApp.sendAction(Selector(("showRemoteSettings:")), to: nil, from: nil) {
            NSApp.sendAction(Selector(("showSettings:")), to: nil, from: nil)
        }
    }

    public var body: some View {
        Button {
            showingPopover.toggle()
        } label: {
            HStack(spacing: Spacing.s) {
                Image(systemName: "ipad.and.iphone")
                    .font(.system(size: 15))
                    .frame(width: 18)
                    .accessibilityHidden(true)
                Text("Remote")
                Spacer()
                Circle()
                    .fill(dotStyle)
                    .frame(width: model.connectedCount > 0 ? 7 : 6, height: model.connectedCount > 0 ? 7 : 6)
                    .shadow(
                        color: model.isOn && model.connectedCount > 0 ? Palette.pass.opacity(0.6) : .clear,
                        radius: 3
                    )
                    .accessibilityHidden(true)
                Text(model.sidebarStatusText)
                    .font(.callout)
                    .numberRole()
                    .foregroundStyle(.secondary)
                Image(systemName: "chevron.up")
                    .font(.caption.weight(.medium))
                    .foregroundStyle(.secondary)
                    .accessibilityHidden(true)
            }
            .contentShape(.rect)
        }
        .buttonStyle(.plain)
        .help(helpText)
        .accessibilityLabel("Remote")
        .accessibilityValue(model.sidebarStatusText)
        .accessibilityHint("Shows remote access controls and paired devices")
        .task { await model.refresh() }
        .popover(isPresented: $showingPopover, arrowEdge: .top) {
            RemotePopover(
                model: model,
                onPair: {
                    showingPopover = false
                    model.endPairingSession()
                    showingPairingSheet = true
                },
                openSettings: {
                    showingPopover = false
                    openSettings()
                }
            )
        }
        .sheet(isPresented: $showingPairingSheet, onDismiss: { model.endPairingSession() }) {
            PairingSheet(model: model)
        }
    }

    private var dotStyle: AnyShapeStyle {
        if model.failure != nil || model.connectionState == .error {
            return AnyShapeStyle(Palette.warning)
        }
        if model.isOn {
            return AnyShapeStyle(model.connectedCount > 0 ? Palette.pass : Palette.pass.opacity(0.75))
        }
        return AnyShapeStyle(.tertiary)
    }

    private var helpText: String {
        if let failure = model.failure { return failure }
        if model.isOn {
            return model.connectedCount > 0
                ? "Remote access is on (\(model.connectedCount) connected)"
                : "Remote access is ready for paired phones and tablets"
        }
        return "Remote access is off"
    }
}

// MARK: - Relative time formatting

enum RelativeTime {
    static func short(from date: Date, to now: Date) -> String {
        let elapsed = max(0, Int(now.timeIntervalSince(date)))
        if elapsed < 45 { return "just now" }
        if elapsed < 3_600 { return "\(elapsed / 60)m ago" }
        if elapsed < 86_400 { return "\(elapsed / 3_600)h ago" }
        return "\(elapsed / 86_400)d ago"
    }
}
