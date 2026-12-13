import SwiftUI
import BomcadMobileCore

/// Active server connection sheet: health/workspace details, 2×2 appearance & density controls
/// (`Comfortable | Dense × Light | Dark`), offline persistence status, and server switching.
struct ConnectionStatusSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    @State private var isConfirmingPurge = false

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
                            if server.isPairedRelay {
                                StatusPill(text: "E2EE Paired Relay", color: BomcadTheme.accent, systemImage: "lock.shield.fill")
                            } else if server.isLocalNetworkHTTP {
                                StatusPill(text: "Trusted LAN (Token)", color: .orange, systemImage: "wifi.router")
                            } else if server.isLoopbackDevelopment {
                                StatusPill(text: "Local Loopback", color: .orange, systemImage: "laptopcomputer")
                            } else {
                                StatusPill(text: "Trusted HTTPS", color: BomcadTheme.inRange, systemImage: "lock.fill")
                            }
                        }
                        LabeledContent("Offline Storage") {
                            let persistent = session.webDataStore?.isPersistent == true
                            StatusPill(
                                text: persistent ? "Persistent IndexedDB" : "Ephemeral",
                                color: persistent ? BomcadTheme.inRange : .orange,
                                systemImage: "internaldrive"
                            )
                        }
                        if session.isOfflineMode {
                            Label("Offline Mode active. Queued field visits, receipts, and scans remain stored locally until you reconnect.", systemImage: "wifi.slash")
                                .font(.caption)
                                .foregroundStyle(.orange)
                        }
                        if let tenant = session.activeTenantSlug, !tenant.isEmpty {
                            LabeledContent("Tenant", value: tenant)
                        }
                        if let health = session.health {
                            if let apiVersion = health.apiVersion {
                                LabeledContent("API", value: apiVersion.uppercased())
                            }
                            if let version = health.version {
                                LabeledContent("Server Version", value: version)
                            }
                            if let storage = health.storageBackend {
                                LabeledContent("Storage", value: storage)
                            } else if let mode = health.mode {
                                LabeledContent("Workspace Mode", value: mode)
                            }
                            if !session.effectiveCompanies.isEmpty {
                                LabeledContent("Companies", value: session.effectiveCompanies.map(\.code).joined(separator: ", "))
                            }
                        } else if session.requiresServerSignIn {
                            Label("Server authentication required. Sign in inside the workspace view to sync tenant data.", systemImage: "person.badge.key")
                                .font(.caption)
                                .foregroundStyle(.orange)
                        }
                    }
                }

                Section {
                    Picker("Appearance", selection: $bindableSession.appearance) {
                        ForEach(AppAppearanceMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)

                    Picker("Density", selection: $bindableSession.density) {
                        ForEach(AppDensityMode.allCases) { mode in
                            Text(mode.title).tag(mode)
                        }
                    }
                    .pickerStyle(.segmented)
                } header: {
                    Text("Display (2×2 Parity)")
                } footer: {
                    Text("Synchronized across native iOS chrome and `web/app` (`Comfortable | Dense` × `Light | Dark`).")
                }

                Section {
                    if session.isOfflineMode {
                        Button {
                            Task {
                                await session.retryReconnectFromOffline()
                                session.webController?.reload()
                            }
                        } label: {
                            Label("Reconnect & Sync Now", systemImage: "arrow.triangle.2.circlepath")
                        }
                    }

                    Button {
                        Task {
                            await session.refreshAllContext()
                            session.webController?.reload()
                        }
                    } label: {
                        Label("Refresh Server Context", systemImage: "arrow.clockwise")
                    }

                    Button {
                        dismiss()
                        session.disconnect()
                    } label: {
                        Label("Switch Server (Keep Offline Queue)", systemImage: "rectangle.portrait.and.arrow.right")
                    }

                    Button(role: .destructive) {
                        isConfirmingPurge = true
                    } label: {
                        Label("Clear Offline Cache & Sign Out", systemImage: "trash")
                    }
                } footer: {
                    Text("Switching servers preserves your persistent IndexedDB offline queue. Clearing offline cache permanently wipes local queued data, Service Worker cache, cookies, and saved Keychain token for this server.")
                }
            }
            .navigationTitle("Server & Session")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .confirmationDialog(
                "Clear Offline Cache & Sign Out?",
                isPresented: $isConfirmingPurge,
                titleVisibility: .visible
            ) {
                Button("Clear Offline Cache & Sign Out", role: .destructive) {
                    Task {
                        dismiss()
                        await session.clearOfflineCacheAndDisconnect()
                    }
                }
                Button("Cancel", role: .cancel) {}
            } message: {
                Text("Any unsynced offline field visits, photo receipts, or warehouse scans stored in this server's local IndexedDB will be permanently deleted.")
            }
        }
    }
}
