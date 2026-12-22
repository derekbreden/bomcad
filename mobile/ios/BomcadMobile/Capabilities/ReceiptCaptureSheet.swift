import PhotosUI
import SwiftUI
import UniformTypeIdentifiers
import BomcadMobileCore

/// Native iOS/iPadOS receipt attachment sheet for Bomcad Books (`POST /api/tenants/{tenant}/books/op/books.receipts.ingest`).
/// Supports Camera capture, Photo Library (`PhotosPicker`), and Files import (`.fileImporter`),
/// runs on-device Vision/PDFKit text extraction, and requires explicit user confirmation before uploading.
struct ReceiptCaptureSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    @State private var selectedCompanySlug: String = ""
    @State private var statementAccount: String = "2050"
    @State private var filename: String = ""
    @State private var mimeType: String = "image/jpeg"
    @State private var attachmentData: Data?
    @State private var previewImage: UIImage?
    @State private var extractedText: String = ""
    @State private var isRunningOCR = false
    @State private var confirmed = false

    @State private var selectedPhotoItem: PhotosPickerItem?
    @State private var isShowingCamera = false
    @State private var isShowingFileImporter = false

    @State private var isSubmitting = false
    @State private var submitError: String?
    @State private var ingestedRecord: BooksReceiptRecord?

    private static let maxAttachmentBytes = 15 * 1024 * 1024

    var body: some View {
        NavigationStack {
            Form {
                companySection
                sourceSection
                attachmentDetailsSection
                confirmationSection

                if let submitError {
                    Section {
                        Label(submitError, systemImage: "exclamationmark.triangle.fill")
                            .foregroundStyle(.red)
                            .font(.callout)
                    }
                }

                if let record = ingestedRecord {
                    resultSection(record)
                }
            }
            .navigationTitle("Attach Receipt")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button(ingestedRecord == nil ? "Cancel" : "Done") { dismiss() }
                }
            }
            .onAppear {
                if selectedCompanySlug.isEmpty {
                    selectedCompanySlug = session.selectedBooksCompanySlug
                        ?? session.booksCompanies.first?.slug
                        ?? ""
                }
            }
            .onChange(of: selectedCompanySlug) { _, _ in
                // Never carry a prior company's confirmation across company switches.
                confirmed = false
                submitError = nil
                ingestedRecord = nil
            }
            .onChange(of: selectedPhotoItem) { _, newItem in
                guard let newItem else { return }
                Task { await loadPickedPhoto(newItem) }
            }
            .sheet(isPresented: $isShowingCamera) {
                CameraPickerView { image in
                    Task { await handleCapturedCameraImage(image) }
                }
                .ignoresSafeArea()
            }
            .fileImporter(
                isPresented: $isShowingFileImporter,
                allowedContentTypes: [.pdf, .image, .plainText, .commaSeparatedText],
                allowsMultipleSelection: false
            ) { result in
                handleImportedFile(result)
            }
        }
    }

    // MARK: - Sections

    @ViewBuilder
    private var companySection: some View {
        Section("Company Books") {
            if session.booksCompanies.isEmpty {
                VStack(alignment: .leading, spacing: 6) {
                    Text("No Books companies loaded.")
                        .font(.callout.weight(.medium))
                    Text("Open Books on your connected server first or create a company, then tap Refresh.")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                    Button("Refresh Companies") {
                        Task { await session.refreshBooksCompanies() }
                    }
                    .controlSize(.small)
                }
            } else {
                Picker("Company", selection: $selectedCompanySlug) {
                    ForEach(session.booksCompanies) { company in
                        Text(company.displayName).tag(company.slug)
                    }
                }

                Picker("Match statement account", selection: $statementAccount) {
                    Text("Credit Card (2050)").tag("2050")
                    Text("Checking (1100)").tag("1100")
                    Text("Auto-match default").tag("")
                }
            }
        }
    }

    @ViewBuilder
    private var sourceSection: some View {
        Section {
            if CameraPickerView.isAvailable {
                Button {
                    isShowingCamera = true
                } label: {
                    Label("Take Receipt Photo", systemImage: "camera")
                }
            }

            PhotosPicker(
                selection: $selectedPhotoItem,
                matching: .images,
                photoLibrary: .shared()
            ) {
                Label("Choose from Photos", systemImage: "photo.on.rectangle")
            }

            Button {
                isShowingFileImporter = true
            } label: {
                Label("Choose PDF or File", systemImage: "doc.badge.plus")
            }
        } header: {
            Text("Capture Source")
        } footer: {
            Text("Images and PDFs are analyzed locally on your device using Apple Vision / PDFKit and uploaded strictly to your connected Bomcad server.")
        }
    }

    @ViewBuilder
    private var attachmentDetailsSection: some View {
        Section("Attachment & Extracted Text") {
            if let previewImage {
                Image(uiImage: previewImage)
                    .resizable()
                    .scaledToFit()
                    .frame(maxHeight: 180)
                    .clipShape(RoundedRectangle(cornerRadius: 10))
                    .frame(maxWidth: .infinity)
            }

            if let data = attachmentData {
                HStack {
                    Label(filename.isEmpty ? "Receipt file" : filename, systemImage: "paperclip")
                        .lineLimit(1)
                    Spacer()
                    Text(ByteCountFormatter.string(fromByteCount: Int64(data.count), countStyle: .file))
                        .font(.caption.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
            }

            TextField("Filename (e.g. fastenal-receipt.jpg)", text: $filename)
                .textInputAutocapitalization(.never)
                .autocorrectionDisabled()

            VStack(alignment: .leading, spacing: 6) {
                HStack {
                    Text("Receipt Text / Local OCR")
                        .font(.caption.weight(.medium))
                        .foregroundStyle(.secondary)
                    Spacer()
                    if isRunningOCR {
                        ProgressView()
                            .controlSize(.small)
                    }
                }
                TextEditor(text: $extractedText)
                    .font(.footnote.monospaced())
                    .frame(minHeight: 96)
            }
        }
    }

    @ViewBuilder
    private var confirmationSection: some View {
        Section {
            Toggle(isOn: $confirmed) {
                VStack(alignment: .leading, spacing: 2) {
                    Text("Confirm receipt upload")
                        .font(.callout.weight(.medium))
                    if let target = session.booksCompanies.first(where: { $0.slug == selectedCompanySlug }) {
                        Text("Attach into \(target.displayName) for owner review.")
                            .font(.caption)
                            .foregroundStyle(.secondary)
                    }
                }
            }
            .tint(BomcadTheme.accent)

            Button {
                Task { await submitReceipt() }
            } label: {
                HStack {
                    Spacer()
                    if isSubmitting {
                        ProgressView()
                            .padding(.trailing, 6)
                    }
                    Text(isSubmitting ? "Uploading…" : "Upload Receipt to Books")
                        .fontWeight(.semibold)
                    Spacer()
                }
            }
            .disabled(!canSubmit)
        } footer: {
            Text("Uploading attaches the file to the Books receipt inbox for review. It does not post an expense journal until approved.")
        }
    }

    @ViewBuilder
    private func resultSection(_ record: BooksReceiptRecord) -> some View {
        Section("Captured in Books") {
            LabeledContent("Receipt ID", value: record.receiptID)
            LabeledContent("Status", value: record.status)
            if record.isDuplicate {
                Label("Duplicate detected by SHA-256 — linked without creating a second expense.", systemImage: "doc.on.doc")
                    .font(.caption)
                    .foregroundStyle(.orange)
            }
            if let vendor = record.extracted?.vendor, !vendor.isEmpty {
                LabeledContent("Detected Vendor", value: vendor)
            }
            if let total = record.extracted?.total, !total.isEmpty {
                LabeledContent("Detected Total", value: total)
            }
            if let date = record.extracted?.date, !date.isEmpty {
                LabeledContent("Detected Date", value: date)
            }
        }
    }

    // MARK: - Helpers

    private var canSubmit: Bool {
        !isSubmitting
            && !isRunningOCR
            && confirmed
            && !selectedCompanySlug.isEmpty
            && !filename.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
            && (attachmentData != nil || !extractedText.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
    }

    private func handleCapturedCameraImage(_ image: UIImage) async {
        submitError = nil
        ingestedRecord = nil
        guard let jpeg = image.jpegData(compressionQuality: 0.82) else {
            submitError = "Could not encode captured photo."
            return
        }
        guard jpeg.count <= Self.maxAttachmentBytes else {
            submitError = "Captured image exceeds the 15 MB upload limit."
            return
        }
        previewImage = image
        attachmentData = jpeg
        mimeType = "image/jpeg"
        filename = "receipt-\(Self.timestampSlug()).jpg"
        isRunningOCR = true
        extractedText = await ReceiptOCRService.extractText(fromImageData: jpeg)
        isRunningOCR = false
    }

    private func loadPickedPhoto(_ item: PhotosPickerItem) async {
        submitError = nil
        ingestedRecord = nil
        do {
            guard let rawData = try await item.loadTransferable(type: Data.self) else {
                submitError = "Could not read selected photo."
                return
            }
            let image = UIImage(data: rawData)
            let finalData: Data
            let finalMime: String
            let ext: String
            if let image, let jpeg = image.jpegData(compressionQuality: 0.82) {
                finalData = jpeg
                finalMime = "image/jpeg"
                ext = "jpg"
            } else {
                finalData = rawData
                finalMime = item.supportedContentTypes.first?.preferredMIMEType ?? "image/jpeg"
                ext = item.supportedContentTypes.first?.preferredFilenameExtension ?? "jpg"
            }
            guard finalData.count <= Self.maxAttachmentBytes else {
                submitError = "Selected photo exceeds the 15 MB upload limit."
                return
            }
            previewImage = image
            attachmentData = finalData
            mimeType = finalMime
            filename = "receipt-\(Self.timestampSlug()).\(ext)"
            isRunningOCR = true
            extractedText = await ReceiptOCRService.extractText(fromImageData: finalData)
            isRunningOCR = false
        } catch {
            submitError = error.localizedDescription
        }
    }

    private func handleImportedFile(_ result: Result<[URL], any Error>) {
        submitError = nil
        ingestedRecord = nil
        switch result {
        case .failure(let error):
            submitError = error.localizedDescription
        case .success(let urls):
            guard let url = urls.first else { return }
            let accessed = url.startAccessingSecurityScopedResource()
            defer { if accessed { url.stopAccessingSecurityScopedResource() } }
            do {
                let data = try Data(contentsOf: url)
                guard data.count <= Self.maxAttachmentBytes else {
                    submitError = "Selected file exceeds the 15 MB upload limit."
                    return
                }
                let ext = url.pathExtension.lowercased()
                let resolvedType = UTType(filenameExtension: ext)
                let resolvedMime = resolvedType?.preferredMIMEType ?? "application/octet-stream"
                attachmentData = data
                mimeType = resolvedMime
                filename = WebNavigationPolicy.sanitizeFilename(url.lastPathComponent, mimeType: resolvedMime, fallbackBase: "receipt")

                if resolvedMime.hasPrefix("image/") {
                    previewImage = UIImage(data: data)
                    isRunningOCR = true
                    Task {
                        extractedText = await ReceiptOCRService.extractText(fromImageData: data)
                        isRunningOCR = false
                    }
                } else if resolvedMime == "application/pdf" {
                    previewImage = nil
                    extractedText = ReceiptOCRService.extractText(fromPDFData: data)
                } else if resolvedMime.hasPrefix("text/"), let text = String(data: data, encoding: .utf8) {
                    previewImage = nil
                    extractedText = text
                } else {
                    previewImage = nil
                }
            } catch {
                submitError = "Could not read file: \(error.localizedDescription)"
            }
        }
    }

    private func submitReceipt() async {
        submitError = nil
        isSubmitting = true
        defer { isSubmitting = false }

        let payload = BooksReceiptIngestRequest(
            tenantSlug: selectedCompanySlug,
            filename: filename,
            mimeType: mimeType,
            contentData: attachmentData,
            rawText: extractedText,
            searchStatementAccount: statementAccount.isEmpty ? nil : statementAccount,
            confirmed: confirmed
        )

        do {
            let record = try await session.uploadBooksReceipt(payload)
            ingestedRecord = record
            confirmed = false
        } catch {
            submitError = error.localizedDescription
        }
    }

    private static func timestampSlug() -> String {
        let formatter = DateFormatter()
        formatter.dateFormat = "yyyyMMdd-HHmmss"
        formatter.locale = Locale(identifier: "en_US_POSIX")
        return formatter.string(from: Date())
    }
}
