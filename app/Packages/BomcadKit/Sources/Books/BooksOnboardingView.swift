import AppKit
import Design
import Engine
import SwiftUI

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
                        openAndRestoreColumn.frame(width: 290)
                        createBlankCard.frame(minWidth: 430, maxWidth: .infinity)
                    }
                    VStack(alignment: .leading, spacing: metrics.sectionSpacing) {
                        openAndRestoreColumn
                        createBlankCard
                    }
                }
            }
            .padding(metrics.pagePadding)
            .frame(maxWidth: 1080, alignment: .leading)
            .disabled(busy)
        }
    }

    private var header: some View {
        VStack(alignment: .leading, spacing: 5) {
            Text("Choose a company").font(.title2.weight(.semibold))
            Text("Each company keeps its own records and attachments in a separate folder.")
                .foregroundStyle(.secondary)
        }
    }

    private var createBlankCard: some View {
        BooksCard("New company", subtitle: "Start with empty books. Each posting needs approval.") {
            VStack(alignment: .leading, spacing: 12) {
                Grid(alignment: .leading, horizontalSpacing: 12, verticalSpacing: 10) {
                    GridRow {
                        Text("Company name").foregroundStyle(.secondary).frame(width: 100, alignment: .trailing)
                        TextField("e.g. Harbor Pump Workshop LLC", text: $legalName)
                            .textFieldStyle(.roundedBorder)
                            .accessibilityIdentifier("books.onboarding.legalName")
                    }
                    GridRow {
                        Text("Company code").foregroundStyle(.secondary).frame(width: 100, alignment: .trailing)
                        HStack(spacing: 10) {
                            TextField("e.g. CO-01", text: $companyCode)
                                .textFieldStyle(.roundedBorder)
                                .frame(width: 96)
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
                        Text("Approver").foregroundStyle(.secondary).frame(width: 100, alignment: .trailing)
                        TextField("Owner name", text: $model.ownerActor)
                            .textFieldStyle(.roundedBorder)
                            .accessibilityIdentifier("books.onboarding.ownerActor")
                    }
                    GridRow {
                        Text("Folder").foregroundStyle(.secondary).frame(width: 100, alignment: .trailing)
                        VStack(alignment: .leading, spacing: 6) {
                            Picker("", selection: $useAppPrivateContainer) {
                                Text("Keep in Bomcad").tag(true)
                                Text("Choose a folder").tag(false)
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
                                Text("Bomcad keeps these books in Application Support.")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                            }

                            if let custom = customVaultURL, !useAppPrivateContainer,
                               BooksVaultRegistry.isInsideGitRepository(custom.path(percentEncoded: false))
                            {
                                HStack(spacing: 6) {
                                    Image(systemName: "exclamationmark.triangle.fill").foregroundStyle(Palette.warning)
                                    Text("This folder is in a Git repository. Choose a private folder outside it.")
                                        .font(.caption)
                                        .foregroundStyle(Palette.warning)
                                }
                            }
                        }
                    }
                }

                if let project = model.availableProjectRoot {
                    Toggle("Link to project “\((project as NSString).lastPathComponent)”", isOn: $linkCurrentProject)
                        .font(.callout)
                        .help(project)
                }

                HStack {
                    Spacer()
                    Button {
                        createVault()
                    } label: {
                        if busy {
                            ProgressView().controlSize(.small)
                        } else {
                            Label("Create Company", systemImage: "plus.circle.fill")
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
            BooksCard("Existing company") {
                VStack(alignment: .leading, spacing: 10) {
                    Button {
                        model.chooseCompany()
                    } label: {
                        Label("Open Company…", systemImage: "folder")
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("books.onboarding.openExisting")

                    Button {
                        restoreFromBackup()
                    } label: {
                        Label("Restore Backup…", systemImage: "arrow.counterclockwise.circle")
                            .frame(maxWidth: .infinity, alignment: .leading)
                    }
                    .buttonStyle(.bordered)
                    .accessibilityIdentifier("books.onboarding.restoreBackup")

                    Text("Bomcad checks the backup and trial balance before opening the restored copy.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            if !model.recentVaults.isEmpty {
                BooksCard("Recent companies") {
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
                            .help(vault.path)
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
        guard let dest = BooksVaultRegistry.chooseNewVaultFolder(suggestedName: "Restored-Books-\(UUID().uuidString.prefix(6))") else { return }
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
