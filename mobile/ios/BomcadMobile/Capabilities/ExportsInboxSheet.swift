import SwiftUI
import UniformTypeIdentifiers

/// Native Files & Downloads inbox for files exported from Bomcad (PDFs, `.tar.gz` backups,
/// compliance XML, BOM CSVs, `.mesh` models, and bridged Blob downloads).
struct ExportsInboxSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    @State private var previewItem: ExportedFileItem?
    @State private var shareItem: ExportedFileItem?
    @State private var fileExportTarget: ExportedFileItem?
    @State private var fileExportDocument: BomcadFileExportDocument?
    @State private var isPresentingFileExporter = false
    @State private var exportErrorMessage: String?

    var body: some View {
        NavigationStack {
            Group {
                if session.exportedFiles.isEmpty {
                    ContentUnavailableView(
                        "No Exports Yet",
                        systemImage: "arrow.down.doc",
                        description: Text("Downloaded PDFs, backups, BOM CSVs, compliance files, and web exports from your connected server appear here for Quick Look, Share, or Save to Files.")
                    )
                } else {
                    List {
                        Section {
                            ForEach(session.exportedFiles) { item in
                                exportRow(item)
                            }
                            .onDelete { offsets in
                                for idx in offsets {
                                    session.removeExport(session.exportedFiles[idx])
                                }
                            }
                        } footer: {
                            Text("Session downloads are stored privately in an isolated temporary container and wiped automatically when you disconnect or switch servers.")
                        }
                    }
                }
            }
            .navigationTitle("Exports & Files")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Done") { dismiss() }
                }
                if !session.exportedFiles.isEmpty {
                    ToolbarItem(placement: .destructiveAction) {
                        Button("Clear All", role: .destructive) {
                            session.clearExports()
                        }
                    }
                }
            }
            .sheet(item: $previewItem) { item in
                QuickLookPreviewSheet(url: item.localURL, title: item.filename)
                    .ignoresSafeArea()
            }
            .sheet(item: $shareItem) { item in
                ShareSheetView(activityItems: [item.localURL])
                    .presentationDetents([.medium, .large])
            }
            .fileExporter(
                isPresented: $isPresentingFileExporter,
                document: fileExportDocument,
                contentType: fileExportTarget?.contentType ?? .data,
                defaultFilename: fileExportTarget?.filename ?? "bomcad-export"
            ) { result in
                if case .failure(let error) = result {
                    exportErrorMessage = error.localizedDescription
                }
                fileExportTarget = nil
                fileExportDocument = nil
            }
            .alert("Save to Files Failed", isPresented: Binding(
                get: { exportErrorMessage != nil },
                set: { if !$0 { exportErrorMessage = nil } }
            )) {
                Button("OK", role: .cancel) {}
            } message: {
                Text(exportErrorMessage ?? "")
            }
        }
    }

    @ViewBuilder
    private func exportRow(_ item: ExportedFileItem) -> some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 12) {
                Image(systemName: item.systemImage)
                    .font(.title3)
                    .foregroundStyle(BomcadTheme.accent)
                    .frame(width: 30)

                VStack(alignment: .leading, spacing: 2) {
                    Text(item.filename)
                        .font(.body.weight(.medium))
                        .lineLimit(2)
                    HStack(spacing: 8) {
                        Text(item.formattedSize)
                        Text("·")
                        Text(item.mimeType)
                            .lineLimit(1)
                    }
                    .font(.caption)
                    .foregroundStyle(.secondary)
                }
                Spacer()
            }

            HStack(spacing: 10) {
                Button {
                    previewItem = item
                } label: {
                    Label("Preview", systemImage: "eye")
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    prepareFileExport(item)
                } label: {
                    Label("Save to Files", systemImage: "folder")
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)

                Button {
                    shareItem = item
                } label: {
                    Label("Share", systemImage: "square.and.arrow.up")
                        .font(.caption.weight(.medium))
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .padding(.vertical, 4)
    }

    private func prepareFileExport(_ item: ExportedFileItem) {
        do {
            fileExportDocument = try BomcadFileExportDocument(fileURL: item.localURL)
            fileExportTarget = item
            isPresentingFileExporter = true
        } catch {
            exportErrorMessage = error.localizedDescription
        }
    }
}
