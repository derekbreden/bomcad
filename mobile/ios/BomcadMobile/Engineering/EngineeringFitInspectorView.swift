import SwiftUI
import BomcadMobileCore

/// Native Fit & Clearance measurement view backed by `GET /api/engineering/fit`.
struct EngineeringFitInspectorView: View {
    @Environment(AppSession.self) private var session

    let part: EngineeringPart

    @State private var solidA: String = ""
    @State private var solidB: String = ""
    @State private var result: EngineeringFitResult?
    @State private var isLoading = false
    @State private var errorMessage: String?

    var body: some View {
        VStack(alignment: .leading, spacing: 14) {
            HStack {
                Label("Fit & Clearance", systemImage: "ruler")
                    .font(.headline)
                Spacer()
                if part.canMeasureFit {
                    Button {
                        session.openEngineering(
                            section: .parts,
                            partID: part.id,
                            mode: .fit,
                            fitA: solidA,
                            fitB: solidB,
                            preferWebFallback: true
                        )
                    } label: {
                        Label("3D Fit View", systemImage: "view.3d")
                            .font(.caption.weight(.medium))
                    }
                    .buttonStyle(.bordered)
                    .controlSize(.small)
                }
            }

            if !part.canMeasureFit {
                ContentUnavailableView(
                    "Need Two Solids to Check Fit",
                    systemImage: "ruler",
                    description: Text("Fit measurements require a linked 3D scene with at least two solids.")
                )
                .frame(minHeight: 150)
            } else {
                if !part.fits.isEmpty {
                    VStack(alignment: .leading, spacing: 6) {
                        Text("Configured Fits")
                            .font(.caption.weight(.semibold))
                            .foregroundStyle(.secondary)
                        ScrollView(.horizontal, showsIndicators: false) {
                            HStack(spacing: 8) {
                                ForEach(part.fits) { spec in
                                    let active = solidA == spec.a && solidB == spec.b
                                    Button {
                                        solidA = spec.a
                                        solidB = spec.b
                                        session.selectedFitA = spec.a
                                        session.selectedFitB = spec.b
                                        Task { await measure() }
                                    } label: {
                                        Text(spec.name)
                                            .font(.caption.weight(active ? .semibold : .medium))
                                            .padding(.horizontal, 10)
                                            .padding(.vertical, 6)
                                            .background(active ? BomcadTheme.accent : Color(.tertiarySystemFill), in: Capsule())
                                            .foregroundStyle(active ? .white : .primary)
                                    }
                                    .buttonStyle(.plain)
                                }
                            }
                        }
                    }
                }

                VStack(spacing: 10) {
                    Picker("Solid A", selection: $solidA) {
                        ForEach(part.sceneSolids, id: \.self) { name in
                            Text(name).tag(name)
                        }
                    }
                    .pickerStyle(.menu)
                    .frame(maxWidth: .infinity, alignment: .leading)

                    Picker("Solid B", selection: $solidB) {
                        ForEach(part.sceneSolids, id: \.self) { name in
                            Text(name).tag(name)
                        }
                    }
                    .pickerStyle(.menu)
                    .frame(maxWidth: .infinity, alignment: .leading)
                }
                .padding(10)
                .background(Color(.tertiarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 10, style: .continuous))
                .onChange(of: solidA) { _, _ in syncAndMeasure() }
                .onChange(of: solidB) { _, _ in syncAndMeasure() }

                if isLoading {
                    HStack {
                        ProgressView()
                        Text("Measuring clearance…")
                            .font(.subheadline)
                            .foregroundStyle(.secondary)
                    }
                    .padding(.vertical, 8)
                } else if let errorMessage {
                    Label(errorMessage, systemImage: "exclamationmark.triangle")
                        .font(.callout)
                        .foregroundStyle(.red)
                } else if let result {
                    verdictCard(result)
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .task(id: part.id) {
            if let pair = part.defaultFitPair(requestedA: session.selectedFitA, requestedB: session.selectedFitB) {
                solidA = pair.0
                solidB = pair.1
                session.selectedFitA = pair.0
                session.selectedFitB = pair.1
                await measure()
            }
        }
    }

    @ViewBuilder
    private func verdictCard(_ fit: EngineeringFitResult) -> some View {
        let color = BomcadTheme.fitColor(for: fit.classification)

        VStack(alignment: .leading, spacing: 10) {
            HStack {
                VStack(alignment: .leading, spacing: 2) {
                    Text(fit.readingTitle.uppercased())
                        .font(.caption2.weight(.bold))
                        .foregroundStyle(color)
                    Text(fit.formattedValue)
                        .font(.title2.monospacedDigit().weight(.bold))
                }
                Spacer()
                StatusPill(
                    text: fit.readingTitle,
                    color: color,
                    systemImage: fit.classification == .interference ? "exclamationmark.octagon.fill" : "checkmark.circle.fill"
                )
            }

            if let note = fit.detailNote {
                Text(note)
                    .font(.caption)
                    .foregroundStyle(.secondary)
            }

            Divider()

            VStack(alignment: .leading, spacing: 4) {
                if let pA = fit.pointA {
                    LabeledContent("Point on \(fit.a)") {
                        Text(formatPoint(pA))
                            .font(.caption.monospaced())
                    }
                }
                if let pB = fit.pointB {
                    LabeledContent("Point on \(fit.b)") {
                        Text(formatPoint(pB))
                            .font(.caption.monospaced())
                    }
                }
            }
            .font(.caption)
        }
        .padding()
        .background(color.opacity(0.08), in: RoundedRectangle(cornerRadius: 12, style: .continuous))
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(color.opacity(0.32), lineWidth: 1)
        )
    }

    private func syncAndMeasure() {
        guard !solidA.isEmpty, !solidB.isEmpty else { return }
        if solidA == solidB {
            errorMessage = "Choose two different solids."
            result = nil
            return
        }
        session.selectedFitA = solidA
        session.selectedFitB = solidB
        Task { await measure() }
    }

    private func measure() async {
        guard let client = session.apiClient, !solidA.isEmpty, !solidB.isEmpty, solidA != solidB else {
            return
        }
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }

        do {
            result = try await client.fetchEngineeringFit(part: part.id, a: solidA, b: solidB)
        } catch {
            errorMessage = error.localizedDescription
            result = nil
        }
    }

    private func formatPoint(_ xyz: [Double]) -> String {
        xyz.map { String(format: "%.2f", $0) }.joined(separator: ", ")
    }
}
