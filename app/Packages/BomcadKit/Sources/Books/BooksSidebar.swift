import AppKit
import Design
import SwiftUI

extension BooksModel {
    var companyName: String {
        if let meta = vaultSummary?.value?.meta { return meta.legalName }
        if vaultPath == nil { return "Choose a company" }
        return vaultSummary?.error == nil ? "Opening company…" : "Company unavailable"
    }

    var companyDetail: String? {
        guard let meta = vaultSummary?.value?.meta else { return nil }
        return "\(meta.companyCode) · \(meta.currency)"
    }

    var folderLabel: String? {
        vaultPath.map { ($0 as NSString).abbreviatingWithTildeInPath }
    }

    func chooseCompany() {
        guard let folder = BooksVaultRegistry.chooseExistingVaultFolder() else { return }
        Task { await openVault(at: folder) }
    }
}

public struct BooksSidebar: View {
    private let model: BooksModel

    public init(model: BooksModel) {
        self.model = model
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 0) {
            SidebarSource(title: "Company", name: model.companyName, systemImage: "building.2", detail: model.companyDetail) {
                CompanyActions(model: model)
            }
            .accessibilityHint(model.folderLabel ?? "Open or create a company")
            .help(model.folderLabel ?? "Open or create a company")
            .accessibilityIdentifier("books.company")

            if model.vaultPath != nil {
                VStack(spacing: 1) {
                    ForEach(BooksSection.allCases) { section in
                        SidebarDestination(title: section.title, systemImage: section.symbol, selected: model.section == section) {
                            model.section = section
                        }
                        .accessibilityIdentifier("books.tab.\(section.rawValue)")
                    }
                }
                .disabled(model.vaultSummary?.value == nil)
                .padding(.horizontal, 10)
                .padding(.bottom, 10)
            }
            Spacer(minLength: 0)
        }
    }
}

struct CompanyActions: View {
    let model: BooksModel

    var body: some View {
        if let path = model.vaultPath, let folder = model.folderLabel {
            if let summary = model.vaultSummary?.value {
                Text("\(summary.meta.legalName) · \(summary.meta.companyCode) · \(summary.meta.currency)")
            }
            Text(folder)
            Button("Show Company in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
            }
            Divider()
        }

        Button("Open Company…") { model.chooseCompany() }
        Button("New Company or Restore Backup…") { model.showingSetup = true }

        let recent = model.recentVaults.filter { $0.path != model.vaultPath }
        if !recent.isEmpty {
            Section("Recent companies") {
                ForEach(recent) { vault in
                    let path = (vault.path as NSString).abbreviatingWithTildeInPath
                    let identity = [vault.companyName, vault.companyCode, vault.currency].filter { !$0.isEmpty }.joined(separator: " · ")
                    Button("\(identity)    \(path)") {
                        Task { await model.openVault(path: vault.path) }
                    }
                }
            }
        }
    }
}
