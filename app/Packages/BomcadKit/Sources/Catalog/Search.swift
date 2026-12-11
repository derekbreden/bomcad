import Engine
import Foundation

/// What a search typed into the sidebar matches.
struct SearchQuery: Equatable, Sendable {
    let words: [String]

    init(_ text: String) {
        words = text.split(whereSeparator: \.isWhitespace).map(String.init)
    }

    var isEmpty: Bool { words.isEmpty }

    /// True when every word appears in one of `fields`, ignoring case and accents.
    func matches(_ fields: [String?]) -> Bool {
        words.allSatisfy { word in
            fields.contains { $0?.range(of: word, options: [.caseInsensitive, .diacriticInsensitive]) != nil }
        }
    }

    func matches(_ item: Item) -> Bool {
        matches([item.title, item.name, item.subtitle])
    }
}

/// The sections to show for `query`: every item that matches it or that the engine matched
/// (`alsoMatched`, which covers aliases), in the order of `sections`, leaving out sections with
/// nothing left.
func filter(_ sections: [PartsList.Section], by query: SearchQuery, alsoMatched: Set<String> = []) -> [ShownSection] {
    sections.compactMap { section in
        let items = query.isEmpty ? section.items : section.items.filter { query.matches($0) || alsoMatched.contains($0.name) }
        return items.isEmpty ? nil : ShownSection(title: section.title, items: items)
    }
}

/// A section as the sidebar shows it.
struct ShownSection: Hashable, Identifiable, Sendable {
    let title: String
    let items: [Item]
    var id: String { title }
}
