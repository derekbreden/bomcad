import Charts
import Design
import Engine
import SwiftUI

/// The gap and the controls for the two sides stay on the model.
struct ReadoutPanel: View {
    let tab: TabModel
    let report: FitReport?
    let frameTightest: () async -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            if let report, report.status == "measured" {
                Measured(report: report, frameTightest: frameTightest)
            } else if let report, report.status == "failed" {
                Label("Couldn't measure this fit", systemImage: "exclamationmark.triangle")
                    .font(.headline)
                Text(report.error ?? "")
                    .foregroundStyle(.secondary)
                    .textSelection(.enabled)
            } else {
                HStack(spacing: Spacing.s) {
                    ProgressView().controlSize(.small)
                        .accessibilityHidden(true)
                    Text(FitWords.waiting(report))
                        .foregroundStyle(.secondary)
                }
            }
            Divider()
            Sides(tab: tab, report: report)
        }
        .frame(width: 234, alignment: .leading)
        .tint(Palette.marine)
        .padding(Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: 16))
    }
}

/// The two parts, each beside the colour it is drawn in, and the ways to another fit.
private struct Sides: View {
    let tab: TabModel
    let report: FitReport?

    var body: some View {
        let pair = FitPair(tab.current)
        if let moving = pair.moving, let fixed = pair.fixed {
            VStack(alignment: .leading, spacing: Spacing.xs) {
                side([moving], swatch: Palette.fitA, role: "Moves")
                side([fixed], swatch: Palette.fitB, role: "Against")
            }
            HStack(spacing: Spacing.s) {
                Button("Change pair") { tab.show(pair.replacingFixed) }
                    .help("Choose another solid in this assembly")
                Button("Swap", systemImage: "arrow.left.arrow.right") { tab.show(pair.swapped) }
                    .help("Move the other solid when drawing the pair apart")
            }
            .controlSize(.small)
        } else {
            if let report {
                HStack(spacing: 14) {
                    side(report.a, swatch: Palette.fitA, role: "Moves")
                    side(report.b, swatch: Palette.fitB, role: "Against")
                }
            }
            HStack(spacing: Spacing.s) {
                OtherSideButton(tab: tab, side: report?.a ?? [])
                OtherFitsMenu(tab: tab)
            }
            .controlSize(.small)
        }
    }

    private func side(_ globs: [String], swatch: Swatch, role: String) -> some View {
        HStack(spacing: Spacing.s) {
            Circle().fill(swatch).frame(width: 10, height: 10)
                .accessibilityHidden(true)
            Text(FitWords.side(globs))
                .font(.system(.callout, design: .monospaced))
                .lineLimit(1)
                .truncationMode(.middle)
                .help("\(role): \(FitWords.side(globs))")
        }
        .accessibilityElement(children: .combine)
        .accessibilityLabel("\(role): \(FitWords.side(globs))")
    }
}

/// The lines of a measured fit, in the order a person asks them.
private struct Measured: View {
    let report: FitReport
    let frameTightest: () async -> Void

    @Environment(FitWorkspace.self) private var workspace: FitWorkspace?
    @State private var showingReport = false

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                if report.meant.isEmpty {
                    Text(FitWords.measurement(report)).font(.title3.weight(.semibold))
                } else {
                    VerdictMark(state: report.state)
                    Text(FitWords.verdict(report.state))
                        .font(.title3.weight(.semibold))
                }
                Spacer(minLength: 0)
                if let least = report.least {
                    Text("\(FitWords.mm(least.mm)) mm")
                        .font(.title3.weight(.semibold).monospacedDigit())
                        .textSelection(.enabled)
                }
            }
            if !FitWords.range(report.meant).isEmpty {
                Text("Target clearance  \(FitWords.range(report.meant)) mm")
                    .font(.callout.monospacedDigit())
                    .foregroundStyle(.secondary)
            }
            if let overlap = FitWords.interference(report.interferenceMm3) {
                Text(overlap).numberRole()
            }
            if report.state == "unmeasured" || report.meets == false {
                ForEach(report.reasons ?? [], id: \.self) { reason in
                    Text(reason)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            HStack(spacing: 15) {
                if report.least != nil {
                    Button("Locate gap", systemImage: "viewfinder") { Task { await frameTightest() } }
                        .help("Show where the fit is tightest")
                }
                if workspace?.inspectorVisible != true, report.hasMeasurements {
                    Button("Fit report", systemImage: "chart.bar") { showingReport.toggle() }
                        .help("Show travel and clearance distribution")
                        .popover(isPresented: $showingReport) {
                            FitMeasurements(report: report)
                                .frame(width: 312, alignment: .leading)
                                .padding(Spacing.l)
                        }
                }
            }
            .font(.callout.weight(.medium))
            .buttonStyle(.borderless)
        }
    }
}

/// Shared by the inspector and the popover available when the inspector is closed.
struct FitMeasurements: View {
    let report: FitReport

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.l) {
            if let histogram = report.surfaceHistogram {
                ClearanceChart(histogram: histogram, legend: report.legend, meant: report.meant)
            }
            if let travel = FitWords.travel(report) {
                VStack(alignment: .leading, spacing: Spacing.s) {
                    Text("Travel")
                        .font(.headline)
                        .accessibilityAddTraits(.isHeader)
                    Text(travel)
                        .font(.callout.monospacedDigit())
                        .fixedSize(horizontal: false, vertical: true)
                        .textSelection(.enabled)
                }
            }
        }
        .frame(maxWidth: .infinity, alignment: .leading)
    }
}

/// The verdict's mark: the only colour in the readout besides the chart.
struct VerdictMark: View {
    let state: String?

    var body: some View {
        let (symbol, tint): (String, Color) =
            switch state {
            case "fits": ("checkmark.circle.fill", Palette.pass)
            case "cuts": ("xmark.circle.fill", Palette.fail)
            case "tight", "loose": ("exclamationmark.circle.fill", Palette.warning)
            default: ("questionmark.circle", Palette.unmeasured)
            }
        Image(systemName: symbol)
            .foregroundStyle(tint)
            .imageScale(.large)
            .accessibilityHidden(true)
    }
}

/// How much surface lies at each clearance, each bar in its band's colour, with the range meant
/// marked.
struct ClearanceChart: View {
    let histogram: FitReport.Histogram
    let legend: [FitReport.Band]
    let meant: [Double?]

    private struct Bin: Identifiable {
        let id: Int
        let from: Double
        let to: Double
        let area: Double
    }

    private var bins: [Bin] {
        histogram.areaMm2.enumerated().map { i, area in
            let from = histogram.startMm + Double(i) * histogram.binMm
            return Bin(id: i, from: from, to: from + histogram.binMm, area: area)
        }
    }

    private func swatch(_ mm: Double) -> Swatch {
        legend.first { $0.holds(mm) }?.swatch ?? Palette.clearanceLoose
    }

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            Text("Surface area by clearance")
                .font(.headline)
                .accessibilityAddTraits(.isHeader)
            Chart {
                if let lo = meant.first ?? nil {
                    RectangleMark(xStart: .value("From", lo), xEnd: .value("To", (meant.count > 1 ? meant[1] : nil) ?? (bins.last?.to ?? lo)))
                        .foregroundStyle(.secondary.opacity(0.15))
                        .accessibilityLabel("Target \(FitWords.range(meant)) mm")
                }
                ForEach(bins) { bin in
                    RectangleMark(
                        xStart: .value("From", bin.from), xEnd: .value("To", bin.to),
                        yStart: .value("None", 0), yEnd: .value("Area", bin.area)
                    )
                    .foregroundStyle(swatch((bin.from + bin.to) / 2).color)
                    .accessibilityLabel("\(FitWords.mm(bin.from)) to \(FitWords.mm(bin.to)) mm")
                    .accessibilityValue(String(format: "%.1f mm²", bin.area))
                }
            }
            .chartYAxis {
                AxisMarks(position: .leading, values: .automatic(desiredCount: 3))
            }
            .chartXAxis {
                AxisMarks(values: .automatic(desiredCount: 4)) { value in
                    AxisGridLine()
                    AxisValueLabel {
                        if let mm = value.as(Double.self) { Text(FitWords.mm(mm)).monospacedDigit() }
                    }
                }
            }
            .frame(height: 116)
            .padding(.top, Spacing.s)
            Text(meant.isEmpty ? "Surface area in mm² by seated clearance in mm." : "Surface area in mm² by seated clearance in mm. The shaded band marks the target.")
                .font(.caption)
                .foregroundStyle(.secondary)
                .fixedSize(horizontal: false, vertical: true)
        }
    }
}
