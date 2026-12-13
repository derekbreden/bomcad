import AppKit
import Design
import Engine
import SwiftUI

/// Blank-workspace onboarding screen: create a new blank private SQLite vault, open an existing vault,
/// or restore a verified `.tar.gz` vault backup — zero terminal required.
struct BooksOnboardingView: View {
    @Bindable var model: BooksModel
    @Environment(\.booksMetrics) private var metrics

    @State private var companyCode = ""
    @State private var legalName = ""
    @State private var currency = "USD"
    @State private var fiscalStartMonth = 1
    @State private var useAppPrivateContainer = true
    @State private var customVaultURL: URL? = nil
    @State private var linkCurrentProject = true
    @State private var busy = false
    @State private var localError: String? = nil

    var body: some View {
        ScrollView {
            VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                header

                if let err = localError ?? model.errorBanner {
                    HStack(spacing: 8) {
                        Image(systemName: "xmark.octagon.fill").foregroundStyle(Palette.fail)
                        Text(err).font(.callout).foregroundStyle(Palette.fail).textSelection(.enabled)
                        Spacer()
                    }
                    .padding(12)
                    .background(Palette.fail.opacity(0.12), in: RoundedRectangle(cornerRadius: 8))
                }

                ViewThatFits(in: .horizontal) {
                    HStack(alignment: .top, spacing: metrics.sectionSpacing) {
                        createBlankCard.frame(minWidth: 380, maxWidth: .infinity)
                        openAndRestoreColumn.frame(width: 340)
                    }
                    VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                        createBlankCard
                        openAndRestoreColumn
                    }
                }
            }
            .padding(metrics.pagePadding)
            .frame(maxWidth: 1080, alignment: .leading)
        }
    }

    private var header: some View {
        HStack(alignment: .top, spacing: 14) {
            Image(systemName: "books.vertical.fill")
                .font(.system(size: 32))
                .foregroundStyle(Palette.marine)
                .accessibilityHidden(true)
            VStack(alignment: .leading, spacing: 4) {
                Text("Bomcad Books")
                    .font(.largeTitle.weight(.semibold))
                Text("Run your hardware business on the same double-entry accounting and stock ledger engine as enterprise operations — stored in an isolated private SQLite vault outside public Git repositories.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            Spacer()
            BooksStatusPill("Private SQLite · No Live Bank", tone: .warning)
        }
    }

    private var createBlankCard: some View {
        BooksCard("Create Blank Private Company Vault", subtitle: "Starts completely empty with zero hardcoded transactions. You sign off every posting.") {
            VStack(alignment: .leading, spacing: 12) {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 10) {
                    GridRow {
                        Text("Company name").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                        TextField("e.g. Harbor Pump Workshop LLC", text: $legalName)
                            .textFieldStyle(.roundedBorder)
                            .accessibilityIdentifier("books.onboarding.legalName")
                    }
                    GridRow {
                        Text("Company code").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                        HStack(spacing: 10) {
                            TextField("e.g. CO-01", text: $companyCode)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 120)
                                .accessibilityIdentifier("books.onboarding.companyCode")
                            Text("Currency").foregroundStyle(.secondary)
                            Picker("", selection: $currency) {
                                Text("USD").tag("USD")
                                Text("EUR").tag("EUR")
                                Text("GBP").tag("GBP")
                                Text("CAD").tag("CAD")
                                Text("MXN").tag("MXN")
                            }
                            .labelsHidden()
                            .frame(width: 84)
                        }
                    }
                    GridRow {
                        Text("Signed off by").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                        TextField("Owner name", text: $model.ownerActor)
                            .textFieldStyle(.roundedBorder)
                            .accessibilityIdentifier("books.onboarding.ownerActor")
                    }
                    GridRow {
                        Text("Vault location").foregroundStyle(.secondary).frame(width: 120, alignment: .trailing)
                        VStack(alignment: .leading, spacing: 6) {
                            Picker("", selection: $useAppPrivateContainer) {
                                Text("App Private Container (Recommended)").tag(true)
                                Text("Choose Custom Private Folder…").tag(false)
                            }
                            .pickerStyle(.radioGroup)
                            .labelsHidden()

                            if !useAppPrivateContainer {
                                HStack(spacing: 8) {
                                    Text(customVaultURL?.path(percentEncoded: false) ?? "No folder chosen yet")
                                        .font(.caption.monospaced())
                                        .foregroundStyle(.secondary)
                                        .lineLimit(1)
                                        .truncationMode(.middle)
                                    Spacer()
                                    Button("Choose…") {
                                        let slug = sanitizedFolderName(legalName.isEmpty ? companyCode : legalName)
                                        customVaultURL = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: slug)
                                    }
                                }
                            } else {
                                Text("Stored privately in Application Support (0700), never inside a public Git CAD repo.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }

                            if let custom = customVaultURL, !useAppPrivateContainer,
                               BooksVaultRegistry.isInsideGitRepository(custom.path(percentEncoded: false))
                            {
                                HStack(spacing: 6) {
                                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Palette.warning)
                                    Text("Warning: this folder is inside a Git checkout. Choose a private directory outside Git.")
                                        .font(.caption)
                                        .foregroundStyle(Palette.warning)
                                }
                            }
                        }
                    }
                }

                Toggle("Link this private vault to the currently open Bomcad workspace", isOn: $linkCurrentProject)
                    .font(.callout)

                HStack {
                    Spacer()
                    Button {
                        createVault()
                    } label: {
                        if busy {
                            ProgressView().controlSize(.small)
                        } else {
                            Label("Create Blank Private Company", systemImage: "plus.circle.fill")
                        }
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(Palette.enamel)
                    .disabled(busy || legalName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty || companyCode.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
                    .accessibilityIdentifier("books.onboarding.createButton")
                }
            }
        }
    }

    private var openAndRestoreColumn: some View {
        VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
            BooksCard("Open or Restore Vault") {
                VStack(alignment: .leading, spacing: 10) {
                    Button {
                        if let url = BooksVaultRegistry.chooseExistingVaultFolder() {
                            Task { await model.openVault(at: url) }
                        }
                    } label: {
                        Label("Open Existing Private Vault…", systemImage: "folder")
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("books.onboarding.openExisting")

                    Button {
                        restoreFromBackup()
                    } label: {
                        Label("Restore Vault Backup (.tar.gz)…", systemImage: "arrow.counterclockwise.circle")
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("books.onboarding.restoreBackup")

                    Text("Restoring verifies every SHA-256 checksum inside the backup manifest and validates the Trial Balance before opening.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            if !model.recentVaults.isEmpty {
                BooksCard("Recent Private Vaults") {
                    VStack(alignment: .leading, spacing: 6) {
                        ForEach(model.recentVaults) { vault in
                            Button {
                                Task { await model.openVault(path: vault.path) }
                            } label: {
                                HStack {
                                    VStack(alignment: .leading, spacing: 1) {
                                        Text(vault.companyName).font(.callout.weight(.medium))
                                        Text(vault.path)
                                            .font(.caption2.monospaced())
                                            .foregroundStyle(.secondary)
                                            .lineLimit(1)
                                            .truncationMode(.middle)
                                    }
                                    Spacer()
                                    Text(vault.currency).font(.caption.monospaced()).foregroundStyle(.secondary)
                                }
                                .padding(.vertical, 4)
                                .contentShape(.rect)
                            }
                            .buttonStyle(.plain)
                        }
                    }
                }
            }
        }
    }

    private func createVault() {
        let targetURL: URL
        if useAppPrivateContainer {
            let slug = sanitizedFolderName(legalName.isEmpty ? companyCode : legalName)
            let suffix = UUID().uuidString.prefix(8).lowercased()
            targetURL = BooksVaultRegistry.defaultPrivateVaultsRoot().appending(path: "\(slug)-\(suffix)", directoryHint: .isDirectory)
        } else if let custom = customVaultURL {
            targetURL = custom
        } else {
            let slug = sanitizedFolderName(legalName.isEmpty ? companyCode : legalName)
            guard let picked = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: slug) else { return }
            customVaultURL = picked
            targetURL = picked
        }

        busy = true
        localError = nil
        Task {
            do {
                try await model.createBlankVault(
                    at: targetURL,
                    companyCode: companyCode,
                    legalName: legalName,
                    currency: currency,
                    fiscalStartMonth: fiscalStartMonth,
                    linkCurrentProject: linkCurrentProject
                )
            } catch {
                localError = EngineError(error).description
            }
            busy = false
        }
    }

    private func restoreFromBackup() {
        guard let archive = BooksVaultRegistry.chooseBackupArchiveToRestore() else { return }
        let dest = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: "Restored-Vault-\(UUID().uuidString.prefix(6))")
            ?? BooksVaultRegistry.defaultPrivateVaultsRoot().appending(path: "restored-\(UUID().uuidString.prefix(8))", directoryHint: .isDirectory)
        busy = true
        localError = nil
        Task {
            do {
                try await model.restoreVaultBackup(archiveURL: archive, to: dest)
            } catch {
                localError = EngineError(error).description
            }
            busy = false
        }
    }

    private func sanitizedFolderName(_ text: String) -> String {
        let allowed = CharacterSet.alphanumerics.union(CharacterSet(charactersIn: "-_"))
        let cleaned = text.unicodeScalars.map { allowed.contains($0) ? Character($0) : "-" }
        let collapsed = String(cleaned).trimmingCharacters(in: CharacterSet(charactersIn: "-"))
        return collapsed.isEmpty ? "books-vault" : collapsed
    }
}
