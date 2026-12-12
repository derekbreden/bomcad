import Design
import Engine
import Foundation
import SwiftUI

/// A fit as the stage measured it: `fit.report` (`crates/stage-fit`).
public struct FitReport: Decodable, Equatable, Sendable {
    /// `measuring`, `measured` or `failed`.
    public var status: String
    /// What the measurement is doing, while it runs.
    public var doing: String?
    /// Why it could not be measured, in the engine's words.
    public var error: String?
    public var a: [String]
    public var b: [String]
    public var kind: String?
    /// The clearance meant, mm: least, and most (`nil` when it has none).
    public var meant: [Double?]
    public var legend: [Band]
    /// `seated` or `apart`.
    public var pose: String
    public var map: Bool
    /// `off`, `first`, `second`, or `plane` (a plane a link named).
    public var section: String
    /// `fits`, `tight`, `loose`, `cuts` or `unmeasured`, once measured.
    public var state: String?
    public var reasons: [String]?
    /// Whether any surface of one part comes within the band of the other.
    public var meets: Bool?
    public var least: Least?
    public var interferenceMm3: Double?
    public var pull: Pull?
    public var travel: Travel?
    public var histogram: Histogram?
    /// How many section planes the measurement offers.
    public var sections: Int?
    public var apart: Apart?
    public var measureMs: Double?

    public struct Band: Decodable, Equatable, Sendable, Identifiable {
        /// `cuts`, `tight`, `meant` or `loose`.
        public var key: String
        public var label: String
        public var from: Double?
        public var to: Double?
        public var id: String { key }

        public init(key: String, label: String, from: Double?, to: Double?) {
            self.key = key
            self.label = label
            self.from = from
            self.to = to
        }
    }

    public struct Least: Decodable, Equatable, Sendable {
        public var mm: Double
        public var onA: [Double]
        public var onB: [Double]
    }

    public struct Pull: Decodable, Equatable, Sendable {
        public var direction: [Double]?
        public var frees: Bool
        public var clearMm: Double?
    }

    public struct Travel: Decodable, Equatable, Sendable {
        public var freeMm: Double
        public var limitMm: Double
        public var meantMm: Double?
        /// The solid it meets first, when it meets one.
        public var blockedBy: String?

        public init(freeMm: Double, limitMm: Double, meantMm: Double? = nil, blockedBy: String? = nil) {
            self.freeMm = freeMm
            self.limitMm = limitMm
            self.meantMm = meantMm
            self.blockedBy = blockedBy
        }
    }

    public struct Histogram: Decodable, Equatable, Sendable {
        public var startMm: Double
        public var binMm: Double
        public var areaMm2: [Double]
    }

    public struct Apart: Decodable, Equatable, Sendable {
        public var available: Bool
        public var why: String?
    }

    var surfaceHistogram: Histogram? {
        guard meets != false, let histogram, histogram.areaMm2.contains(where: { $0 > 0 }) else { return nil }
        return histogram
    }

    var hasMeasurements: Bool {
        status == "measured" && (surfaceHistogram != nil || FitWords.travel(self) != nil)
    }

    /// Reads the JSON `fit.report` answers.
    public static func decode(_ data: Data) throws -> FitReport {
        let decoder = JSONDecoder()
        decoder.keyDecodingStrategy = .convertFromSnakeCase
        return try decoder.decode(FitReport.self, from: data)
    }
}

/// What the readout says, in plain words, from the numbers the engine measured.
public enum FitWords {
    /// A freely chosen pair has no declared engineering tolerance.
    static func measurement(_ report: FitReport) -> String {
        guard let least = report.least else { return "No measurement" }
        if least.mm < 0 || (report.interferenceMm3 ?? 0) > 0 { return "Overlap" }
        return "Minimum gap"
    }

    static func agentNote(_ report: FitReport) -> String? {
        guard report.status == "measured" else { return nil }
        var pieces = ["\(side(report.a)) against \(side(report.b)), seated"]
        if let gap = least(report) { pieces.append(gap) }
        if let overlap = interference(report.interferenceMm3) { pieces.append(overlap) }
        if !report.meant.isEmpty || report.state == "unmeasured" { pieces.append(verdict(report.state)) }
        return pieces.joined(separator: " · ")
    }

    /// The verdict: Fits, Too tight, Too loose, Cuts in, or Could not measure.
    public static func verdict(_ state: String?) -> String {
        switch state {
        case "fits": "Fits"
        case "tight": "Too tight"
        case "loose": "Too loose"
        case "cuts": "Cuts in"
        default: "Could not measure"
        }
    }

    /// A length: two decimals, three below a tenth of a millimetre, with a true minus sign.
    public static func mm(_ value: Double) -> String {
        let places = abs(value) < 0.1 ? 3 : 2
        let text = String(format: "%.\(places)f", abs(value))
        let zero = text.allSatisfy { $0 == "0" || $0 == "." }
        return (value < 0 && !zero ? "\u{2212}" : "") + text
    }

    /// The target clearance, with a lower bound when no upper bound is specified.
    public static func range(_ meant: [Double?]) -> String {
        let number = { (v: Double) in (v < 0 ? "\u{2212}" : "") + String(format: "%.2f", abs(v)) }
        guard let lo = meant.first ?? nil else { return "" }
        if meant.count > 1, let hi = meant[1] { return "\(number(lo)) to \(number(hi))" }
        return "≥\(number(lo))"
    }

    /// Minimum measured clearance with the specified tolerance.
    public static func least(_ report: FitReport) -> String? {
        guard let least = report.least else { return nil }
        let target = range(report.meant)
        let measurement = "Minimum gap \(mm(least.mm)) mm"
        return target.isEmpty ? measurement : "\(measurement) · Target \(target) mm"
    }

    /// The volume the parts share, when they share any.
    public static func interference(_ mm3: Double?) -> String? {
        guard let mm3, mm3 > 0 else { return nil }
        let text = mm3 < 10 ? String(format: "%.2f", mm3) : String(format: "%.1f", mm3)
        return "They overlap by \(text) mm³"
    }

    /// How far the part travels along the pull, and what stops it.
    public static func travel(_ report: FitReport) -> String? {
        if report.meets == false { return nil }
        guard report.pull?.direction != nil else {
            return report.apart?.why
        }
        guard let travel = report.travel else { return nil }
        var text: String
        if let blocker = travel.blockedBy {
            text = "It travels \(mm(travel.freeMm)) mm along the pull, then meets \(blocker)."
        } else {
            text = "It travels at least \(mm(travel.limitMm)) mm along the pull without meeting anything."
        }
        if let meant = travel.meantMm {
            text += travel.freeMm >= meant ? " It needs \(mm(meant)) mm." : " It needs \(mm(meant)) mm, so it is short."
        }
        if report.pull?.frees == false {
            text += " It cannot come out this way without cutting in."
        }
        return text
    }

    /// What the readout says while the measurement runs, or why it could not run.
    public static func waiting(_ report: FitReport?) -> String {
        guard let report else { return "Opening the fit…" }
        return (report.doing ?? "Measuring where the parts meet") + "…"
    }

    /// The two sides as the readout names them.
    public static func side(_ globs: [String]) -> String {
        globs.joined(separator: ", ")
    }
}

extension FitReport.Band {
    /// The band's colour on the stage.
    public var swatch: Swatch {
        switch key {
        case "cuts": Palette.clearanceCuts
        case "tight": Palette.clearanceTight
        case "meant": Palette.clearanceMeant
        default: Palette.clearanceLoose
        }
    }

    /// Whether a clearance falls in this band.
    public func holds(_ mm: Double) -> Bool {
        (from.map { mm >= $0 } ?? true) && (to.map { mm < $0 } ?? true)
    }
}
