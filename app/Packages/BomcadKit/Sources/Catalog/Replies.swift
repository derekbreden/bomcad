import Design
import Engine
import Foundation

/// `checks.list`.
struct ChecksReply: Decodable, Sendable {
    let checks: [Check]

    struct Check: Decodable, Hashable, Sendable, Identifiable {
        let id: String
        let title: String
        let state: CheckState
        /// What was measured, as the engine words or numbers it.
        let measured: JSONValue?
        let meant: JSONValue?
        let view: ViewSpec?

        var shownView: ViewSpec { view ?? ViewSpec(view: "check", name: id) }
    }
}

/// Checks in the order the sidebar lists them: failing first, then those that could not be
/// measured, then passing; otherwise as the engine listed them.
func ordered(_ checks: [ChecksReply.Check]) -> [ChecksReply.Check] {
    let rank: [CheckState: Int] = [.fail: 0, .unmeasured: 1, .pass: 2]
    return checks.enumerated()
        .sorted { (rank[$0.element.state]!, $0.offset) < (rank[$1.element.state]!, $1.offset) }
        .map(\.element)
}

/// `changes.list`: recorded changes, and models that changed on disk since the app last looked.
struct ChangesReply: Decodable, Sendable {
    let changes: [Change]

    struct Change: Decodable, Hashable, Sendable, Identifiable {
        let id: String
        let title: String
        /// ISO 8601; absent for a model that changed on disk.
        let date: String?
        /// Pictures from the same camera, before and after.
        let before: String?
        let after: String?
        /// `recorded`, or `disk` for a model that changed since the app last looked.
        let kind: String?
        let view: ViewSpec?

        var isJustNow: Bool { kind == "disk" }
        var shownView: ViewSpec { view ?? ViewSpec(view: "change", name: id) }
        var parsedDate: Date? { date.flatMap(parseDate) }
    }
}

/// Changes newest first, with models that just changed on disk before everything.
func ordered(_ changes: [ChangesReply.Change]) -> [ChangesReply.Change] {
    changes.enumerated().sorted { a, b in
        if a.element.isJustNow != b.element.isJustNow { return a.element.isJustNow }
        let left = a.element.parsedDate ?? .distantPast
        let right = b.element.parsedDate ?? .distantPast
        return left != right ? left > right : a.offset < b.offset
    }.map(\.element)
}

private func parseDate(_ text: String) -> Date? {
    if let date = try? Date(text, strategy: .iso8601) { return date }
    return try? Date(text, strategy: Date.ISO8601FormatStyle().year().month().day())
}

/// `guides.list`.
struct GuidesReply: Decodable, Sendable {
    let guides: [Guide]

    struct Guide: Decodable, Hashable, Sendable, Identifiable {
        let name: String
        let title: String
        let pages: Int?
        /// A picture of the first page.
        let cover: String?
        let parts: [String]?

        var id: String { name }
        var shownView: ViewSpec { ViewSpec(view: "guide", name: name) }
    }
}

/// `view.resolve`, as far as the sidebar reads it: the model file behind a view.
struct ResolvedView: Decodable, Sendable {
    let stage: Stage?

    struct Stage: Decodable, Sendable {
        let scene: Scene?
        let print: Print?
    }

    struct Scene: Decodable, Sendable {
        let file: String
    }

    struct Print: Decodable, Sendable {
        let file: String
    }
}

/// `thumb`.
struct ThumbReply: Decodable, Sendable {
    let path: String
}

/// The `thumb.ready` and `project.changed` events.
struct EngineNotice: Decodable, Sendable {
    let event: String
    let project: String?
    let name: String?
    let path: String?
}

extension JSONValue {
    /// The value as one line of text: numbers with up to three decimals.
    var displayText: String? {
        switch self {
        case .string(let text): text
        case .number(let number): number.formatted(.number.precision(.fractionLength(0...3)))
        case .bool(let flag): flag ? "Yes" : "No"
        case .array(let values): values.compactMap(\.displayText).joined(separator: ", ")
        case .null, .object: nil
        }
    }
}
