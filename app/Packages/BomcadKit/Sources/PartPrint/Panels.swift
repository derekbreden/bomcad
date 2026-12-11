import AppKit
import Design
import Engine
import SwiftUI

/// Top leading: layers, time, filament by material and weight, and the printer; what is off
/// about the slice, in one plain line each; and a plate picker when the file has several.
struct PrintSummary: View {
    let info: PrintInfo
    let tab: TabModel
    let resolution: PrintResolution

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let solid = resolution.unmatchedSolid {
                Label("No matching plate for “\(solid)”. Showing another component.", systemImage: "info.circle")
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if let choices = resolution.prints, let current = resolution.current {
                if choices.count > 1 {
                    Picker("Print component", selection: Binding(get: { current.id }, set: { id in
                        guard let choice = choices.first(where: { $0.id == id }), choice.id != current.id else { return }
                        tab.show(resolution.selection(choice))
                    })) {
                        ForEach(choices) { choice in
                            Text("\(choice.name) · Plate \(choice.plate)").tag(choice.id)
                        }
                    }
                    .pickerStyle(.menu)
                    .labelsHidden()
                    .lineLimit(1)
                    .help("Choose a printable component of \(resolution.title)")
                } else if current.name != resolution.title {
                    Text(current.name).font(.headline)
                }
            }
            Text("\(PrintFormat.count(info.summary.layers)) layers · \(PrintFormat.duration(info.summary.seconds))")
                .font(.headline)
                .numberRole()
            ForEach(info.filaments) { filament in
                Text(PrintFormat.filament(material: filament.material, grams: filament.grams))
                    .numberRole()
            }
            if info.filaments.isEmpty, let material = resolution.current?.material {
                Text(material)
            }
            if let printer = info.summary.printer ?? resolution.current?.printer {
                Text(printer).foregroundStyle(.secondary)
            }
            if let disagreement = info.summary.timeDisagreement {
                Label(PrintFormat.disagreement(disagreement), systemImage: "clock.badge.exclamationmark")
                    .foregroundStyle(Palette.warning)
            }
            if info.recording {
                Label("Recorded preview · Plate \(info.plate)", systemImage: "film")
                    .foregroundStyle(.secondary)
                    .help("This recording shows sampled layers. Print opens the model in a slicer.")
            } else if let slice = info.slice, slice.state == "stale" {
                Label(PrintFormat.sentence(slice.next.map { "Not of the model as it is now. Next, \($0)." } ?? slice.said), systemImage: "exclamationmark.triangle")
                    .foregroundStyle(Palette.warning)
                    .fixedSize(horizontal: false, vertical: true)
                    .help(PrintFormat.sentence(slice.said))
            } else if let slice = info.slice, slice.state == "unknown" {
                Label(PrintFormat.sentence(slice.said), systemImage: "questionmark.circle")
                    .foregroundStyle(.secondary)
                    .fixedSize(horizontal: false, vertical: true)
            }
            if !info.recording && info.summary.plates > 1 {
                Picker("Plate", selection: Binding(get: { info.plate }, set: { show(plate: $0) })) {
                    ForEach(1...info.summary.plates, id: \.self) { plate in
                        Text("Plate \(plate)").tag(plate)
                    }
                }
                .pickerStyle(.menu)
                .fixedSize()
                .help("Which plate of the sliced file")
            }
        }
        .font(.callout)
        .textSelection(.enabled)
        .padding(Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: Spacing.l))
        .frame(maxWidth: 340, alignment: .leading)
        .fixedSize(horizontal: false, vertical: true)
    }

    private func show(plate: Int) {
        var next = tab.current
        next.options["plate"] = .number(Double(plate))
        for key in ["time", "layer", "playing"] { next.options[key] = nil }
        tab.show(next)
    }
}

/// The trailing edge: the layer shown, and a slider through the layers.
struct LayerRail: View {
    let playback: PrintPlayback
    let layers: Int

    var body: some View {
        VStack(spacing: Spacing.s) {
            Text(PrintFormat.count(playback.layer))
                .font(.callout.weight(.semibold))
                .numberRole()
                .contentTransition(.numericText())
            SystemSlider(name: "Layer", value: Double(playback.layer), range: 1...Double(max(layers, 1)), vertical: true) {
                let layer = Int($0.rounded())
                if layer != playback.layer { playback.seek(layer: layer) }
            }
                .frame(width: 22)
                .frame(maxHeight: 420)
            Text("1")
                .font(.caption)
                .numberRole()
                .foregroundStyle(.secondary)
        }
        .padding(.vertical, Spacing.m)
        .padding(.horizontal, Spacing.s)
        .glassEffect(.regular, in: .capsule)
        .fixedSize(horizontal: true, vertical: false)
        .padding(.vertical, Spacing.xl * 2)
    }
}

/// A system slider, upright (the top its high end) or across, that reports each step as it is
/// dragged, named for VoiceOver on the slider itself.
struct SystemSlider: NSViewRepresentable {
    let name: String
    let value: Double
    let range: ClosedRange<Double>
    var vertical = false
    var size: NSControl.ControlSize = .small
    let changed: (Double) -> Void

    func makeNSView(context: Context) -> NSSlider {
        let slider = NSSlider(value: 0, minValue: 0, maxValue: 1, target: context.coordinator, action: #selector(Coordinator.moved(_:)))
        slider.isVertical = vertical
        slider.isContinuous = true
        slider.controlSize = size
        return slider
    }

    func updateNSView(_ slider: NSSlider, context: Context) {
        context.coordinator.changed = changed
        slider.minValue = range.lowerBound
        slider.maxValue = range.upperBound
        if abs(slider.doubleValue - value) > (range.upperBound - range.lowerBound) * 1e-4 {
            slider.doubleValue = value
        }
        // VoiceOver reads a slider through its cell.
        slider.cell?.setAccessibilityLabel(name)
    }

    func makeCoordinator() -> Coordinator { Coordinator(changed: changed) }

    final class Coordinator: NSObject {
        var changed: (Double) -> Void

        init(changed: @escaping (Double) -> Void) {
            self.changed = changed
        }

        @MainActor @objc func moved(_ slider: NSSlider) {
            changed(slider.doubleValue)
        }
    }
}
