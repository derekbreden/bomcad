import Design
import SwiftUI

/// Explicit owner sign-off gate before committing any mutating Books action.
public struct BooksSignOffRequest: Identifiable, Sendable {
    public let id = UUID()
    public let title: String
    public let summary: String
    public let impactLines: [String]
    public let confirmLabel: String
    public let isDestructive: Bool

    public init(
        title: String,
        summary: String,
        impactLines: [String] = [],
        confirmLabel: String = "Sign Off & Post",
        isDestructive: Bool = false
    ) {
        self.title = title
        self.summary = summary
        self.impactLines = impactLines
        self.confirmLabel = confirmLabel
        self.isDestructive = isDestructive
    }
}

public struct BooksSignOffSheet: View {
    public let request: BooksSignOffRequest
    @Binding public var actorName: String
    let company: String
    let folder: String?
    public let onConfirm: (_ actor: String, _ note: String) async throws -> Void

    @Environment(\.dismiss) private var dismiss
    @State private var note = ""
    @State private var acknowledged = false
    @State private var submitting = false
    @State private var failure: String?

    public init(
        request: BooksSignOffRequest,
        actorName: Binding<String>,
        company: String, folder: String?,
        onConfirm: @escaping (_ actor: String, _ note: String) async throws -> Void
    ) {
        self.request = request
        self.company = company
        self.folder = folder
        self._actorName = actorName
        self.onConfirm = onConfirm
    }

    public var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack(spacing: 10) {
                Image(systemName: request.isDestructive ? "exclamationmark.shield.fill" : "signature")
                    .font(.title2)
                    .foregroundStyle(request.isDestructive ? Palette.warning : Palette.marine)
                VStack(alignment: .leading, spacing: 2) {
                    Text(request.title).font(.headline)
                    Text(company).font(.callout.weight(.medium))
                    if let folder {
                        Text(folder)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                            .fixedSize(horizontal: false, vertical: true)
                    }
                }
            }

            Text(request.summary)
                .font(.callout)
                .fixedSize(horizontal: false, vertical: true)

            if !request.impactLines.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    ForEach(Array(request.impactLines.enumerated()), id: \.offset) { _, line in
                        HStack(alignment: .top, spacing: 6) {
                            Text("•").foregroundStyle(.secondary)
                            Text(line)
                                .font(.callout)
                                .numberRole()
                                .fixedSize(horizontal: false, vertical: true)
                        }
                    }
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(.background.secondary, in: RoundedRectangle(cornerRadius: 8))
            }

            Form {
                TextField("Approver", text: $actorName)
                TextField("Audit note (optional)", text: $note)
                Toggle("I reviewed these details and approve this action.", isOn: $acknowledged)
            }
            .formStyle(.grouped)
            .scrollDisabled(true)
            .frame(maxHeight: 150)

            if let failure {
                HStack(spacing: 6) {
                    Image(systemName: "xmark.octagon.fill").foregroundStyle(Palette.fail)
                    Text(failure).font(.caption).foregroundStyle(Palette.fail)
                }
            }

            HStack {
                Spacer()
                Button("Cancel") { dismiss() }
                    .keyboardShortcut(.cancelAction)
                    .disabled(submitting)
                Button(request.confirmLabel) {
                    submit()
                }
                .buttonStyle(.borderedProminent)
                .tint(request.isDestructive ? Palette.warning : Palette.enamel)
                .keyboardShortcut(.defaultAction)
                .disabled(submitting || !acknowledged || actorName.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty)
            }
        }
        .padding(20)
        .frame(width: 480)
    }

    private func submit() {
        let cleanActor = actorName.trimmingCharacters(in: .whitespacesAndNewlines)
        guard !cleanActor.isEmpty else { return }
        submitting = true
        failure = nil
        Task {
            do {
                try await onConfirm(cleanActor, note.trimmingCharacters(in: .whitespacesAndNewlines))
                submitting = false
                dismiss()
            } catch {
                submitting = false
                failure = error.localizedDescription
            }
        }
    }
}
