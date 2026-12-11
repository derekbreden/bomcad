import Design
import Engine
import Foundation
import Observation
import SwiftUI

/// What the sidebar of one tab knows: the place chosen, the search, each place's list, and the
/// thumbnails drawn so far.
@MainActor
@Observable
final class CatalogModel {
    let tab: TabModel
    @ObservationIgnored var requests: Requests
    let places: [Place]
    var place: Place
    var query = "" {
        didSet { if SearchQuery(query) != SearchQuery(oldValue) { searchQuery = SearchQuery(query) } }
    }
    private(set) var searchQuery = SearchQuery("")
    /// Names the engine matched for the current search, which covers aliases.
    private(set) var engineMatches: Set<String> = []

    private(set) var parts: Loadable<[PartsList.Section]> = .loading
    private(set) var checks: Loadable<[ChecksList.Check]> = .loading
    private(set) var changes: Loadable<[ChangeEntry]> = .loading
    private(set) var guides: Loadable<[GuidesList.Guide]> = .loading

    /// Thumbnails drawn since the list was read, by item name.
    private(set) var thumbs: [String: String] = [:]
    /// How many times each item's picture was redrawn, so a picture redrawn at the same path is
    /// read again.
    private(set) var thumbVersions: [String: Int] = [:]

    @ObservationIgnored private var wanted: [String] = []
    @ObservationIgnored private var asked: Set<String> = []
    @ObservationIgnored private var inFlight = 0
    @ObservationIgnored private var thumbsUnavailable = false
    @ObservationIgnored private var loaded: Set<Place> = []
    private static let thumbRequestsAtOnce = 3
    /// The long side, in pixels, of the thumbnails asked for.
    static let thumbPixels = 480

    init(tab: TabModel, requests: Requests) {
        self.tab = tab
        self.requests = requests
        places = Place.shown(for: tab.project)
        place = Place.holding(tab.current, among: places) ?? places.first ?? .parts
    }

    /// Reads the chosen place's list, once.
    func loadPlace() async {
        guard !loaded.contains(place) else { return }
        loaded.insert(place)
        await reload(place)
    }

    /// Reads a place's list again, keeping what is shown until the answer comes.
    func reload(_ place: Place) async {
        let project = JSONValue.string(tab.project.project)
        switch place {
        case .parts:
            do {
                let list: PartsList = try await requests.call("parts.list", ["project": project])
                parts = .loaded(list.sections)
            } catch {
                if parts.value == nil { parts = .failed(EngineError(error)) }
            }
        case .checks:
            do {
                let reply: ChecksList = try await requests.call("checks.list", ["project": project])
                checks = .loaded(ordered(reply.checks))
            } catch {
                if checks.value == nil { checks = .failed(EngineError(error)) }
            }
        case .changes:
            do {
                let reply: ChangesList = try await requests.call("changes.list", ["project": project])
                changes = .loaded(entries(of: reply))
            } catch {
                if changes.value == nil { changes = .failed(EngineError(error)) }
            }
        case .guides:
            do {
                let reply: GuidesList = try await requests.call("guides.list", ["project": project])
                guides = .loaded(reply.guides)
            } catch {
                if guides.value == nil { guides = .failed(EngineError(error)) }
            }
        case .cost, .build:
            break
        }
    }

    /// Clears a failure and reads the place again.
    func retry(_ place: Place) async {
        switch place {
        case .parts: parts = .loading
        case .checks: checks = .loading
        case .changes: changes = .loading
        case .guides: guides = .loading
        case .cost, .build: break
        }
        await reload(place)
    }

    /// Asks the engine which parts match the search, after a pause in typing.
    func searchEngine() async {
        let query = searchQuery
        guard !query.isEmpty, place == .parts else {
            engineMatches = []
            return
        }
        try? await Task.sleep(for: .milliseconds(200))
        guard !Task.isCancelled else { return }
        let list = try? await requests.call(
            "parts.list", ["project": .string(tab.project.project), "query": .string(query.words.joined(separator: " "))],
            as: PartsList.self)
        guard !Task.isCancelled, query == searchQuery else { return }
        engineMatches = Set(list?.sections.flatMap { $0.items.map(\.name) } ?? [])
    }

    var shownSections: [ShownSection] {
        filter(parts.value ?? [], by: searchQuery, alsoMatched: engineMatches)
    }

    func thumbPath(for item: Item) -> String? {
        thumbs[item.name] ?? item.thumb
    }

    /// The picture drawn so far of a part or a model file, by its name.
    func thumbPath(forName name: String) -> String? {
        thumbs[name] ?? item(named: name)?.thumb
    }

    /// The title of a part, by its id, once the parts are read.
    func title(ofPart name: String) -> String? {
        item(named: name)?.title
    }

    private func item(named name: String) -> Item? {
        for section in parts.value ?? [] {
            if let item = section.items.first(where: { $0.name == name }) { return item }
        }
        return nil
    }

    /// A tile came on screen: its thumbnail is drawn if it is not yet.
    func want(_ item: Item) {
        guard thumbPath(for: item) == nil else { return }
        want(name: item.name)
    }

    /// A picture of a part or a model file came on screen: it is drawn if it is not yet.
    func want(name: String) {
        guard thumbs[name] == nil, !thumbsUnavailable, !asked.contains(name) else { return }
        wanted.removeAll { $0 == name }
        wanted.append(name)
        pump()
    }

    /// A tile went off screen before its thumbnail was asked for.
    func unwant(_ item: Item) {
        wanted.removeAll { $0 == item.name }
    }

    private func pump() {
        while inFlight < Self.thumbRequestsAtOnce, let name = wanted.popLast() {
            asked.insert(name)
            inFlight += 1
            Task {
                defer {
                    inFlight -= 1
                    pump()
                }
                do {
                    let reply: ThumbReply = try await requests.call(
                        "thumb", ["project": .string(tab.project.project), "name": .string(name), "px": .number(Double(Self.thumbPixels))])
                    thumbs[name] = reply.path
                } catch let error as EngineError where error.code == "unsupported" {
                    thumbsUnavailable = true
                    wanted.removeAll()
                } catch {}
            }
        }
    }

    /// Follows the engine's events for this project until the task is cancelled: pictures as
    /// they are drawn, every list when the folder changes, and the checks and the parts' marks
    /// as the engine measures.
    func follow() async {
        for await event in tab.engine.events() {
            guard Self.followed.contains(event.name),
                let notice = try? event.decode(EngineNotice.self), notice.project == tab.project.project
            else { continue }
            switch event.name {
            case "thumb.ready":
                guard let name = notice.name, let path = notice.path else { continue }
                ImageCache.shared.forget(path)
                thumbs[name] = path
                thumbVersions[name, default: 0] += 1
            case "checks.changed":
                for place in loaded where place == .checks || place == .parts { await reload(place) }
            default:
                asked.removeAll()
                for place in loaded { await reload(place) }
            }
        }
    }

    private static let followed: Set<String> = ["thumb.ready", "project.changed", "checks.changed"]
}

extension CatalogModel {
    /// The view a click on `item` shows.
    func view(for item: Item) -> ViewSpec {
        Catalog.view(for: item, from: tab.current)
    }

    /// Shows a part here, or opens it in a new tab.
    func activate(_ item: Item, _ intent: ClickIntent) {
        open(view(for: item), intent)
    }

    func open(_ view: ViewSpec, _ intent: ClickIntent) {
        switch intent {
        case .show: tab.show(view)
        case .openTab: tab.openTab(view)
        }
    }

    /// A list selection that is the tab's current view. Choosing a row shows it; ⌘-click opens
    /// it in a new tab; a double-click is left to the list's primary action.
    func selection(in place: Place, view: @escaping (String) -> ViewSpec?) -> Binding<String?> {
        Binding(
            get: { selectedName(for: self.tab.current, in: place) },
            set: { name in
                guard let name, let shown = view(name) else { return }
                if let event = NSApp.currentEvent, event.type == .leftMouseDown, event.clickCount >= 2 { return }
                self.open(shown, ClickIntent.current)
            })
    }

    /// Shows the file behind `view` in the Finder.
    func reveal(_ view: ViewSpec) {
        Task {
            do {
                let resolved: ResolvedFiles = try await requests.call(
                    "view.resolve", ["project": .string(tab.project.project), "view": .object(view.object)])
                guard let file = resolved.stage?.scene?.file ?? resolved.stage?.print?.file else {
                    throw EngineError(code: "not_found", message: "This view has no file behind it.")
                }
                NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: file)])
            } catch {
                let alert = NSAlert()
                alert.messageText = "Couldn't find the file"
                alert.informativeText = EngineError(error).description
                alert.runModal()
            }
        }
    }

    /// Shows a file of the project, named from its root, in the Finder.
    func reveal(pathFromRoot path: String) {
        NSWorkspace.shared.activateFileViewerSelecting([URL(fileURLWithPath: tab.project.root).appending(path: path)])
    }
}
