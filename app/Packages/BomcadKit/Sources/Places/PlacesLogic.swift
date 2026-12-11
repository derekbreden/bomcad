import Design
import Engine
import Foundation

/// The page a guide view opens at, from its `page` option; 1 when it has none or one that is
/// not a page number.
func page(of view: ViewSpec) -> Int {
    let value: Double? = view.options["page"]?.number ?? view.options["page"]?.string.flatMap(Double.init)
    guard let value, value >= 1, value == value.rounded() else { return 1 }
    return Int(value)
}

/// The options of a guide view showing `page`: page 1 is the default, so it is left out.
func options(_ options: [String: JSONValue], showingPage page: Int) -> [String: JSONValue] {
    var out = options
    out["page"] = page > 1 ? .number(Double(page)) : nil
    return out
}

/// A line of what a project holds: "7 parts, 3 rules and 2 fits, 1 change and 1 guide".
func holdings(_ counts: ProjectInfo.Counts) -> String {
    func count(_ n: Int, _ one: String, _ many: String) -> String? {
        n == 0 ? nil : "\(n) \(n == 1 ? one : many)"
    }
    let parts = [
        count(counts.parts, "part", "parts"),
        count(counts.rules, "rule", "rules"),
        count(counts.fits, "fit", "fits"),
        count(counts.changes, "change", "changes"),
        count(counts.guides, "guide", "guides"),
    ].compactMap { $0 }
    switch parts.count {
    case 0: return "Nothing yet"
    case 1: return parts[0]
    default: return parts.dropLast().joined(separator: ", ") + " and " + parts.last!
    }
}

/// Guides in the sections the reply gives them, in the order each section first appears.
func shelves(_ guides: [GuidesList.Guide], projectName: String) -> [(title: String, guides: [GuidesList.Guide])] {
    var order: [String] = []
    var bySection: [String: [GuidesList.Guide]] = [:]
    for guide in guides {
        let section = guide.section ?? projectName
        if bySection[section] == nil { order.append(section) }
        bySection[section, default: []].append(guide)
    }
    return order.map { ($0, bySection[$0]!) }
}

/// Whether `text` holds every word of `query`, ignoring case and accents.
func matches(_ query: String, _ texts: [String?]) -> Bool {
    let words = query.split(whereSeparator: \.isWhitespace)
    guard !words.isEmpty else { return true }
    let haystack = texts.compactMap { $0 }.joined(separator: " ")
    return words.allSatisfy { haystack.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
}
