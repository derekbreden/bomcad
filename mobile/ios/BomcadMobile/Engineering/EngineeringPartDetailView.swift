import SwiftUI
import UIKit
import BomcadMobileCore

/// Native Engineering Part Detail view supporting 3D viewport inspection, native Print layer
/// toolpath Canvas, native Fit clearance measurement, native Agent Revision Requests,
/// BOM drill-down, Where-Used parents, deep-link sharing, and `.mesh` export to Files.
struct EngineeringPartDetailView: View {
    @Environment(AppSession.self) private var session

    let part: EngineeringPart
    var onSelectPart: (String) -> Void

    @State private var isDownloadingModel = false
    @State private var isShowingFullscreen3D = false
    @State private var isShowingRevisions = false

    private var manifest: EngineeringManifest? {
        session.engineeringManifest
    }

    private var parentAssemblies: [EngineeringPart] {
        manifest?.parents(using: part.id) ?? []
    }

    private var shareURL: URL? {
        guard let server = session.activeServer else { return nil }
        let loc = EngineeringLocation(
            section: .parts,
            partID: part.id,
            mode: session.selectedPartMode,
            layer: session.selectedPrintLayer,
            fitA: session.selectedFitA,
            fitB: session.selectedFitB
        )
        return DeepLinkRouter.shareURL(for: .engineering(loc), on: server)
    }

    private var part3DHash: String {
        DeepLinkRouter.engineeringHash(
            EngineeringLocation(section: .parts, partID: part.id, mode: .threeD)
        )
    }

    var body: some View {
        @Bindable var bindableSession = session

        ScrollView {
            VStack(alignment: .leading, spacing: 18) {
                partHeaderCard

                // Mode switcher matching Bomcad Mac & Web: 3D | Print | Fit
                Picker("Inspection Mode", selection: $bindableSession.selectedPartMode) {
                    ForEach(EngineeringPartMode.allCases) { mode in
                        Label(mode.title, systemImage: mode.systemImage).tag(mode)
                    }
                }
                .pickerStyle(.segmented)
                .onChange(of: session.selectedPartMode) { _, newMode in
                    session.openEngineering(section: .parts, partID: part.id, mode: newMode)
                }

                modeStage

                if !part.bom.isEmpty {
                    bomSection
                }

                if !parentAssemblies.isEmpty {
                    usedInSection
                }

                if !part.solids.isEmpty || !part.sceneSolids.isEmpty {
                    solidsSection
                }
            }
            .padding()
        }
        .background(Color(.systemGroupedBackground))
        .navigationTitle(part.displayName)
        .navigationBarTitleDisplayMode(.inline)
        .toolbar {
            ToolbarItemGroup(placement: .topBarTrailing) {
                if let shareURL {
                    ShareLink(item: shareURL, subject: Text("Bomcad · \(part.displayName)")) {
                        Image(systemName: "square.and.arrow.up")
                    }
                    .accessibilityLabel("Share Part Link")
                }

                Menu {
                    Button {
                        isShowingRevisions = true
                    } label: {
                        Label("Revision Requests…", systemImage: "arrow.triangle.branch")
                    }

                    if !part.bom.isEmpty {
                        Button {
                            session.openEngineering(section: .materials, partID: part.id)
                        } label: {
                            Label("Open Materials Plan", systemImage: "list.bullet.rectangle")
                        }
                    }

                    if part.hasModel {
                        Button {
                            isShowingFullscreen3D = true
                        } label: {
                            Label("Full-Screen 3D Viewer", systemImage: "arrow.up.left.and.arrow.down.right")
                        }

                        Button {
                            Task {
                                isDownloadingModel = true
                                await session.downloadEngineeringModel(partID: part.id)
                                isDownloadingModel = false
                            }
                        } label: {
                            Label("Download 3D Mesh (.mesh)", systemImage: "arrow.down.doc")
                        }
                        .disabled(isDownloadingModel)
                    }

                    Button {
                        session.openEngineering(
                            section: .parts,
                            partID: part.id,
                            mode: session.selectedPartMode,
                            preferWebFallback: true
                        )
                    } label: {
                        Label("Open Full Server Web View", systemImage: "globe")
                    }
                } label: {
                    Image(systemName: "ellipsis.circle")
                }
            }
        }
        .fullScreenCover(isPresented: $isShowingFullscreen3D) {
            NavigationStack {
                if let controller = session.ensureFocused3DController() {
                    WebWorkbenchView(
                        controller: controller,
                        targetHash: part3DHash,
                        emptyErrorTitle: "3D Viewer Unavailable"
                    )
                    .navigationTitle("\(part.displayName) · 3D")
                    .navigationBarTitleDisplayMode(.inline)
                    .toolbar {
                        ToolbarItem(placement: .cancellationAction) {
                            Button("Done") { isShowingFullscreen3D = false }
                        }
                    }
                }
            }
        }
        .sheet(isPresented: $isShowingRevisions) {
            EngineeringRevisionsSheet(part: part)
        }
    }

    // MARK: - Header & Mode Stage

    @ViewBuilder
    private var partHeaderCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top) {
                VStack(alignment: .leading, spacing: 4) {
                    Text(part.displayName)
                        .font(.title3.weight(.semibold))
                    HStack(spacing: 8) {
                        Text(part.id)
                            .font(.subheadline.monospaced())
                            .foregroundStyle(.secondary)
                            .textSelection(.enabled)
                        StatusPill(text: part.kindTitle, color: BomcadTheme.partKindColor(part.kind))
                        if let unit = part.unit, !unit.isEmpty {
                            StatusPill(text: unit, color: .secondary)
                        }
                    }
                }
                Spacer()
            }

            if let desc = part.description, !desc.isEmpty {
                Text(desc)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
            }

            ScrollView(.horizontal, showsIndicators: false) {
                HStack(spacing: 8) {
                    Button {
                        isShowingRevisions = true
                    } label: {
                        Label("Revision Requests", systemImage: "arrow.triangle.branch")
                            .font(.caption.weight(.semibold))
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(BomcadTheme.accent)
                    .controlSize(.small)

                    if !part.bom.isEmpty {
                        Button {
                            session.openEngineering(section: .materials, partID: part.id)
                        } label: {
                            Label("Plan Materials", systemImage: "list.bullet.rectangle")
                                .font(.caption.weight(.medium))
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                    }

                    if part.hasModel {
                        Button {
                            Task {
                                isDownloadingModel = true
                                await session.downloadEngineeringModel(partID: part.id)
                                isDownloadingModel = false
                            }
                        } label: {
                            if isDownloadingModel {
                                ProgressView()
                                    .controlSize(.small)
                            } else {
                                Label("Export .mesh", systemImage: "arrow.down.doc")
                                    .font(.caption.weight(.medium))
                            }
                        }
                        .buttonStyle(.bordered)
                        .controlSize(.small)
                        .disabled(isDownloadingModel)
                    }
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private var modeStage: some View {
        switch session.selectedPartMode {
        case .threeD:
            threeDStageCard
        case .print:
            EngineeringPrintLayerView(part: part)
        case .fit:
            EngineeringFitInspectorView(part: part)
        }
    }

    @ViewBuilder
    private var threeDStageCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label("3D Model", systemImage: "view.3d")
                    .font(.headline)
                Spacer()
                if part.hasModel {
                    Button {
                        isShowingFullscreen3D = true
                    } label: {
                        Label("Expand", systemImage: "arrow.up.left.and.arrow.down.right")
                            .font(.caption.weight(.medium))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }

            if part.hasModel, let controller = session.ensureFocused3DController() {
                WebWorkbenchView(
                    controller: controller,
                    targetHash: part3DHash,
                    emptyErrorTitle: "3D Model Unavailable"
                )
                .frame(height: 300)
                .clipShape(RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(Color(.separator).opacity(0.5), lineWidth: 1)
                )

                Text("Interactive server 3D stage. Drag to orbit, pinch to zoom, or tap Expand for full-screen inspection.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            } else {
                ContentUnavailableView(
                    "No 3D Model Linked",
                    systemImage: "cube.transparent",
                    description: Text("This catalog record has no viewable 3D mesh attached on the server.")
                )
                .frame(minHeight: 160)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    // MARK: - BOM, Used-In, Solids

    @ViewBuilder
    private var bomSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack {
                Label("Components (\(part.bom.count))", systemImage: "square.stack.3d.up")
                    .font(.headline)
                Spacer()
                Button("Materials") {
                    session.openEngineering(section: .materials, partID: part.id)
                }
                .font(.caption.weight(.semibold))
            }

            VStack(spacing: 0) {
                ForEach(Array(part.bom.enumerated()), id: \.element.id) { index, row in
                    let child = manifest?.part(id: row.part)
                    Button {
                        onSelectPart(row.part)
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(child?.displayName ?? row.part)
                                    .font(.subheadline.weight(.medium))
                                    .foregroundStyle(.primary)
                                Text(row.part)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Text(formattedQty(row.quantity, unit: row.unit ?? child?.unit))
                                .font(.subheadline.monospacedDigit())
                                .foregroundStyle(.secondary)
                            Image(systemName: "chevron.right")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.tertiary)
                        }
                        .padding(.vertical, 10)
                    }
                    .buttonStyle(.plain)

                    if index < part.bom.count - 1 {
                        Divider()
                    }
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private var usedInSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Used In (\(parentAssemblies.count))", systemImage: "arrow.up.right.square")
                .font(.headline)

            VStack(spacing: 0) {
                ForEach(Array(parentAssemblies.enumerated()), id: \.element.id) { index, parent in
                    Button {
                        onSelectPart(parent.id)
                    } label: {
                        HStack {
                            VStack(alignment: .leading, spacing: 2) {
                                Text(parent.displayName)
                                    .font(.subheadline.weight(.medium))
                                    .foregroundStyle(.primary)
                                Text(parent.id)
                                    .font(.caption.monospaced())
                                    .foregroundStyle(.secondary)
                            }
                            Spacer()
                            Image(systemName: "chevron.right")
                                .font(.caption2.weight(.semibold))
                                .foregroundStyle(.tertiary)
                        }
                        .padding(.vertical, 10)
                    }
                    .buttonStyle(.plain)

                    if index < parentAssemblies.count - 1 {
                        Divider()
                    }
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private var solidsSection: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("Model Solids", systemImage: "cube.fill")
                .font(.headline)

            if !part.solids.isEmpty {
                Text("Part solids (\(part.solids.count))")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                FlowChipsView(items: part.solids, tint: BomcadTheme.accent)
            }

            if part.sceneSolids.count > part.solids.count {
                Text("Scene solids (\(part.sceneSolids.count))")
                    .font(.caption.weight(.semibold))
                    .foregroundStyle(.secondary)
                FlowChipsView(items: part.sceneSolids, tint: .secondary)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    private func formattedQty(_ qty: Double, unit: String?) -> String {
        let num = qty == floor(qty) ? String(format: "%.0f", qty) : String(format: "%.2f", qty)
        guard let unit, !unit.isEmpty, unit != "ea" else { return num }
        return "\(num) \(unit)"
    }
}

private struct FlowChipsView: View {
    let items: [String]
    let tint: Color

    var body: some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 6) {
                ForEach(items, id: \.self) { name in
                    Text(name)
                        .font(.caption.monospaced())
                        .padding(.horizontal, 8)
                        .padding(.vertical, 4)
                        .background(tint.opacity(0.12), in: Capsule())
                        .foregroundStyle(tint == .secondary ? Color.primary : tint)
                }
            }
        }
    }
}

// MARK: - Native Engineering Revision Requests UI (`/api/engineering/revisions`)

private enum RevisionQueueFilter: String, CaseIterable, Identifiable {
    case all = "All"
    case pending = "Pending"
    case proposed = "Proposed"
    case approved = "Approved"
    case rejected = "Rejected"
    case withdrawn = "Withdrawn"

    var id: String { rawValue }

    func matches(_ request: EngineeringRevisionRequest) -> Bool {
        switch self {
        case .all: return true
        case .pending: return request.parsedStatus == .pending
        case .proposed: return request.parsedStatus == .proposed
        case .approved: return request.parsedStatus == .approved
        case .rejected: return request.parsedStatus == .rejected
        case .withdrawn: return request.parsedStatus == .withdrawn
        }
    }
}

private enum ActiveRevisionAction: Identifiable {
    case approve(EngineeringRevisionRequest)
    case reject(EngineeringRevisionRequest)
    case correct(EngineeringRevisionRequest)
    case withdraw(EngineeringRevisionRequest)

    var id: String {
        switch self {
        case .approve(let req): return "approve-\(req.id)-\(req.version)"
        case .reject(let req): return "reject-\(req.id)-\(req.version)"
        case .correct(let req): return "correct-\(req.id)-\(req.version)"
        case .withdraw(let req): return "withdraw-\(req.id)-\(req.version)"
        }
    }

    var request: EngineeringRevisionRequest {
        switch self {
        case .approve(let req), .reject(let req), .correct(let req), .withdraw(let req):
            return req
        }
    }
}

struct EngineeringRevisionsSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    let part: EngineeringPart

    @State private var newPrompt = ""
    @State private var newConstraints = ""
    @State private var statusFilter: RevisionQueueFilter = .all
    @State private var activeAction: ActiveRevisionAction?
    @State private var pendingHeaderRole: RevisionOperatorRole = .engineer
    @State private var confirmedHeaderOperator = false

    private var queue: EngineeringRevisionQueue? {
        guard let loaded = session.partRevisionQueue else { return nil }
        if let loadedPart = loaded.part, loadedPart.id != part.id {
            return nil
        }
        return loaded
    }

    private var filteredRequests: [EngineeringRevisionRequest] {
        guard let queue else { return [] }
        return queue.requests.filter { statusFilter.matches($0) }
    }

    private var canSubmitRequest: Bool {
        !newPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty && !session.isMutatingRevision
    }

    var body: some View {
        NavigationStack {
            ScrollView {
                VStack(alignment: .leading, spacing: 16) {
                    disclaimerCard

                    if let error = session.revisionsError {
                        errorCard(error)
                    }

                    if session.revisionsError?.isPermissionDenied != true {
                        newRequestCard
                    }

                    if session.isLoadingRevisions && queue == nil {
                        HStack(spacing: 10) {
                            ProgressView()
                            Text("Loading revision requests…")
                                .font(.subheadline)
                                .foregroundStyle(.secondary)
                        }
                        .frame(maxWidth: .infinity, alignment: .center)
                        .padding(.vertical, 24)
                    } else if let queue {
                        filterBar(queue)

                        if filteredRequests.isEmpty {
                            ContentUnavailableView(
                                queue.requests.isEmpty ? "No Revision Requests Yet" : "No Matching Requests",
                                systemImage: "arrow.triangle.branch",
                                description: Text(
                                    queue.requests.isEmpty
                                        ? "Submit a revision request above. Local agents inspect pending requests through `bomcad-revisions` and attach Fit, Slice, and Cost evidence."
                                        : "Try selecting a different status filter."
                                )
                            )
                            .padding(.vertical, 12)
                        } else {
                            ForEach(filteredRequests) { req in
                                revisionRequestCard(req)
                            }
                        }
                    }
                }
                .padding()
            }
            .background(Color(.systemGroupedBackground))
            .navigationTitle("Revision Requests")
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .topBarLeading) {
                    Button {
                        Task { await session.loadRevisions(for: part.id) }
                    } label: {
                        Image(systemName: "arrow.clockwise")
                    }
                    .disabled(session.isLoadingRevisions)
                    .accessibilityLabel("Reload Revisions")
                }

                ToolbarItem(placement: .confirmationAction) {
                    Button("Done") { dismiss() }
                }
            }
            .refreshable {
                await session.loadRevisions(for: part.id)
            }
            .task(id: part.id) {
                if let currentRole = session.confirmedRevisionOperatorRole {
                    pendingHeaderRole = currentRole
                }
                await session.loadRevisions(for: part.id)
            }
            .sheet(item: $activeAction) { action in
                EngineeringRevisionActionSheet(
                    action: action,
                    disclaimer: queue?.disclaimer ?? EngineeringRevisionQueue.defaultDisclaimer
                ) {
                    Task { await session.loadRevisions(for: part.id) }
                }
            }
        }
    }

    @ViewBuilder
    private var disclaimerCard: some View {
        VStack(alignment: .leading, spacing: 8) {
            HStack(spacing: 8) {
                Label(part.displayName, systemImage: "cube")
                    .font(.subheadline.weight(.semibold))
                Text(part.id)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                Spacer()
                StatusPill(text: "Local .bomcad/ only", color: BomcadTheme.accent, systemImage: "lock.doc")
            }

            Text(queue?.disclaimer ?? EngineeringRevisionQueue.defaultDisclaimer)
                .font(.caption)
                .foregroundStyle(.secondary)

            if let activeRole = session.confirmedRevisionOperatorRole {
                HStack(spacing: 8) {
                    StatusPill(text: "Header Role: \(activeRole.title)", color: .orange, systemImage: "person.badge.shield.checkmark")
                    Spacer()
                    Button("Use Server Default") {
                        session.confirmRevisionOperatorRole(nil)
                        confirmedHeaderOperator = false
                        Task { await session.loadRevisions(for: part.id) }
                    }
                    .font(.caption.weight(.semibold))
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private func errorCard(_ error: BomcadAPIError) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            if error.isPermissionDenied {
                Label("Access Denied (HTTP 403)", systemImage: "lock.shield.fill")
                    .font(.headline)
                    .foregroundStyle(.red)
                Text(error.localizedDescription)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                Text("Revision requests require an explicit engineer or admin operator role. Local agents use the `bomcad-revisions` CLI instead of HTTP.")
                    .font(.caption)
                    .foregroundStyle(.secondary)

                Divider()

                VStack(alignment: .leading, spacing: 8) {
                    Text("Header-Mode Server Operator Confirmation")
                        .font(.caption.weight(.semibold))
                    Text("If this server runs without an authenticating reverse proxy, confirm your human operator role for this session only. This role is never saved to disk.")
                        .font(.caption)
                        .foregroundStyle(.secondary)

                    Picker("Operator Role", selection: $pendingHeaderRole) {
                        ForEach(RevisionOperatorRole.allCases) { role in
                            Text(role.title).tag(role)
                        }
                    }
                    .pickerStyle(.segmented)

                    Toggle(isOn: $confirmedHeaderOperator) {
                        Text("I confirm I am an authorized human operator (not an automated agent).")
                            .font(.caption)
                    }

                    Button {
                        session.confirmRevisionOperatorRole(pendingHeaderRole)
                        Task { await session.loadRevisions(for: part.id) }
                    } label: {
                        Label("Confirm \(pendingHeaderRole.title) Role & Retry", systemImage: "checkmark.shield")
                            .font(.subheadline.weight(.semibold))
                            .frame(maxWidth: .infinity)
                    }
                    .buttonStyle(.borderedProminent)
                    .tint(BomcadTheme.accent)
                    .disabled(!confirmedHeaderOperator || session.isLoadingRevisions)
                }
            } else if error.isVersionConflict {
                Label("Version Conflict (HTTP 409)", systemImage: "exclamationmark.arrow.triangle.2.circlepath")
                    .font(.headline)
                    .foregroundStyle(.orange)
                Text(error.localizedDescription)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                Button("Reload Latest Queue") {
                    Task { await session.loadRevisions(for: part.id) }
                }
                .buttonStyle(.borderedProminent)
                .tint(BomcadTheme.accent)
                .controlSize(.small)
            } else if error.isIntegrityFailure {
                Label("Integrity Verification Failed (HTTP 422)", systemImage: "exclamationmark.octagon.fill")
                    .font(.headline)
                    .foregroundStyle(.red)
                Text(error.localizedDescription)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                Button("Reload Queue") {
                    Task { await session.loadRevisions(for: part.id) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            } else {
                Label("Could Not Load Revisions", systemImage: "exclamationmark.triangle.fill")
                    .font(.headline)
                    .foregroundStyle(.red)
                Text(error.localizedDescription)
                    .font(.subheadline)
                    .foregroundStyle(.secondary)
                Button("Retry") {
                    Task { await session.loadRevisions(for: part.id) }
                }
                .buttonStyle(.bordered)
                .controlSize(.small)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 14, style: .continuous)
                .strokeBorder((error.isVersionConflict ? Color.orange : Color.red).opacity(0.35), lineWidth: 1)
        )
    }

    @ViewBuilder
    private var newRequestCard: some View {
        VStack(alignment: .leading, spacing: 10) {
            Label("New Revision Request", systemImage: "plus.circle")
                .font(.headline)

            TextField(
                "Describe the requested geometry or design change (e.g. Thicken bracket foot from 4 mm to 6 mm)",
                text: $newPrompt,
                axis: .vertical
            )
            .lineLimit(3...6)
            .textFieldStyle(.roundedBorder)
            .disabled(session.isMutatingRevision)

            TextField(
                "Constraints (optional, e.g. Preserve 0.20 mm pump clearance)",
                text: $newConstraints,
                axis: .vertical
            )
            .lineLimit(1...3)
            .textFieldStyle(.roundedBorder)
            .disabled(session.isMutatingRevision)

            HStack {
                Text("Recorded in `.bomcad/revisions.sqlite` for local agents.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Spacer()
                Button {
                    Task {
                        let promptText = newPrompt
                        let constraintsText = newConstraints
                        do {
                            _ = try await session.performRevisionAction(
                                .create(
                                    part: part.id,
                                    prompt: promptText,
                                    constraints: constraintsText
                                )
                            )
                            newPrompt = ""
                            newConstraints = ""
                        } catch {}
                    }
                } label: {
                    if session.isMutatingRevision {
                        ProgressView()
                            .controlSize(.small)
                    } else {
                        Label("Submit Request", systemImage: "paperplane.fill")
                            .font(.subheadline.weight(.semibold))
                    }
                }
                .buttonStyle(.borderedProminent)
                .tint(BomcadTheme.accent)
                .controlSize(.small)
                .disabled(!canSubmitRequest)
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private func filterBar(_ queue: EngineeringRevisionQueue) -> some View {
        ScrollView(.horizontal, showsIndicators: false) {
            HStack(spacing: 8) {
                ForEach(RevisionQueueFilter.allCases) { filter in
                    let count = countFor(filter, in: queue.counts)
                    let selected = statusFilter == filter
                    Button {
                        statusFilter = filter
                    } label: {
                        Text("\(filter.rawValue) (\(count))")
                            .font(.caption.weight(selected ? .semibold : .medium))
                            .padding(.horizontal, 11)
                            .padding(.vertical, 6)
                            .background(
                                selected ? BomcadTheme.accent : Color(.secondarySystemFill),
                                in: Capsule()
                            )
                            .foregroundStyle(selected ? .white : .primary)
                    }
                    .buttonStyle(.plain)
                }
            }
            .padding(.vertical, 2)
        }
    }

    @ViewBuilder
    private func revisionRequestCard(_ req: EngineeringRevisionRequest) -> some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack(alignment: .center, spacing: 8) {
                StatusPill(
                    text: req.parsedStatus?.title ?? req.status.capitalized,
                    color: statusColor(req.parsedStatus)
                )
                Text(req.id)
                    .font(.caption.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
                Spacer()
                StatusPill(text: "v\(req.version)", color: .secondary)
            }

            Text(req.prompt)
                .font(.body.weight(.medium))

            if !req.constraints.isEmpty {
                HStack(alignment: .top, spacing: 6) {
                    Text("Constraints:")
                        .font(.caption.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Text(req.constraints)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }

            Text("Requested by \(req.requestedBy.isEmpty ? "operator" : req.requestedBy) (\(req.requestedRole.isEmpty ? "engineer" : req.requestedRole))")
                .font(.caption)
                .foregroundStyle(.secondary)

            if req.parsedStatus == .approved || req.parsedStatus == .rejected || req.parsedStatus == .withdrawn {
                decisionCard(req)
            }

            if let proposal = req.activeProposal {
                proposalSection(proposal)
            } else if req.parsedStatus == .pending {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Awaiting local agent proposal")
                        .font(.caption.weight(.semibold))
                    Text("Run `bomcad-revisions pending --project <dir> --part \(req.partID)` locally to inspect and submit a proposal.")
                        .font(.caption.monospaced())
                        .foregroundStyle(.secondary)
                }
                .padding(10)
                .frame(maxWidth: .infinity, alignment: .leading)
                .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
            }

            if req.canApprove || req.canReject || req.canCorrect || req.canWithdraw {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 8) {
                        if req.canApprove {
                            Button {
                                activeAction = .approve(req)
                            } label: {
                                Label("Approve…", systemImage: "checkmark.seal.fill")
                                    .font(.caption.weight(.semibold))
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(BomcadTheme.inRange)
                            .controlSize(.small)
                            .disabled(session.isMutatingRevision)
                        }

                        if req.canReject {
                            Button(role: .destructive) {
                                activeAction = .reject(req)
                            } label: {
                                Label("Reject…", systemImage: "xmark.circle")
                                    .font(.caption.weight(.semibold))
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(session.isMutatingRevision)
                        }

                        if req.canCorrect {
                            Button {
                                activeAction = .correct(req)
                            } label: {
                                Label("Correct…", systemImage: "pencil")
                                    .font(.caption.weight(.medium))
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(session.isMutatingRevision)
                        }

                        if req.canWithdraw {
                            Button {
                                activeAction = .withdraw(req)
                            } label: {
                                Label("Withdraw…", systemImage: "arrow.uturn.backward")
                                    .font(.caption.weight(.medium))
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(session.isMutatingRevision)
                        }
                    }
                }
            }

            if !req.history.isEmpty {
                DisclosureGroup("Audit History (\(req.history.count))") {
                    VStack(alignment: .leading, spacing: 8) {
                        ForEach(req.history) { event in
                            VStack(alignment: .leading, spacing: 2) {
                                HStack {
                                    Text(event.eventType.capitalized)
                                        .font(.caption.weight(.semibold))
                                    Text("v\(event.requestVersion)")
                                        .font(.caption2.monospaced())
                                        .foregroundStyle(.secondary)
                                    Text("· \(event.actor) (\(event.actorRole))")
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if !event.note.isEmpty {
                                    Text(event.note)
                                        .font(.caption)
                                        .foregroundStyle(.secondary)
                                }
                                if let digest = event.proposalDigest, !digest.isEmpty {
                                    Text("sha256: \(String(digest.prefix(16)))…")
                                        .font(.caption2.monospaced())
                                        .foregroundStyle(.tertiary)
                                }
                            }
                            .padding(.top, 4)
                        }
                    }
                }
                .font(.caption.weight(.semibold))
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
    }

    @ViewBuilder
    private func decisionCard(_ req: EngineeringRevisionRequest) -> some View {
        let color = statusColor(req.parsedStatus)
        VStack(alignment: .leading, spacing: 4) {
            HStack(spacing: 6) {
                StatusPill(text: req.parsedStatus?.title ?? req.status.capitalized, color: color)
                if let by = req.decisionBy, !by.isEmpty {
                    Text("by \(by)\(req.decisionRole.map { " (\($0))" } ?? "")")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            }
            if let note = req.decisionNote, !note.isEmpty {
                Text(note)
                    .font(.caption)
            }
            if req.parsedStatus == .approved {
                Text("Recorded in `.bomcad/` only (`applies_changes: false`) — source files were not modified.")
                    .font(.caption2)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(color.opacity(0.08), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder
    private func proposalSection(_ proposal: EngineeringRevisionProposal) -> some View {
        VStack(alignment: .leading, spacing: 10) {
            HStack(alignment: .top, spacing: 8) {
                StatusPill(text: "Proposal #\(proposal.proposalNumber)", color: .blue)
                Text(proposal.summary)
                    .font(.subheadline.weight(.semibold))
            }

            HStack(spacing: 8) {
                Text("Agent: \(proposal.agentName)")
                    .font(.caption)
                    .foregroundStyle(.secondary)
                Text(proposal.id)
                    .font(.caption.monospaced())
                    .foregroundStyle(.tertiary)
            }

            if !proposal.rationale.isEmpty {
                Text(proposal.rationale)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            fitEvidenceCard(proposal.fit)
            sliceEvidenceCard(proposal.slice)
            costEvidenceCard(proposal.cost)

            if !proposal.affectedFiles.isEmpty {
                VStack(alignment: .leading, spacing: 4) {
                    Text("Affected files (informational — not modified automatically)")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    FlowChipsView(items: proposal.affectedFiles, tint: .secondary)
                }
            }

            VStack(alignment: .leading, spacing: 4) {
                HStack {
                    Text("SHA-256 Proposal Digest")
                        .font(.caption2.weight(.semibold))
                        .foregroundStyle(.secondary)
                    Spacer()
                    Button {
                        UIPasteboard.general.string = proposal.contentDigest
                        session.showToast("Copied SHA-256 digest.")
                    } label: {
                        Label("Copy", systemImage: "doc.on.doc")
                            .font(.caption2.weight(.semibold))
                    }
                    .buttonStyle(.borderless)
                }
                Text(proposal.contentDigest)
                    .font(.caption2.monospaced())
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            }
            .padding(8)
            .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 8, style: .continuous))
        }
        .padding(12)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.systemBackground).opacity(0.6), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color(.separator).opacity(0.45), lineWidth: 1)
        )
    }

    @ViewBuilder
    private func fitEvidenceCard(_ fit: EngineeringRevisionFitEvidence?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Fit", systemImage: "ruler")
                    .font(.caption.weight(.semibold))
                Spacer()
                if let fit {
                    StatusPill(text: evidenceLabel(fit.status), color: evidenceColor(fit.status))
                } else {
                    StatusPill(text: "Not supplied", color: .secondary)
                }
            }
            if let fit {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 14) {
                        if let clearance = fit.minClearanceMM {
                            metricPair("Min clearance", String(format: "%.2f mm", clearance))
                        }
                        if let interference = fit.interferenceMM3 {
                            metricPair(
                                "Interference",
                                String(format: "%.2f mm³", interference),
                                valueColor: interference > 0 ? BomcadTheme.interference : BomcadTheme.inRange
                            )
                        }
                        if let target = fit.targetRangeMM, !target.isEmpty {
                            metricPair("Target", target)
                        }
                    }
                }
                if !fit.summary.isEmpty {
                    Text(fit.summary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                ForEach(fit.pairs) { pair in
                    HStack {
                        Text("\(pair.a) ↔ \(pair.b)")
                            .font(.caption2.monospaced())
                            .foregroundStyle(.secondary)
                        Spacer()
                        if let gap = pair.gapMM {
                            Text(String(format: "%.2f mm", gap))
                                .font(.caption2.monospacedDigit().weight(.medium))
                        }
                        if let state = pair.state, !state.isEmpty {
                            StatusPill(text: evidenceLabel(state), color: evidenceColor(state))
                        }
                    }
                }
            } else {
                Text("No fit measurement attached.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder
    private func sliceEvidenceCard(_ slice: EngineeringRevisionSliceEvidence?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Slice", systemImage: "printer")
                    .font(.caption.weight(.semibold))
                Spacer()
                if let slice {
                    StatusPill(text: evidenceLabel(slice.status), color: evidenceColor(slice.status))
                } else {
                    StatusPill(text: "Not supplied", color: .secondary)
                }
            }
            if let slice {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 14) {
                        if let layers = slice.layers {
                            metricPair("Layers", "\(layers)")
                        }
                        if let dur = slice.formattedDuration {
                            metricPair("Duration", dur)
                        }
                        if let grams = slice.filamentGrams {
                            metricPair("Filament", String(format: "%.2f g", grams))
                        }
                        if let fresh = slice.sliceFresh {
                            metricPair(
                                "Freshness",
                                fresh ? "Fresh" : "Stale",
                                valueColor: fresh ? BomcadTheme.inRange : .orange
                            )
                        }
                    }
                }
                if let printer = slice.printer, !printer.isEmpty {
                    Text("Printer: \(printer)\(slice.material.map { " · \($0)" } ?? "")")
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
                if !slice.summary.isEmpty {
                    Text(slice.summary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
            } else {
                Text("No print slice evidence attached.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder
    private func costEvidenceCard(_ cost: EngineeringRevisionCostEvidence?) -> some View {
        VStack(alignment: .leading, spacing: 6) {
            HStack {
                Label("Cost", systemImage: "dollarsign.circle")
                    .font(.caption.weight(.semibold))
                Spacer()
                if let cost {
                    StatusPill(text: evidenceLabel(cost.status), color: evidenceColor(cost.status))
                } else {
                    StatusPill(text: "Not supplied", color: .secondary)
                }
            }
            if let cost {
                ScrollView(.horizontal, showsIndicators: false) {
                    HStack(spacing: 14) {
                        if let current = cost.currentUnitCost {
                            metricPair("Current", formatMoney(current, currency: cost.currency ?? "USD", signed: false))
                        }
                        if let proposed = cost.proposedUnitCost {
                            metricPair("Proposed", formatMoney(proposed, currency: cost.currency ?? "USD", signed: false))
                        }
                        if let delta = cost.deltaUnitCost {
                            metricPair(
                                "Delta",
                                formatMoney(delta, currency: cost.currency ?? "USD", signed: true),
                                valueColor: delta > 0 ? .orange : (delta < 0 ? BomcadTheme.inRange : .primary)
                            )
                        }
                        if let lead = cost.leadTimeDays {
                            metricPair("Lead time", "\(lead) d")
                        }
                    }
                }
                if let tooling = cost.toolingCost {
                    Text("Tooling: \(formatMoney(tooling, currency: cost.currency ?? "USD", signed: false))")
                        .font(.caption2.monospacedDigit())
                        .foregroundStyle(.secondary)
                }
                if !cost.summary.isEmpty {
                    Text(cost.summary)
                        .font(.caption)
                        .foregroundStyle(.secondary)
                }
                if let notes = cost.notes, !notes.isEmpty {
                    Text(notes)
                        .font(.caption2)
                        .foregroundStyle(.secondary)
                }
            } else {
                Text("No unit-cost comparison attached.")
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }
        }
        .padding(10)
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
    }

    @ViewBuilder
    private func metricPair(_ label: String, _ value: String, valueColor: Color = .primary) -> some View {
        VStack(alignment: .leading, spacing: 1) {
            Text(label)
                .font(.caption2)
                .foregroundStyle(.secondary)
            Text(value)
                .font(.caption.monospacedDigit().weight(.semibold))
                .foregroundStyle(valueColor)
        }
    }

    private func countFor(_ filter: RevisionQueueFilter, in counts: EngineeringRevisionCounts) -> Int {
        switch filter {
        case .all: return counts.total
        case .pending: return counts.pending
        case .proposed: return counts.proposed
        case .approved: return counts.approved
        case .rejected: return counts.rejected
        case .withdrawn: return counts.withdrawn
        }
    }

    private func statusColor(_ status: RevisionRequestStatus?) -> Color {
        switch status {
        case .pending: return .orange
        case .proposed: return BomcadTheme.accent
        case .approved: return BomcadTheme.inRange
        case .rejected: return BomcadTheme.interference
        case .withdrawn, .none: return .secondary
        }
    }

    private func evidenceLabel(_ raw: String) -> String {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "pass": return "Pass"
        case "fits": return "Fits"
        case "tight": return "Tight"
        case "loose": return "Loose"
        case "fail": return "Fail"
        case "cuts": return "Interference"
        case "warn": return "Warning"
        case "current": return "Current"
        case "stale": return "Stale"
        case "within_budget": return "Within budget"
        case "over_budget": return "Over budget"
        case "unmeasured": return "Unmeasured"
        case "not_applicable": return "N/A"
        default: return raw.replacingOccurrences(of: "_", with: " ").capitalized
        }
    }

    private func evidenceColor(_ raw: String) -> Color {
        switch raw.trimmingCharacters(in: .whitespacesAndNewlines).lowercased() {
        case "pass", "fits", "current", "within_budget":
            return BomcadTheme.inRange
        case "tight", "loose", "stale", "warn", "unmeasured":
            return .orange
        case "fail", "cuts", "over_budget":
            return BomcadTheme.interference
        default:
            return .secondary
        }
    }

    private func formatMoney(_ value: Double, currency: String, signed: Bool) -> String {
        let sign = signed ? (value > 0 ? "+" : (value < 0 ? "-" : "")) : (value < 0 ? "-" : "")
        let magnitude = String(format: "%.2f", abs(value))
        if currency.uppercased() == "USD" {
            return "\(sign)$\(magnitude)"
        }
        return "\(sign)\(magnitude) \(currency)"
    }
}

private struct EngineeringRevisionActionSheet: View {
    @Environment(AppSession.self) private var session
    @Environment(\.dismiss) private var dismiss

    let action: ActiveRevisionAction
    let disclaimer: String
    let onReloadNeeded: () -> Void

    @State private var note = ""
    @State private var reason = ""
    @State private var updatedPrompt = ""
    @State private var updatedConstraints = ""
    @State private var approveConfirmed = false
    @State private var localError: BomcadAPIError?

    var body: some View {
        NavigationStack {
            Form {
                if let localError {
                    Section {
                        VStack(alignment: .leading, spacing: 6) {
                            Label(
                                localError.isVersionConflict
                                    ? "Version Conflict (HTTP 409)"
                                    : (localError.isIntegrityFailure ? "Integrity Verification Failed (HTTP 422)" : "Action Failed"),
                                systemImage: "exclamationmark.triangle.fill"
                            )
                            .font(.subheadline.weight(.semibold))
                            .foregroundStyle(localError.isVersionConflict ? .orange : .red)

                            Text(localError.localizedDescription)
                                .font(.caption)
                                .foregroundStyle(.secondary)

                            if localError.isVersionConflict || localError.isIntegrityFailure {
                                Button("Reload Latest Queue") {
                                    onReloadNeeded()
                                    dismiss()
                                }
                                .font(.caption.weight(.semibold))
                            }
                        }
                    }
                }

                switch action {
                case .approve(let req):
                    Section("Pinned Proposal") {
                        LabeledContent("Request", value: "\(req.id) (v\(req.version))")
                        if let proposal = req.activeProposal {
                            LabeledContent("Proposal", value: "#\(proposal.proposalNumber) · \(proposal.id)")
                            VStack(alignment: .leading, spacing: 4) {
                                Text("SHA-256 Digest")
                                    .font(.caption)
                                    .foregroundStyle(.secondary)
                                Text(proposal.contentDigest)
                                    .font(.caption2.monospaced())
                                    .textSelection(.enabled)
                            }
                        }
                    }

                    Section("Approval Note (Optional)") {
                        TextField("e.g. Verified 0.20 mm fit clearance and PETG slice", text: $note, axis: .vertical)
                            .lineLimit(2...4)
                    }

                    Section {
                        Text(disclaimer)
                            .font(.caption)
                            .foregroundStyle(.secondary)
                        Toggle(isOn: $approveConfirmed) {
                            Text("I have reviewed the Fit, Slice, Cost evidence and SHA-256 digest and confirm recording approval in .bomcad/ only (source files stay untouched).")
                                .font(.caption)
                        }
                    } header: {
                        Text("Human Confirmation Required")
                    }

                case .reject(let req):
                    Section {
                        LabeledContent("Request", value: "\(req.id) (v\(req.version))")
                        TextField("Required rejection reason", text: $reason, axis: .vertical)
                            .lineLimit(3...6)
                    } header: {
                        Text("Reject Proposal")
                    } footer: {
                        Text("A rejection reason is required and recorded in the .bomcad/ audit log.")
                    }

                case .correct(let req):
                    Section {
                        LabeledContent("Request", value: "\(req.id) (v\(req.version))")
                        TextField("Updated prompt", text: $updatedPrompt, axis: .vertical)
                            .lineLimit(3...6)
                        TextField("Updated constraints (optional)", text: $updatedConstraints, axis: .vertical)
                            .lineLimit(1...3)
                        TextField("Correction note (optional)", text: $note, axis: .vertical)
                            .lineLimit(1...3)
                    } header: {
                        Text("Correct Revision Request")
                    } footer: {
                        Text("Saving increments v\(req.version) and returns the request to Pending for a fresh local-agent proposal.")
                    }

                case .withdraw(let req):
                    Section {
                        LabeledContent("Request", value: "\(req.id) (v\(req.version))")
                        TextField("Reason (optional)", text: $reason, axis: .vertical)
                            .lineLimit(2...4)
                    } header: {
                        Text("Withdraw Revision Request")
                    } footer: {
                        Text("Withdrawing closes this request in .bomcad/ without applying any changes.")
                    }
                }
            }
            .navigationTitle(sheetTitle)
            .navigationBarTitleDisplayMode(.inline)
            .toolbar {
                ToolbarItem(placement: .cancellationAction) {
                    Button("Cancel") { dismiss() }
                        .disabled(session.isMutatingRevision)
                }
                ToolbarItem(placement: .confirmationAction) {
                    Button(confirmButtonTitle, role: isDestructiveAction ? .destructive : nil) {
                        Task { await submitAction() }
                    }
                    .disabled(!canSubmit || session.isMutatingRevision)
                }
            }
            .onAppear {
                if case .correct(let req) = action {
                    updatedPrompt = req.prompt
                    updatedConstraints = req.constraints
                }
            }
        }
    }

    private var sheetTitle: String {
        switch action {
        case .approve: return "Confirm Approval"
        case .reject: return "Reject Proposal"
        case .correct: return "Correct Request"
        case .withdraw: return "Withdraw Request"
        }
    }

    private var confirmButtonTitle: String {
        switch action {
        case .approve: return "Confirm Approval"
        case .reject: return "Record Rejection"
        case .correct: return "Save Correction"
        case .withdraw: return "Withdraw"
        }
    }

    private var isDestructiveAction: Bool {
        switch action {
        case .reject, .withdraw: return true
        case .approve, .correct: return false
        }
    }

    private var canSubmit: Bool {
        switch action {
        case .approve(let req):
            return approveConfirmed && req.canApprove
        case .reject:
            return !reason.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .correct:
            return !updatedPrompt.trimmingCharacters(in: .whitespacesAndNewlines).isEmpty
        case .withdraw:
            return true
        }
    }

    private func submitAction() async {
        localError = nil
        let payload: EngineeringRevisionActionRequest
        switch action {
        case .approve(let req):
            guard let proposal = req.activeProposal else { return }
            payload = .approve(
                part: req.partID,
                id: req.id,
                expectedVersion: req.version,
                proposalID: proposal.id,
                proposalDigest: proposal.contentDigest,
                note: note,
                confirm: approveConfirmed
            )
        case .reject(let req):
            payload = .reject(
                part: req.partID,
                id: req.id,
                expectedVersion: req.version,
                reason: reason
            )
        case .correct(let req):
            payload = .correct(
                part: req.partID,
                id: req.id,
                expectedVersion: req.version,
                prompt: updatedPrompt,
                constraints: updatedConstraints,
                note: note
            )
        case .withdraw(let req):
            payload = .withdraw(
                part: req.partID,
                id: req.id,
                expectedVersion: req.version,
                reason: reason
            )
        }

        do {
            _ = try await session.performRevisionAction(payload)
            dismiss()
        } catch let error as BomcadAPIError {
            localError = error
        } catch {
            localError = .networkFailure(error.localizedDescription)
        }
    }
}
