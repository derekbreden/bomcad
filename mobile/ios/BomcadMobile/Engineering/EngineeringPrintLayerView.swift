import SwiftUI
import BomcadMobileCore

/// Native SwiftUI Canvas print layer toolpath preview backed by `GET /api/engineering/print`.
struct EngineeringPrintLayerView: View {
    @Environment(AppSession.self) private var session

    let part: EngineeringPart

    @State private var currentLayerNumber: Int = 1
    @State private var layerData: EngineeringPrintLayer?
    @State private var plateBounds: EngineeringPrintLayer.Bounds?
    @State private var isLoading = false
    @State private var errorMessage: String?
    @State private var isPlaying = false
    @State private var playbackTask: Task<Void, Never>?

    var body: some View {
        VStack(alignment: .leading, spacing: 12) {
            HStack {
                Label("Print Layers", systemImage: "printer")
                    .font(.headline)
                Spacer()
                if let layerData {
                    Text("Layer \(layerData.layer) / \(layerData.layers)")
                        .font(.caption.monospacedDigit().weight(.semibold))
                        .foregroundStyle(.secondary)
                }
            }

            if !part.print {
                ContentUnavailableView(
                    "No Sliced Print Linked",
                    systemImage: "printer",
                    description: Text("This part has no `.gcode` or `.gcode.3mf` print plate linked in the project catalog.")
                )
                .frame(minHeight: 160)
            } else {
                canvasStage

                if let layerData {
                    HStack(spacing: 14) {
                        Label(String(format: "Z %.2f mm", layerData.zMM), systemImage: "arrow.up.to.line")
                        Label(formattedDuration(layerData.seconds), systemImage: "clock")
                        Label("\(layerData.segments.count) paths", systemImage: "scribble")
                    }
                    .font(.caption.monospacedDigit())
                    .foregroundStyle(.secondary)

                    if layerData.layers > 1 {
                        HStack(spacing: 10) {
                            Button {
                                stepLayer(-1)
                            } label: {
                                Image(systemName: "backward.frame.fill")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(currentLayerNumber <= 1)

                            Slider(
                                value: Binding(
                                    get: { Double(currentLayerNumber) },
                                    set: { newVal in
                                        let rounded = Int(newVal.rounded())
                                        if rounded != currentLayerNumber {
                                            currentLayerNumber = rounded
                                            session.selectedPrintLayer = rounded
                                            Task { await fetchLayer(rounded) }
                                        }
                                    }
                                ),
                                in: 1...Double(layerData.layers),
                                step: 1
                            )
                            .tint(BomcadTheme.accent)

                            Button {
                                stepLayer(1)
                            } label: {
                                Image(systemName: "forward.frame.fill")
                            }
                            .buttonStyle(.bordered)
                            .controlSize(.small)
                            .disabled(currentLayerNumber >= layerData.layers)

                            Button {
                                togglePlayback()
                            } label: {
                                Image(systemName: isPlaying ? "pause.fill" : "play.fill")
                            }
                            .buttonStyle(.borderedProminent)
                            .tint(BomcadTheme.accent)
                            .controlSize(.small)
                        }
                    }
                }

                if let errorMessage {
                    Label(errorMessage, systemImage: "exclamationmark.triangle")
                        .font(.caption)
                        .foregroundStyle(.red)
                }
            }
        }
        .padding()
        .frame(maxWidth: .infinity, alignment: .leading)
        .background(Color(.secondarySystemGroupedBackground), in: RoundedRectangle(cornerRadius: 14, style: .continuous))
        .task(id: part.id) {
            stopPlayback()
            plateBounds = nil
            currentLayerNumber = max(1, session.selectedPrintLayer)
            if part.print {
                await fetchLayer(currentLayerNumber)
            }
        }
        .onDisappear {
            stopPlayback()
        }
    }

    @ViewBuilder
    private var canvasStage: some View {
        ZStack {
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(Color(.tertiarySystemGroupedBackground))

            if let layerData, let bounds = plateBounds ?? layerData.computedBounds() {
                if layerData.segments.isEmpty {
                    Text("No extrusion on layer \(layerData.layer)")
                        .font(.caption)
                        .foregroundStyle(.secondary)
                } else {
                    Canvas { context, size in
                        let padding: CGFloat = 18
                        let drawW = max(1, size.width - padding * 2)
                        let drawH = max(1, size.height - padding * 2)
                        let scale = min(drawW / bounds.width, drawH / bounds.height)
                        let offsetX = padding + (drawW - bounds.width * scale) / 2
                        let offsetY = padding + (drawH - bounds.height * scale) / 2

                        var path = Path()
                        for seg in layerData.segments where seg.count == 4 {
                            let x1 = offsetX + (seg[0] - bounds.minX) * scale
                            let y1 = size.height - (offsetY + (seg[1] - bounds.minY) * scale)
                            let x2 = offsetX + (seg[2] - bounds.minX) * scale
                            let y2 = size.height - (offsetY + (seg[3] - bounds.minY) * scale)
                            path.move(to: CGPoint(x: x1, y: y1))
                            path.addLine(to: CGPoint(x: x2, y: y2))
                        }

                        context.stroke(
                            path,
                            with: .color(BomcadTheme.accent),
                            style: StrokeStyle(lineWidth: 1.5, lineCap: .round, lineJoin: .round)
                        )
                    }
                }
            } else if isLoading {
                ProgressView("Reading toolpath…")
            }
        }
        .frame(height: 260)
        .overlay(
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .strokeBorder(Color(.separator).opacity(0.45), lineWidth: 1)
        )
    }

    private func stepLayer(_ delta: Int) {
        guard let total = layerData?.layers else { return }
        let next = min(max(1, currentLayerNumber + delta), total)
        guard next != currentLayerNumber else { return }
        currentLayerNumber = next
        session.selectedPrintLayer = next
        Task { await fetchLayer(next) }
    }

    private func togglePlayback() {
        if isPlaying {
            stopPlayback()
            return
        }
        guard let total = layerData?.layers, total > 1 else { return }
        isPlaying = true
        playbackTask = Task {
            while !Task.isCancelled && isPlaying {
                try? await Task.sleep(for: .milliseconds(350))
                if Task.isCancelled || !isPlaying { break }
                let next = currentLayerNumber >= total ? 1 : currentLayerNumber + 1
                currentLayerNumber = next
                session.selectedPrintLayer = next
                await fetchLayer(next)
            }
        }
    }

    private func stopPlayback() {
        isPlaying = false
        playbackTask?.cancel()
        playbackTask = nil
    }

    private func fetchLayer(_ number: Int) async {
        guard let client = session.apiClient else { return }
        isLoading = true
        errorMessage = nil
        defer { isLoading = false }

        do {
            let result = try await client.fetchEngineeringPrint(part: part.id, layer: number)
            layerData = result
            currentLayerNumber = result.layer
            plateBounds = result.computedBounds(expanding: plateBounds)
        } catch {
            errorMessage = error.localizedDescription
            stopPlayback()
        }
    }

    private func formattedDuration(_ seconds: Double) -> String {
        if seconds < 60 {
            return String(format: "%.1fs", seconds)
        }
        let mins = Int(seconds) / 60
        let secs = Int(seconds) % 60
        return "\(mins)m \(secs)s"
    }
}
