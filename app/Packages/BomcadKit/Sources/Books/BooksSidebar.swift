import AppKit
import Design
import SwiftUI

extension BooksModel {
    var companyName: String {
        if let meta = companySummary?.value?.meta { return meta.legalName }
        if companyPath == nil { return "Choose a company" }
        return companySummary?.error == nil ? "Opening company…" : "Company unavailable"
    }

    var companyDetail: String? {
        guard let meta = companySummary?.value?.meta else { return nil }
        return "\(meta.companyCode) · \(meta.currency)"
    }

    var folderLabel: String? {
        companyPath.map { ($0 as NSString).abbreviatingWithTildeInPath }
    }

    func chooseCompany() {
        guard let folder = BooksCompanyRegistry.chooseCompanyFolder() else { return }
        Task { await openCompany(at: folder) }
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

            if model.companyPath != nil {
                VStack(spacing: 1) {
                    ForEach(BooksSection.allCases) { section in
                        SidebarDestination(title: section.title, systemImage: section.symbol, selected: model.section == section) {
                            model.section = section
                        }
                        .accessibilityIdentifier("books.tab.\(section.rawValue)")
                    }
                }
                .disabled(model.companySummary?.value == nil)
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
        if let path = model.companyPath, let folder = model.folderLabel {
            if let summary = model.companySummary?.value {
                Text("\(summary.meta.legalName) · \(summary.meta.companyCode) · \(summary.meta.currency)")
            }
            Text(folder)
            Button("Show Company in Finder") {
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: path)])
            }
            Divider()
        }

        Button("Open Company…") { model.chooseCompany() }
        Button("New Company…") { model.showingSetup = true }

        let recent = model.recentCompanies.filter { $0.path != model.companyPath }
        if !recent.isEmpty {
            Section("Recent companies") {
                ForEach(recent) { company in
                    let path = (company.path as NSString).abbreviatingWithTildeInPath
                    let identity = [company.companyName, company.companyCode, company.currency].filter { !$0.isEmpty }.joined(separator: " · ")
                    Button("\(identity)    \(path)") {
                        Task { await model.openCompany(path: company.path) }
                    }
                }
            }
        }
    }
}
