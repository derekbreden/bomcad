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

/// Guides in the sections the reply gives them, in the order each section first appears, each
/// under its folder's readable name.
func shelves(_ guides: [GuidesList.Guide], projectName: String) -> [(title: String, guides: [GuidesList.Guide])] {
    var order: [String] = []
    var bySection: [String: [GuidesList.Guide]] = [:]
    for guide in guides {
        let section = guide.section ?? ""
        if bySection[section] == nil { order.append(section) }
        bySection[section, default: []].append(guide)
    }
    let titles = order.map { $0.isEmpty ? projectName : shelfTitle($0) }
    return zip(order, titles).map { section, title in
        let shared = titles.filter { $0 == title }.count > 1 && !section.isEmpty
        return (shared ? shelfTitle(section, whole: true) : title, bySection[section]!)
    }
}

/// A guide folder as a heading: its own name with `-` and `_` as spaces and a capital first
/// letter ("assembly-manuals" reads "Assembly manuals"); `whole`, every folder of its path, for
/// two folders of the same name.
func shelfTitle(_ folder: String, whole: Bool = false) -> String {
    let names = folder.split(separator: "/").map { name in
        let words = name.replacing(/[-_]+/, with: " ").trimmingCharacters(in: .whitespaces)
        return words.prefix(1).uppercased() + words.dropFirst()
    }
    return whole ? names.joined(separator: " › ") : names.last ?? folder
}

/// Whether `text` holds every word of `query`, ignoring case and accents.
func matches(_ query: String, _ texts: [String?]) -> Bool {
    let words = query.split(whereSeparator: \.isWhitespace)
    guard !words.isEmpty else { return true }
    let haystack = texts.compactMap { $0 }.joined(separator: " ")
    return words.allSatisfy { haystack.range(of: $0, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
}
