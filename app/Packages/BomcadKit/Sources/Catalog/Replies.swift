import Design
import Engine
import Foundation

/// Checks in the order the sidebar lists them: failing first, then those that could not be
/// measured, then those being measured, then passing; otherwise as the engine listed them.
func ordered(_ checks: [ChecksList.Check]) -> [ChecksList.Check] {
    let rank: [CheckState: Int] = [.fail: 0, .unmeasured: 1, .measuring: 2, .pass: 3]
    return checks.enumerated()
        .sorted { (rank[$0.element.state] ?? 1, $0.offset) < (rank[$1.element.state] ?? 1, $1.offset) }
        .map(\.element)
}

/// One row of the Changes place: a model that changed on disk since the engine last looked, or
/// a recorded change.
enum ChangeEntry: Hashable, Identifiable, Sendable {
    case onDisk(ChangesList.ModelOnDisk)
    case recorded(ChangesList.Change)

    var id: String {
        switch self {
        case .onDisk(let model): "disk:" + model.file
        case .recorded(let change): change.id
        }
    }

    var view: ViewSpec {
        switch self {
        case .onDisk(let model): model.shownView
        case .recorded(let change): change.shownView
        }
    }

    /// The words a search looks in.
    var searchable: [String?] {
        switch self {
        case .onDisk(let model): [model.file, model.name]
        case .recorded(let change): [change.title, change.id] + change.parts
        }
    }
}

/// The Changes place's rows: models changed on disk first, the latest of them first, then the
/// recorded changes newest first.
func entries(of list: ChangesList) -> [ChangeEntry] {
    let disk = list.onDisk.enumerated()
        .sorted { ($1.element.modified ?? 0, $0.offset) < ($0.element.modified ?? 0, $1.offset) }
        .map { ChangeEntry.onDisk($0.element) }
    return disk + newestFirst(list.changes).map(ChangeEntry.recorded)
}

/// `view.resolve`, as far as the sidebar reads it: the files behind a view.
struct ResolvedFiles: Decodable, Sendable {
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

/// The `thumb.ready`, `project.changed` and `checks.changed` events.
struct EngineNotice: Decodable, Sendable {
    let event: String
    let project: String?
    let name: String?
    let path: String?
}
