import SwiftUI
import BomcadMobileCore

/// First-run and server-switching screen.
/// Starts strictly from a user-selected trusted `https://` server or local development loopback URL.
/// Contains zero hardcoded accounts, servers, or demo credentials, and never persists passwords.
struct ServerConnectionView: View {
    @Environment(AppSession.self) private var session

    @State private var serverURLInput: String = ""
    @State private var serverLabelInput: String = ""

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

    private var canSubmit: Bool {
        let trimmed = serverURLInput.trimmingCharacters(in: .whitespacesAndNewlines)
        return !trimmed.isEmpty && liveValidationError == nil && !session.isConnecting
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
                    Text("Engineering, Operations, and Books connected directly to your own Bomcad server.")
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
                TextField("https://bomcad.yourcompany.com", text: $serverURLInput)
                    .keyboardType(.URL)
                    .textContentType(.URL)
                    .textInputAutocapitalization(.never)
                    .autocorrectionDisabled()
                    .font(.body.monospaced())
                    .submitLabel(.go)
                    .onSubmit {
                        if canSubmit {
                            Task { await session.connect(rawURL: serverURLInput, label: serverLabelInput) }
                        }
                    }
            }

            VStack(alignment: .leading, spacing: 6) {
                Text("Display Name (Optional)")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                TextField("e.g. Workshop Server", text: $serverLabelInput)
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
                Task {
                    await session.connect(rawURL: serverURLInput, label: serverLabelInput)
                }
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
        } header: {
            Text("Server Address")
        } footer: {
            Text("Use a trusted https:// server address, or a local development loopback address such as http://127.0.0.1:8080 or http://localhost:8080.")
        }
    }

    @ViewBuilder
    private var savedServersSection: some View {
        Section {
            ForEach(session.savedProfiles) { profile in
                Button {
                    Task { await session.connect(profile: profile) }
                } label: {
                    HStack(spacing: 12) {
                        Image(systemName: profile.isLoopback ? "laptopcomputer" : "lock.shield.fill")
                            .foregroundStyle(profile.isLoopback ? .orange : BomcadTheme.accent)
                            .frame(width: 24)
                        VStack(alignment: .leading, spacing: 2) {
                            Text(profile.label)
                                .font(.body.weight(.medium))
                                .foregroundStyle(.primary)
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
            Text("Only server addresses and labels are remembered here. No passwords or tokens are saved.")
        }
    }

    @ViewBuilder
    private var securityModelSection: some View {
        Section("Privacy & Session Boundary") {
            Label("Trusted HTTPS or local loopback only; plain remote HTTP is blocked.", systemImage: "checkmark.shield")
                .font(.caption)
                .foregroundStyle(.secondary)
            Label("Passwords are never persisted. Web views use a non-persistent session store.", systemImage: "key.slash")
                .font(.caption)
                .foregroundStyle(.secondary)
            Label("Navigation, web views, exports, and scripts stay confined to your configured server.", systemImage: "network.badge.shield.half.filled")
                .font(.caption)
                .foregroundStyle(.secondary)
        }
    }
}
