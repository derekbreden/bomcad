import Design
import Engine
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

                Slider(value: Binding(get: { playback.time }, set: { playback.seek(seconds: $0) }), in: 0...max(info.seconds, 1))
                    .controlSize(.small)
                    .accessibilityLabel("Time")
                    .accessibilityValue("\(PrintFormat.clock(playback.time)) of \(PrintFormat.clock(info.seconds))")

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
                .accessibilityLabel("Speed")
            }

            HStack(spacing: Spacing.m) {
                Picker("Color by", selection: Binding(get: { playback.coloring }, set: { playback.color(by: $0) })) {
                    Text("Type").tag("type")
                    Text("Height").tag("height")
                    Text("Speed").tag("speed")
                    Text("Filament").tag("filament")
                }
                .pickerStyle(.segmented)
                .labelsHidden()
                .fixedSize()
                .help("What the toolpath colours mean")
                .accessibilityLabel("Color by")

                Divider().frame(height: 18)

                Legend(playback: playback, info: info)

                Spacer(minLength: Spacing.m)

                PrintButton(file: URL(fileURLWithPath: info.file))
            }
        }
        .padding(.horizontal, Spacing.l)
        .padding(.vertical, Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: Spacing.l + Spacing.xs))
        .frame(maxWidth: 1040)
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
        HStack(spacing: Spacing.m) {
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
/// menu lists the others and Reveal in Finder.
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
                        Button("Open in \(target.name)") {
                            chosen = target.bundleID
                            open(in: target)
                        }
                    }
                    Divider()
                    Button("Reveal in Finder") { PrintTargets.reveal(file) }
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
