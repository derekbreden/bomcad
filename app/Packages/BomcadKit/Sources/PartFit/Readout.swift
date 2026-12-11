import Charts
import Design
import Engine
import SwiftUI

/// Top leading: the verdict, the least clearance against what is meant, where it is tightest,
/// any overlap, how far the part travels, and how the clearance is spread.
struct ReadoutPanel: View {
    let tab: TabModel
    let report: FitReport?
    let frameTightest: () async -> Void

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            Sides(tab: tab, report: report)
            Divider()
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
                    Text(FitWords.waiting(report))
                        .foregroundStyle(.secondary)
                }
                .accessibilityElement(children: .combine)
            }
        }
        .frame(width: 300, alignment: .leading)
        .padding(Spacing.m)
        .glassEffect(.regular, in: .rect(cornerRadius: 16))
    }
}

/// The two parts, each beside the colour it is drawn in, and the ways to another fit.
private struct Sides: View {
    let tab: TabModel
    let report: FitReport?

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.xs) {
            if let report {
                side(report.a, swatch: Palette.fitA, role: "Moves")
                side(report.b, swatch: Palette.fitB, role: "Sits in")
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

    var body: some View {
        VStack(alignment: .leading, spacing: Spacing.s) {
            HStack(spacing: Spacing.s) {
                VerdictMark(state: report.state)
                Text(FitWords.verdict(report.state))
                    .font(.title3.weight(.semibold))
            }
            .accessibilityElement(children: .combine)
            if let least = FitWords.least(report) {
                Text(least)
                    .numberRole()
                    .textSelection(.enabled)
            }
            if report.least != nil {
                Button("Show where it is tightest") { Task { await frameTightest() } }
                    .buttonStyle(.link)
            }
            if let overlap = FitWords.interference(report.interferenceMm3) {
                Text(overlap).numberRole()
            }
            if let travel = FitWords.travel(report) {
                Text(travel)
                    .numberRole()
                    .fixedSize(horizontal: false, vertical: true)
            }
            if report.state == "unmeasured" || report.meets == false {
                ForEach(report.reasons ?? [], id: \.self) { reason in
                    Text(reason)
                        .foregroundStyle(.secondary)
                        .fixedSize(horizontal: false, vertical: true)
                }
            }
            if let histogram = report.histogram, histogram.areaMm2.contains(where: { $0 > 0 }) {
                ClearanceChart(histogram: histogram, legend: report.legend, meant: report.meant)
            }
        }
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
                .font(.caption)
                .foregroundStyle(.secondary)
            Chart {
                if let lo = meant.first ?? nil {
                    RectangleMark(xStart: .value("From", lo), xEnd: .value("To", (meant.count > 1 ? meant[1] : nil) ?? (bins.last?.to ?? lo)))
                        .foregroundStyle(.secondary.opacity(0.15))
                        .accessibilityLabel("Meant \(FitWords.range(meant)) mm")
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
            .chartYAxis(.hidden)
            .chartXAxis {
                AxisMarks(values: .automatic(desiredCount: 4)) { value in
                    AxisGridLine()
                    AxisValueLabel {
                        if let mm = value.as(Double.self) { Text(String(format: "%.2f", mm)).monospacedDigit() }
                    }
                }
            }
            .frame(height: 72)
            Text("mm; the shaded band is the range meant")
                .font(.caption2)
                .foregroundStyle(.secondary)
        }
    }
}
