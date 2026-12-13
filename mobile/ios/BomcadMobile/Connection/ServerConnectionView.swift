import SwiftUI
import BomcadMobileCore

/// First-run and server-switching screen.
/// Connects cleanly to:
/// - Trusted `https://` Bomcad servers (including E2EE paired relay at `https://bomcad.com/remote`)
/// - Local/LAN `bomcad serve` instances (`http://192.168.x.x:3480`, `http://*.local:3480`) with explicit
///   user trust confirmation AND token auth
/// - Local loopback development servers (`http://127.0.0.1:3480`, `http://localhost:3480`)
struct ServerConnectionView: View {
    @Environment(AppSession.self) private var session

    @State private var serverURLInput: String = ""
    @State private var serverLabelInput: String = ""
    @State private var authTokenInput: String = ""
    @State private var lanTrustConfirmed: Bool = false

    private var parsedServer: ValidatedServerURL? {
        let trimmed = serverURLInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        return try? ServerURLPolicy.validate(trimmed)
    }

    private var liveValidationError: String? {
        let trimmed = serverURLInput.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !trimmed.isEmpty else { return nil }
        do {
            _ = try ServerURLPolicy.validate(trimmed)
            return nil
        } catch {
            return error.localizedDescription
        }
    }

    private var requiresLANTrust: Bool {
        parsedServer?.requiresExplicitLANTrust == true
    }

    private var canSubmit: Bool {
        guard let server = parsedServer, !session.isConnecting else { return false }
        if server.requiresExplicitLANTrust {
            let hasToken = !authTokenInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            return lanTrustConfirmed && hasToken
        }
        return true
    }

    var body: some View {
        NavigationStack {
            List {
                headerSection
                connectFormSection
                if !session.savedProfiles.isEmpty {
                    savedServersSection
                }
                securityModelSection
            }
            .listStyle(.insetGrouped)
            .navigationTitle("Bomcad")
            .navigationBarTitleDisplayMode(.inline)
            .onChange(of: serverURLInput) { _, _ in
                // Require fresh trust confirmation whenever the LAN target changes.
                lanTrustConfirmed = false
            }
        }
    }

    @ViewBuilder
    private var headerSection: some View {
        Section {
            HStack(spacing: 14) {
                BomcadBrandMark(size: 46)
                VStack(alignment: .leading, spacing: 4) {
                    Text("Connect to Bomcad")
                        .font(.title3.weight(.semibold))
                    Text("Engineering, Operations, and Books with offline field sync — connect via HTTPS, E2EE paired relay, or your workshop LAN.")
                        .font(.subheadline)
                        .foregroundStyle(.secondary)
                }
            }
            .padding(.vertical, 6)
        }
    }

    @ViewBuilder
    private var connectFormSection: some View {
        Section {
            VStack(alignment: .leading, spacing: 6) {
                Text("Server URL")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("https://bomcad.yourcompany.com or http://192.168.1.42:3480", text: $serverURLInput)
                    .keyboardType(.URL)
                    .textContentType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .font(.body.monospaced())
                    .submitLabel(.go)
                    .onSubmit {
                        if canSubmit {
                            submitConnection()
                        }
                    }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Display Name (Optional)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("e.g. Workshop Mac", text: $serverLabelInput)
            }

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text(requiresLANTrust ? "Authentication Token (Required for LAN)" : "Authentication Token (Optional)")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(requiresLANTrust ? .orange : .secondary)
                    Spacer()
                }
                SecureField("bct_... API token or loopback token", text: $authTokenInput)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .font(.body.monospaced())
            }

            if requiresLANTrust, let lanOrigin = parsedServer?.origin.displayString {
                VStack(alignment: .leading, spacing: 8) {
                    Label("Local Network Plain HTTP Server", systemImage: "wifi.router")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.orange)
                    Toggle(isOn: $lanTrustConfirmed) {
                        Text("I explicitly trust this local network and server (\(lanOrigin)).")
                            .font(.caption)
                    }
                    .tint(BomcadTheme.accent)
                }
                .padding(.vertical, 4)
            }

            if let validationError = liveValidationError {
                Label(validationError, systemImage: "exclamationmark.shield.fill")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }

            if let connectionError = session.connectionError {
                Label(connectionError, systemImage: "wifi.exclamationmark")
                    .font(.callout)
                    .foregroundStyle(.red)
            }

            Button {
                submitConnection()
            } label: {
                HStack {
                    Spacer()
                    if session.isConnecting {
                        ProgressView()
                            .padding(.trailing, 8)
                        Text("Connecting…")
                            .fontWeight(.semibold)
                    } else {
                        Label("Connect to Server", systemImage: "arrow.right.circle.fill")
                            .fontWeight(.semibold)
                    }
                    Spacer()
                }
            }
            .disabled(!canSubmit)

            Button {
                serverURLInput = ServerURLPolicy.pairedRelayURLString
                if serverLabelInput.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty {
                    serverLabelInput = "Paired Relay"
                }
                Task {
                    await session.connect(
                        rawURL: ServerURLPolicy.pairedRelayURLString,
                        label: serverLabelInput.isEmpty ? "Paired Relay" : serverLabelInput,
                        lanTrustConfirmed: false,
                        authToken: nil
                    )
                }
            } label: {
                Label("Open E2EE Paired Relay (bomcad.com/remote)", systemImage: "lock.shield")
                    .font(.subheadline.weight(.medium))
            }
            .disabled(session.isConnecting)
        } header: {
            Text("Server Address")
        } footer: {
            Text("Connect to an HTTPS server, the E2EE paired relay, or a local LAN `bomcad serve` instance (`http://192.168.x.x:3480` or `http://*.local:3480`) with explicit trust confirmation and a scoped auth token.")
        }
    }

    @ViewBuilder
    private var savedServersSection: some View {
        Section {
            ForEach(session.savedProfiles) { profile in
                Button {
                    Task { await session.connect(profile: profile, allowOfflineLaunch: true) }
                } label: {
                    HStack(spacing: 12) {
                        Image(systemName: icon(for: profile))
                            .foregroundStyle(color(for: profile))
                            .frame(width: 24)
                        VStack(alignment: .leading, spacing: 2) {
                            HStack(spacing: 6) {
                                Text(profile.label)
                                    .font(.body.weight(.medium))
                                    .foregroundStyle(.primary)
                                if profile.isLocalNetworkHTTP {
                                    StatusPill(text: "LAN", color: .orange)
                                } else if profile.isPairedRelay {
                                    StatusPill(text: "E2EE Relay", color: BomcadTheme.accent)
                                }
                            }
                            Text(profile.baseURLString)
                                .font(.caption.monospaced())
                                .foregroundStyle(.secondary)
                                .lineLimit(1)
                        }
                        Spacer()
                        Image(systemName: "chevron.right")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.tertiary)
                    }
                }
                .disabled(session.isConnecting)
                .swipeActions(edge: .trailing) {
                    Button(role: .destructive) {
                        session.deleteSavedProfile(profile)
                    } label: {
                        Label("Remove", systemImage: "trash")
                    }
                }
            }
        } header: {
            Text("Recent Servers")
        } footer: {
            Text("Previously connected servers open offline in airplane mode using their persistent local queue and Service Worker cache. Tokens are stored exclusively in the device Keychain.")
        }
    }

    @ViewBuilder
    private var securityModelSection: some View {
        Section("Offline Persistence & Security") {
            Label("Persistent per-server/tenant storage keeps field visits, photo receipts, and warehouse scans safe across restarts and airplane mode.", systemImage: "internaldrive")
                .font(.caption)
                .foregroundStyle(.secondary)
            Label("Trusted HTTPS, E2EE paired relay, loopback, or explicitly trusted LAN HTTP with token auth; public plain HTTP is blocked.", systemImage: "checkmark.shield")
                .font(.caption)
                .foregroundStyle(.secondary)
            Label("Navigation, web views, exports, and native camera/barcode bridges stay strictly confined to your configured server.", systemImage: "network.badge.shield.half.filled")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }

    private func submitConnection() {
        let token = authTokenInput.trimmingCharacters(in: .whitespacesAndNewlines)
        Task {
            await session.connect(
                rawURL: serverURLInput,
                label: serverLabelInput,
                lanTrustConfirmed: lanTrustConfirmed,
                authToken: token.isEmpty ? nil : token
            )
        }
    }

    private func icon(for profile: ServerProfile) -> String {
        if profile.isPairedRelay { return "lock.shield.fill" }
        if profile.isLocalNetworkHTTP { return "wifi.router" }
        if profile.isLoopback { return "laptopcomputer" }
        return "lock.shield.fill"
    }

    private func color(for profile: ServerProfile) -> Color {
        if profile.isLocalNetworkHTTP || profile.isLoopback { return .orange }
        return BomcadTheme.accent
    }
}
