import Engine
import Foundation

/// Two pictures of a change from the same camera, as the page shows them.
public struct PicturePair: Identifiable, Hashable, Sendable {
    /// What the two pictures share in their names: `1` for `1-before.png`, `side` for
    /// `side-before.webp`.
    public let key: String
    public let before: String?
    public let after: String?
    /// What the pictures show, from `views.json`.
    public let caption: String?

    public init(key: String, before: String?, after: String?, caption: String?) {
        self.key = key
        self.before = before
        self.after = after
        self.caption = caption
    }

    public var id: String { key }
}

/// The before and after pictures of a change, paired.
///
/// `views.json` sets the order and the captions when it names its pictures. The rest of the
/// pictures pair by name, `<key>-before` with `<key>-after`, numbered keys in number order and
/// then the others by name. A change with no pictures listed falls back to the engine's pairs.
public func picturePairs(of change: ChangesList.Change) -> [PicturePair] {
    var byKey: [String: (before: String?, after: String?)] = [:]
    for path in change.pictures ?? [] {
        guard let (key, side) = pictureSide(path) else { continue }
        var pair = byKey[key] ?? (nil, nil)
        if side == "before" { pair.before = path } else { pair.after = path }
        byKey[key] = pair
    }
    if byKey.isEmpty {
        return change.pairs.enumerated()
            .filter { $0.element.before != nil || $0.element.after != nil }
            .sorted { ($0.element.number ?? Int.max, $0.offset) < ($1.element.number ?? Int.max, $1.offset) }
            .map { offset, pair in
                PicturePair(
                    key: pair.label ?? pair.number.map(String.init) ?? String(offset + 1), before: pair.before, after: pair.after,
                    caption: pair.caption)
            }
    }

    var out: [PicturePair] = []
    var placed: Set<String> = []
    for described in describedViews(change.views) {
        let key = described.before.flatMap { pictureSide($0)?.key } ?? described.after.flatMap { pictureSide($0)?.key } ?? described.name
        guard let key, let pair = byKey[key], placed.insert(key).inserted else { continue }
        out.append(PicturePair(key: key, before: pair.before, after: pair.after, caption: described.caption))
    }
    let rest = byKey.keys.filter { !placed.contains($0) }.sorted { a, b in
        switch (Int(a), Int(b)) {
        case let (x?, y?): x < y
        case (_?, nil): true
        case (nil, _?): false
        case (nil, nil): a.localizedStandardCompare(b) == .orderedAscending
        }
    }
    for key in rest {
        let pair = byKey[key]!
        out.append(PicturePair(key: key, before: pair.before, after: pair.after, caption: nil))
    }
    return out
}

/// A picture's key and side: `side-before.webp` is `("side", "before")`.
private func pictureSide(_ path: String) -> (key: String, side: String)? {
    let stem = ((path as NSString).lastPathComponent as NSString).deletingPathExtension
    for side in ["before", "after"] where stem.hasSuffix("-" + side) {
        let key = String(stem.dropLast(side.count + 1))
        return key.isEmpty ? nil : (key, side)
    }
    return nil
}

/// One camera of `views.json`: what it is called, which pictures it drew, what they show.
private struct DescribedView {
    var name: String?
    var before: String?
    var after: String?
    var caption: String?
}

/// The cameras `views.json` lists: either a list, or an object holding one under `views`.
private func describedViews(_ views: JSONValue?) -> [DescribedView] {
    let list: [JSONValue]
    switch views {
    case .array(let values)?: list = values
    case .object(let object)?: list = object["views"]?.array ?? []
    default: list = []
    }
    return list.compactMap { value in
        guard case .object(let view) = value else { return nil }
        let name = view["name"]?.string ?? view["pair"]?.number.map { String(Int($0)) }
        return DescribedView(name: name, before: view["before"]?.string, after: view["after"]?.string, caption: view["caption"]?.string)
    }
}

/// When a change was made, from its ISO 8601 date; a date alone is midnight where the Mac is.
public func changeDate(_ text: String?) -> Date? {
    guard let text else { return nil }
    if let date = try? Date(text, strategy: .iso8601) { return date }
    return try? Date(text, strategy: Date.ISO8601FormatStyle(timeZone: .current).year().month().day())
}

/// Recorded changes newest first; those with no date readable last, in the engine's order.
public func newestFirst(_ changes: [ChangesList.Change]) -> [ChangesList.Change] {
    changes.enumerated().sorted { a, b in
        let left = changeDate(a.element.date) ?? .distantPast
        let right = changeDate(b.element.date) ?? .distantPast
        return left != right ? left > right : a.offset < b.offset
    }.map(\.element)
}

/// The front matter's one-line summary of a change, when it gives one.
public func lede(of change: ChangesList.Change) -> String? {
    change.more?["lede"]?.string ?? change.more?["summary"]?.string
}
