import SwiftUI
import BomcadMobileCore

/// Active server connection sheet: health/workspace details, appearance & density controls,
/// non-persistent session reset, and server switching.
struct ConnectionStatusSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    var body: some View {
        @Bindable var bindableSession = session

        NavigationStack {
            List {
                if let server = session.activeServer {
                    Section("Connected Server") {
                        LabeledContent("Origin") {
                            Text(server.origin.displayString)
                                .font(.callout.monospaced())
                                .textSelection(.enabled)
                        }
                        LabeledContent("Transport") {
                            if server.isLoopbackDevelopment {
                                StatusPill(text: "Local Loopback", color: .orange, systemImage: "laptopcomputer")
                            } else {
                                StatusPill(text: "Trusted HTTPS", color: BomcadTheme.inRange, systemImage: "lock.fill")
                            }
                        }
                        if let health = session.health {
                            LabeledContent("Workspace", value: health.displayWorkspaceName)
                            if let version = health.version {
                                LabeledContent("Server Version", value: version)
                            }
                            if let mode = health.mode {
                                LabeledContent("Workspace Mode", value: mode)
                            }
                            if let count = health.eventCount {
                                LabeledContent("Events") {
                                    Text(count.formatted())
                                        .monospacedDigit()
                                }
                            }
                            if !health.companies.isEmpty {
                                LabeledContent("Companies", value: health.companies.map(\.code).joined(separator: ", "))
                            }
                        } else if session.requiresServerSignIn {
                            Label("Server authentication required. Sign in inside the workspace view to load native Engineering and Books data.", systemImage: "person.badge.key")
                                .font(.caption)
                                .foregroundStyle(.orange)
                        }
                    }
                }

                Section("Display") {
                    Picker("Appearance", selection: $bindableSession.appearance) {
                        ForEach(AppAppearanceMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }

                    Picker("Web Row Spacing", selection: $bindableSession.density) {
                        ForEach(AppDensityMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                }

                Section {
                    Picker(
                        "Operator Role Header",
                        selection: Binding<RevisionOperatorRole?>(
                            get: { session.confirmedRevisionOperatorRole },
                            set: { session.confirmRevisionOperatorRole($0) }
                        )
                    ) {
                        Text("Server / Gateway Default (None)").tag(RevisionOperatorRole?.none)
                        ForEach(RevisionOperatorRole.allCases) { role in
                            Text(role.title).tag(RevisionOperatorRole?.some(role))
                        }
                    }
                } header: {
                    Text("Revision Requests Role")
                } footer: {
                    Text("Sent only on /api/engineering/revisions when explicitly enabled for header-mode servers. Cleared automatically on disconnect.")
                }

                Section {
                    Button {
                        Task {
                            await session.refreshAllContext()
                            session.webController?.reload()
                        }
                    } label: {
                        Label("Refresh Server Context", systemImage: "arrow.clockwise")
                    }

                    Button {
                        Task {
                            dismiss()
                            await session.clearSessionAndReauthenticate()
                        }
                    } label: {
                        Label("Clear Session & Reload", systemImage: "arrow.counterclockwise.circle")
                    }

                    Button(role: .destructive) {
                        dismiss()
                        session.disconnect()
                    } label: {
                        Label("Disconnect & Switch Server", systemImage: "rectangle.portrait.and.arrow.right")
                    }
                } footer: {
                    Text("Disconnecting clears the non-persistent web session, in-memory company/project context, and temporary downloads.")
                }
            }
            .navigationTitle("Server & Session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
        }
    }
}
