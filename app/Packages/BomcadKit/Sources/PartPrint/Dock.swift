import AppKit
import Design
import Engine
import Stage
import SwiftUI

/// The glass bar along the bottom: Play, the timeline, elapsed and total time, speed; colour by;
/// the legend, each entry a switch; Print.
struct PrintDock: View {
    let playback: PrintPlayback
    let info: PrintInfo

    var body: some View {
        VStack(spacing: Spacing.s) {
            HStack(spacing: Spacing.m) {
                Button {
                    playback.togglePlay()
                } label: {
                    Label(playback.playing ? "Pause" : "Play", systemImage: playback.playing ? "pause.fill" : "play.fill")
                        .contentTransition(.symbolEffect(.replace))
                }
                .labelStyle(.iconOnly)
                .buttonStyle(.borderless)
                .controlSize(.large)
                .help(playback.playing ? "Pause (Space)" : "Play (Space)")

                SystemSlider(name: "Time", value: playback.time, range: 0...max(info.seconds, 1)) { playback.seek(seconds: $0) }

                Text("\(PrintFormat.clock(playback.time)) / \(PrintFormat.clock(info.seconds))")
                    .numberRole()
                    .foregroundStyle(.secondary)
                    .fixedSize()
                    .accessibilityHidden(true)

                Picker("Speed", selection: Binding(get: { playback.speed }, set: { playback.setSpeed($0) })) {
                    ForEach(speeds, id: \.self) { speed in
                        Text(PrintFormat.speed(speed)).tag(speed)
                    }
                }
                .pickerStyle(.menu)
                .labelsHidden()
                .fixedSize()
                .help("Playback speed: seconds of printing each second")
            }

            // One row where the stage is wide enough; else the legend wraps under the rest.
            ViewThatFits(in: .horizontal) {
                HStack(spacing: Spacing.m) {
                    coloring
                    Divider().frame(height: 18)
                    legend
                    Spacer(minLength: Spacing.m)
                    printButton
                }
                VStack(alignment: .leading, spacing: Spacing.s) {
                    HStack(spacing: Spacing.m) {
                        coloring
                        Spacer(minLength: Spacing.m)
                        printButton
                    }
                    legend
                }
                VStack(alignment: .leading, spacing: Spacing.s) {
                    coloring
                    legend
                    printButton
                }
            }
        }
        .padding(.horizontal, Spacing.l)
        .padding(.vertical, Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: Spacing.l + Spacing.xs))
        .frame(maxWidth: 1040)
    }

    private var coloring: some View {
        StageSegments(
            "Color by", help: "What the toolpath colours mean",
            selection: Binding(get: { playback.coloring }, set: { playback.color(by: $0) }),
            choices: [("type", "Type"), ("height", "Height"), ("speed", "Speed"), ("filament", "Filament")])
    }

    private var legend: some View {
        Legend(playback: playback, info: info)
    }

    private var printButton: some View {
        PrintButton(file: URL(fileURLWithPath: info.file))
    }

    /// The speeds offered, with the one playing among them.
    private var speeds: [Double] {
        Array(Set(info.speeds + [playback.speed])).sorted()
    }
}

/// The legend: a switch for each group the print has, with its colour when colouring by type; the
/// ramp when colouring by height or speed; the filaments when colouring by filament.
struct Legend: View {
    let playback: PrintPlayback
    let info: PrintInfo

    var body: some View {
        WrappingRow(spacing: Spacing.m, lineSpacing: Spacing.xs) {
            ForEach(info.legend) { entry in
                Toggle(isOn: Binding(get: { playback.isShown(entry.group) }, set: { playback.set(entry.group, shown: $0) })) {
                    HStack(spacing: Spacing.xs) {
                        if playback.coloring == "type" {
                            Circle().fill(swatch(entry.color)).frame(width: 9, height: 9)
                        }
                        Text(entry.title)
                    }
                }
                .toggleStyle(.checkbox)
                .fixedSize()
                .help(help(entry))
            }
            switch playback.coloring {
            case "height": RampKey(ramp: info.ramps.height, unit: "mm")
            case "speed": RampKey(ramp: info.ramps.speed, unit: "mm/s")
            case "filament":
                ForEach(info.filaments) { filament in
                    HStack(spacing: Spacing.xs) {
                        Circle().fill(swatch(filament.color)).frame(width: 9, height: 9)
                        Text(filament.material ?? "Filament \(filament.tool + 1)")
                    }
                    .fixedSize()
                }
            default: EmptyView()
            }
        }
        .font(.callout)
    }

    private func help(_ entry: PrintInfo.LegendEntry) -> String {
        entry.group == "travel"
            ? "Show the moves that carry the nozzle without printing"
            : "\(entry.title): \(PrintFormat.duration(entry.seconds)), \(PrintFormat.grams(entry.grams))"
    }
}

/// Its views side by side, starting a new line where the next would not fit the width offered.
struct WrappingRow: Layout {
    var spacing: CGFloat
    var lineSpacing: CGFloat

    func sizeThatFits(proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) -> CGSize {
        let lines = self.lines(subviews, width: proposal.width)
        let width = lines.map(\.width).max() ?? 0
        let height = lines.map(\.height).reduce(0, +) + lineSpacing * CGFloat(max(lines.count - 1, 0))
        return CGSize(width: width, height: height)
    }

    func placeSubviews(in bounds: CGRect, proposal: ProposedViewSize, subviews: Subviews, cache: inout ()) {
        var y = bounds.minY
        for line in lines(subviews, width: bounds.width) {
            var x = bounds.minX
            for index in line.members {
                let size = subviews[index].sizeThatFits(.unspecified)
                subviews[index].place(at: CGPoint(x: x, y: y + (line.height - size.height) / 2), proposal: ProposedViewSize(size))
                x += size.width + spacing
            }
            y += line.height + lineSpacing
        }
    }

    private struct Line {
        var members: [Int] = []
        var width: CGFloat = 0
        var height: CGFloat = 0
    }

    private func lines(_ subviews: Subviews, width: CGFloat?) -> [Line] {
        var lines: [Line] = []
        var line = Line()
        for index in subviews.indices {
            let size = subviews[index].sizeThatFits(.unspecified)
            let grown = line.members.isEmpty ? size.width : line.width + spacing + size.width
            if let width, !line.members.isEmpty, grown > width {
                lines.append(line)
                line = Line()
            }
            line.width = line.members.isEmpty ? size.width : line.width + spacing + size.width
            line.height = max(line.height, size.height)
            line.members.append(index)
        }
        if !line.members.isEmpty { lines.append(line) }
        return lines
    }
}

/// A colour ramp from low to high, with its ends' values.
struct RampKey: View {
    let ramp: PrintInfo.Ramp
    let unit: String

    var body: some View {
        HStack(spacing: Spacing.xs) {
            Text(value(ramp.low)).numberRole().foregroundStyle(.secondary)
            Capsule()
                .fill(LinearGradient(colors: ramp.colors.map { swatch($0).color }, startPoint: .leading, endPoint: .trailing))
                .frame(width: 90, height: 8)
            Text("\(value(ramp.high)) \(unit)").numberRole().foregroundStyle(.secondary)
        }
        .fixedSize()
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("From \(value(ramp.low)) to \(value(ramp.high)) \(unit)")
    }

    private func value(_ v: Double) -> String {
        v.formatted(.number.precision(.fractionLength(0...1)))
    }
}

/// Print: hands the sliced file to the person's chosen app, or a printer sender, or a slicer. Its
/// menu opens the file once in one of the others, reveals it in Finder, and leads to Settings ›
/// Printing, where the choice is made.
struct PrintButton: View {
    let file: URL
    @AppStorage(PrintTargets.choiceKey) private var chosen = ""
    @State private var installed: [PrintTarget] = []
    @State private var failure: String?

    var body: some View {
        Group {
            if let main = PrintTargets.main(of: installed, chosen: chosen) {
                Menu {
                    ForEach(PrintTargets.others(of: installed, chosen: chosen)) { target in
                        Button("Open in \(target.name)") { open(in: target) }
                    }
                    Divider()
                    Button("Reveal in Finder") { PrintTargets.reveal(file) }
                    Divider()
                    Button("Printing Settings…", action: Self.showPrintingSettings)
                } label: {
                    Label("Print", systemImage: "printer")
                } primaryAction: {
                    open(in: main)
                }
                .help("Open the sliced file in \(main.name)")
            } else {
                Menu {
                    Text("No app on this Mac prints or slices this file")
                    Button("Reveal in Finder") { PrintTargets.reveal(file) }
                    Divider()
                    Button("Printing Settings…", action: Self.showPrintingSettings)
                } label: {
                    Label("Print", systemImage: "printer")
                }
                .help("No printer app or slicer was found on this Mac")
            }
        }
        .menuStyle(.button)
        .buttonStyle(.borderedProminent)
        .fixedSize()
        .task { installed = PrintTargets.installed() }
        .alert(failure ?? "", isPresented: Binding(get: { failure != nil }, set: { if !$0 { failure = nil } })) {
            Button("OK") { failure = nil }
        }
    }

    /// Settings › Printing, by `showPrintingSettings:` up the responder chain.
    private static func showPrintingSettings() {
        NSApp.sendAction(Selector(("showPrintingSettings:")), to: nil, from: nil)
    }

    private func open(in target: PrintTarget) {
        Task {
            do {
                try await PrintTargets.open(file, in: target)
            } catch {
                failure = "Couldn't open the sliced file in \(target.name)."
            }
        }
    }
}
