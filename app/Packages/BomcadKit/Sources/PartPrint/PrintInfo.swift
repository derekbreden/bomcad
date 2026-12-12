import Design
import Foundation

/// What a print stage says about its plate (`{"do": "summary"}`): the slicer's summary, the
/// legend and the ramps the toolpaths are coloured by, and the playback speeds.
struct PrintInfo: Decodable, Hashable, Sendable {
    let file: String
    var recording: Bool { summary.secondsSource == "recording" || file.hasSuffix(".json.gz") }
    let plate: Int
    let summary: Summary
    /// The slice is not of its part's model as it is now; `nil` when that could not be told.
    let stale: Bool?
    /// What the engine says of the slice: its verdict, the evidence, and what to do next.
    let slice: Slice?
    var needsReslice: Bool { !recording && (slice?.state == "stale" || stale == true) }
    /// How long playback runs, seconds: where the last move ends.
    let seconds: Double
    let layers: Int
    let legend: [LegendEntry]
    let ramps: Ramps
    let filaments: [Filament]
    /// The plate's default speed and those offered, in seconds of printing per second.
    let speed: Double
    let speeds: [Double]
    /// When each layer starts, seconds.
    let layerStarts: [Double]

    enum CodingKeys: String, CodingKey {
        case file, plate, summary, stale, slice, seconds, layers, legend, ramps, filaments, speed, speeds
        case layerStarts = "layer_starts"
    }

    /// The layer printing `seconds` into the print: 0 before the first starts.
    func layer(at seconds: Double) -> Int {
        var (low, high) = (0, layerStarts.count)
        while low < high {
            let mid = (low + high) / 2
            if layerStarts[mid] <= seconds { low = mid + 1 } else { high = mid }
        }
        return low
    }

    /// When layer `n` is finished, seconds.
    func end(ofLayer n: Int) -> Double {
        n < layerStarts.count ? layerStarts[max(n, 0)] : seconds
    }

    /// Whether a slice is of its model as it is now (`print.summary`'s `slice`).
    struct Slice: Decodable, Hashable, Sendable {
        /// `current`, `stale` or `unknown`.
        let state: String
        /// The verdict in a few words: "Matches the current model".
        let verdict: String?
        /// The evidence, in a sentence.
        let said: String
        /// What to do about a stale slice.
        let next: String?

        init(state: String, verdict: String? = nil, said: String, next: String? = nil) {
            self.state = state
            self.verdict = verdict
            self.said = said
            self.next = next
        }

        /// The verdict a person reads: the engine's, else one from the state alone.
        var shownVerdict: String {
            if let verdict, !verdict.isEmpty { return verdict }
            switch state {
            case "current": return "Matches the current model"
            case "stale": return "Older than the model: slice again"
            default: return "Could not be compared"
            }
        }
    }

    struct Summary: Decodable, Hashable, Sendable {
        let plates: Int
        let secondsSource: String?
        let layers: Int
        /// The total the slicer states, seconds.
        let seconds: Double
        let grams: Double
        let printer: String?
        let nozzle: Double?
        let timeDisagreement: TimeDisagreement?

        enum CodingKeys: String, CodingKey {
            case plates, layers, seconds, grams, printer, nozzle
            case secondsSource = "seconds_source"
            case timeDisagreement = "time_disagreement"
        }
    }

    struct TimeDisagreement: Decodable, Hashable, Sendable {
        let statedSeconds: Double
        let toolpathSeconds: Double

        enum CodingKeys: String, CodingKey {
            case statedSeconds = "stated_seconds"
            case toolpathSeconds = "toolpath_seconds"
        }
    }

    struct LegendEntry: Decodable, Hashable, Sendable, Identifiable {
        let group: String
        let title: String
        let color: String
        let seconds: Double
        let grams: Double

        var id: String { group }
    }

    struct Ramp: Decodable, Hashable, Sendable {
        let colors: [String]
        let low: Double
        let high: Double
    }

    struct Ramps: Decodable, Hashable, Sendable {
        let height: Ramp
        let speed: Ramp
    }

    struct Filament: Decodable, Hashable, Sendable, Identifiable {
        let tool: Int
        let material: String?
        let grams: Double
        let color: String

        var id: Int { tool }
    }
}

/// A `#RRGGBB` colour the engine names, as a swatch.
func swatch(_ hex: String) -> Swatch {
    Swatch(hex: UInt32(hex.trimmingCharacters(in: CharacterSet(charactersIn: "#")), radix: 16) ?? 0)
}

/// How times, filament and speeds read in the Print view.
enum PrintFormat {
    /// The engine's words as a sentence: a capital first letter and a closing full stop.
    static func sentence(_ text: String) -> String {
        let trimmed = text.trimmingCharacters(in: .whitespaces)
        guard let first = trimmed.first else { return trimmed }
        let capital = first.uppercased() + trimmed.dropFirst()
        return capital.hasSuffix(".") ? capital : capital + "."
    }

    /// A moment on the timeline: `12:07`, or `4:12:07` from an hour on.
    static func clock(_ seconds: Double) -> String {
        let total = max(0, Int(seconds.rounded(.down)))
        let (h, m, s) = (total / 3600, total / 60 % 60, total % 60)
        return h > 0 ? String(format: "%d:%02d:%02d", h, m, s) : String(format: "%d:%02d", m, s)
    }

    /// How long something takes, as Details writes a print's time: `45 s`, `12 min`, `3 h 5 min`,
    /// `35 h 6 min`.
    static func duration(_ seconds: Double) -> String {
        let total = max(0, Int(seconds.rounded()))
        if total < 60 { return "\(total) s" }
        let minutes = (total + 30) / 60
        if minutes < 60 { return "\(minutes) min" }
        let (h, m) = (minutes / 60, minutes % 60)
        return m == 0 ? "\(h) h" : "\(h) h \(m) min"
    }

    /// A weight of filament: `3.4 g`, `412 g`, `1.24 kg`.
    static func grams(_ grams: Double) -> String {
        if grams >= 1000 { return String(format: "%.2f kg", grams / 1000) }
        if grams < 10 { return String(format: "%.1f g", grams) }
        return "\(Int(grams.rounded())) g"
    }

    /// One filament: its material and weight, as `PLA · 412 g`.
    static func filament(material: String?, grams: Double) -> String {
        [material, self.grams(grams)].compactMap { $0 }.joined(separator: " · ")
    }

    /// A playback speed in seconds of printing per second: `60×`.
    static func speed(_ speed: Double) -> String {
        speed.rounded() == speed ? "\(Int(speed))×" : String(format: "%.1f×", speed)
    }

    /// A count with thousands grouped: `1,090`.
    static func count(_ n: Int) -> String {
        n.formatted(.number.grouping(.automatic))
    }

    /// The one line a print whose stated time and moves disagree shows.
    static func disagreement(_ d: PrintInfo.TimeDisagreement) -> String {
        "The file says \(duration(d.statedSeconds)); its moves take \(duration(d.toolpathSeconds))."
    }
}
