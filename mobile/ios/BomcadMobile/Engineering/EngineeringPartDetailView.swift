import SwiftUI
import UIKit
import BomcadMobileCore

/// Native Engineering Part Detail view supporting 3D viewport inspection, native Print layer
/// toolpath Canvas, native Fit clearance measurement, BOM drill-down, Where-Used parents,
/// deep-link sharing, and `.mesh` export to Files.
struct EngineeringPartDetailView: View {
    @Environment(AppSession.self) private var session

    let part: EngineeringPart
    var onSelectPart: (String) -> Void

    @State private var isDownloadingModel = false
    @State private var isShowingFullscreen3D = false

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
                    if !part.bom.isEmpty {
                        Button {
                            session.openEngineering(section: .materials, partID: part.id)
                        } label: {
                            Label("Plan Materials", systemImage: "list.bullet.rectangle")
                                .font(.caption.weight(.semibold))
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(BomcadTheme.accent)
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
