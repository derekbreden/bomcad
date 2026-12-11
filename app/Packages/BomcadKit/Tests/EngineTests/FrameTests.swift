import Engine
import Foundation
import Testing

private let engine = try! Engine(cacheDirectory: FileManager.default.temporaryDirectory.appending(path: "bomcad-frame-tests"))
private let project = ProjectInfo(project: "p1", id: "bench", name: "Bench", root: "/work/bench", places: ["parts"])

private func part(_ name: String, _ view: String = "3d", _ options: [String: JSONValue] = [:]) -> ViewSpec {
    ViewSpec(view: view, name: name, options: options)
}

// MARK: Tab history

@MainActor
@Suite struct TabHistory {
    @Test func showingSomethingElseCanBeWalkedBackAndForward() {
        let tab = TabModel(engine: engine, project: project, view: part("motor"))
        tab.show(part("cover"))
        tab.show(part("cover", "print"))
        #expect(tab.canGoBack && !tab.canGoForward)

        tab.goBack()
        #expect(tab.current == part("cover"))
        tab.goBack()
        #expect(tab.current == part("motor"))
        #expect(!tab.canGoBack && tab.canGoForward)

        tab.goForward()
        #expect(tab.current == part("cover"))
    }

    @Test func showingSomethingNewDropsTheWayForward() {
        let tab = TabModel(engine: engine, project: project, view: part("motor"))
        tab.show(part("cover"))
        tab.goBack()
        tab.show(part("screw"))
        #expect(!tab.canGoForward)
        tab.goBack()
        #expect(tab.current == part("motor"))
    }

    @Test func theSameThingWithOtherOptionsReplacesTheViewWithoutAStep() {
        let tab = TabModel(engine: engine, project: project, view: part("motor"))
        tab.show(part("motor", "3d", ["view": .string("top")]))
        #expect(!tab.canGoBack)
        #expect(tab.current.options["view"] == .string("top"))

        tab.update(options: ["cam": .array([.number(1), .number(0), .number(0)])])
        #expect(!tab.canGoBack)
        #expect(tab.current.options["view"] == nil)
    }

    @Test func historySurvivesARelaunch() throws {
        let tab = TabModel(engine: engine, project: project, view: part("motor"))
        tab.show(part("cover"))
        tab.show(part("screw"))
        tab.goBack()
        let saved = try JSONDecoder().decode(TabModel.History.self, from: JSONEncoder().encode(tab.history))

        let restored = TabModel(engine: engine, project: project, view: tab.current)
        restored.restore(saved)
        #expect(restored.history == tab.history)
        restored.goBack()
        #expect(restored.current == part("motor"))
        restored.goForward()
        restored.goForward()
        #expect(restored.current == part("screw"))
    }

    @Test func copyLinkUsesTheStageStateWhenThereIsOne() {
        let tab = TabModel(engine: engine, project: project, view: part("motor"))
        #expect(tab.viewAsItStands == part("motor"))
        tab.stageState = { part("motor", "3d", ["distance": .number(250)]) }
        var copied: ViewSpec?
        tab.onCopyLink = { copied = $0 }
        tab.copyLink(tab.viewAsItStands)
        #expect(copied?.options["distance"] == .number(250))
    }
}

// MARK: Same thing

@Suite struct SameThing {
    @Test func viewAndNameDecideWhetherTwoViewsShowTheSameThing() {
        #expect(part("motor").showsSameThing(as: part("motor", "3d", ["cam": .array([.number(1)])])))
        #expect(!part("motor").showsSameThing(as: part("motor", "print")))
        #expect(!part("motor").showsSameThing(as: part("cover")))
        #expect(ViewSpec(view: "check").showsSameThing(as: ViewSpec(view: "check")))
        #expect(!ViewSpec(view: "check").showsSameThing(as: ViewSpec(view: "check", name: "wall")))
    }

    @Test func aLinkBringsForwardTheTabThatShowsTheSameThing() {
        let tabs = [(tab: 1, view: part("motor")), (tab: 2, view: part("cover", "print")), (tab: 3, view: part("cover"))]
        #expect(LinkRouting.tab(showing: part("cover", "3d", ["view": .string("top")]), among: tabs) == 3)
        #expect(LinkRouting.tab(showing: part("cover", "fit"), among: tabs) == nil)
    }

    @Test func aTabShowsALinkWithoutItsProjectKeys() {
        let view = part("motor", "3d", ["in": .string("/work/bench"), "project": .string("bench"), "layer": .number(3)])
        #expect(LinkRouting.viewInProject(view) == part("motor", "3d", ["layer": .number(3)]))
    }
}

// MARK: Which project a link opens in

@Suite struct LinkDestinations {
    private let grants = BookmarkStore(grants: [
        FolderGrant(path: "/work", bookmark: Data([1]), name: "work", lastOpened: .distantPast),
        FolderGrant(path: "/other/rig", bookmark: Data([2]), name: "rig", projectID: "rig", lastOpened: .distantPast),
    ])
    private let open = [OpenProjectRef(root: "/work/bench", id: "bench")]

    private func destination(_ options: [String: JSONValue], frontmost: String? = "/work/bench") -> LinkDestination {
        LinkRouting.destination(for: part("motor", "3d", options), open: open, grants: grants, frontmost: frontmost)
    }

    @Test func aFolderAlreadyOpenIsUsed() {
        #expect(destination(["in": .string("/work/bench/")]) == .openProject(root: "/work/bench"))
    }

    @Test func aFolderInsideAGrantedFolderOpensWithoutAsking() {
        #expect(destination(["in": .string("/work/lamp")]) == .folder(root: "/work/lamp", grant: "/work"))
        #expect(destination(["in": .string("/work/a/../lamp")]) == .folder(root: "/work/lamp", grant: "/work"))
    }

    @Test func aFolderOutsideEveryGrantAsksThePerson() {
        #expect(destination(["in": .string("/elsewhere/lamp")]) == .chooseFolder(suggested: "/elsewhere/lamp"))
        #expect(destination(["in": .string("/workshop")]) == .chooseFolder(suggested: "/workshop"))
    }

    @Test func aProjectIdFindsAnOpenOrRecentProject() {
        #expect(destination(["project": .string("bench")]) == .openProject(root: "/work/bench"))
        #expect(destination(["project": .string("rig")]) == .folder(root: "/other/rig", grant: "/other/rig"))
        #expect(destination(["in": .string("/gone/rig"), "project": .string("rig")]) == .folder(root: "/other/rig", grant: "/other/rig"))
        #expect(destination(["project": .string("nobody")]) == .chooseFolder(suggested: nil))
    }

    @Test func aLinkWithNoProjectAppliesToTheFrontmostWindow() {
        #expect(destination([:]) == .openProject(root: "/work/bench"))
        #expect(destination([:], frontmost: nil) == .chooseFolder(suggested: nil))
    }

    @Test func aRelativeFolderIsNotTrusted() {
        #expect(destination(["in": .string("work/lamp")], frontmost: nil) == .chooseFolder(suggested: nil))
    }
}

// MARK: Granted folders

@Suite struct Bookmarks {
    @Test func containmentIsByWholeFolderNames() {
        #expect(FolderPath.contains("/work", "/work"))
        #expect(FolderPath.contains("/work/", "/work/bench"))
        #expect(!FolderPath.contains("/work", "/workshop"))
        #expect(!FolderPath.contains("/work/bench", "/work"))
        #expect(!FolderPath.contains("/work", "/work/../etc"))
        #expect(FolderPath.contains("/", "/anything"))
    }

    @Test func theInnermostGrantCoversAPath() {
        var store = BookmarkStore()
        store.record(path: "/work", bookmark: Data([1]), name: "work", at: Date(timeIntervalSince1970: 1))
        store.record(path: "/work/bench", bookmark: Data([2]), name: "bench", at: Date(timeIntervalSince1970: 2))
        #expect(store.grant(covering: "/work/bench/cad")?.path == "/work/bench")
        #expect(store.grant(covering: "/work/lamp")?.path == "/work")
        #expect(store.grant(covering: "/home") == nil)
    }

    @Test func recentIsNewestFirstAndOpeningAgainMovesAFolderUp() {
        var store = BookmarkStore()
        for (index, name) in ["a", "b", "c"].enumerated() {
            store.record(path: "/p/\(name)", bookmark: Data([UInt8(index)]), name: name, at: Date(timeIntervalSince1970: Double(index)))
        }
        #expect(store.recent.map(\.name) == ["c", "b", "a"])
        store.touch(path: "/p/a", at: Date(timeIntervalSince1970: 10))
        #expect(store.recent.map(\.name) == ["a", "c", "b"])
        store.record(path: "/p/b/", bookmark: Data([9]), name: "b", at: Date(timeIntervalSince1970: 11))
        #expect(store.grants.count == 3)
        #expect(store.recent.first?.bookmark == Data([9]))
    }

    @Test func openRecentListsTenAndTheStoreKeepsFifty() {
        var store = BookmarkStore()
        for index in 0..<60 {
            store.record(path: "/p/\(index)", bookmark: Data(), name: "\(index)", at: Date(timeIntervalSince1970: Double(index)))
        }
        #expect(store.recent.count == BookmarkStore.recentLimit)
        #expect(store.grants.count == BookmarkStore.keptLimit)
        #expect(store.grant(for: "/p/0") == nil)
        #expect(store.recent.first?.name == "59")
    }

    @Test func aStaleBookmarkIsReplacedAndTheProjectIdKept() {
        var store = BookmarkStore()
        store.record(path: "/work", bookmark: Data([1]), name: "work")
        store.note(projectID: "bench", for: "/work")
        store.refresh(path: "/work", bookmark: Data([2]))
        store.record(path: "/work", bookmark: Data([3]), name: "work")
        #expect(store.grant(for: "/work")?.bookmark == Data([3]))
        #expect(store.grant(forProjectID: "bench")?.path == "/work")
    }

    @Test func forgettingAFolderMakesLinksIntoItAskAgain() throws {
        var store = BookmarkStore()
        store.record(path: "/work", bookmark: Data([1]), name: "work")
        store.forget(path: "/work/")
        #expect(store.grant(covering: "/work/bench") == nil)
        let again = try JSONDecoder().decode(BookmarkStore.self, from: JSONEncoder().encode(store))
        #expect(again == store)
    }
}

// MARK: Fixtures

/// The repository's `crates` folder, found from this file.
private let crates = URL(fileURLWithPath: #filePath)
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
    .appending(path: "crates")

/// A fixture's `result`, whether the file holds a whole reply or just the result.
private func result(of data: Data) throws -> Data {
    let object = try JSONSerialization.jsonObject(with: data)
    if let reply = object as? [String: Any], reply["ok"] as? Bool == true, let result = reply["result"] {
        return try JSONSerialization.data(withJSONObject: result)
    }
    return data
}

private func decode(op: String, _ data: Data) throws {
    let decoder = JSONDecoder()
    switch op {
    case "project.open": _ = try decoder.decode(ProjectInfo.self, from: data)
    case "parts.list": _ = try decoder.decode(PartsList.self, from: data)
    case "part.details": _ = try decoder.decode(PartDetails.self, from: data)
    case "link.parse": _ = try decoder.decode(ParsedLink.self, from: data)
    case "link.format": _ = try decoder.decode(FormattedLink.self, from: data)
    case "view.resolve": _ = try decoder.decode(ResolvedView.self, from: data)
    case "project.sample": _ = try decoder.decode(SampleProject.self, from: data)
    case "project.refresh": _ = try decoder.decode(RefreshResult.self, from: data)
    case "thumb": _ = try decoder.decode(Thumb.self, from: data)
    default: _ = try decoder.decode(JSONValue.self, from: data)
    }
}

@Suite struct Fixtures {
    static let serviceFixtures: [URL] = {
        let folder = crates.appending(path: "service/fixtures")
        let files = (try? FileManager.default.contentsOfDirectory(at: folder, includingPropertiesForKeys: nil)) ?? []
        return files.filter { $0.pathExtension == "json" }.sorted { $0.path < $1.path }
    }()

    @Test(arguments: serviceFixtures)
    func everyServiceFixtureDecodes(_ file: URL) throws {
        let op = file.deletingPathExtension().lastPathComponent
        let data = try Data(contentsOf: file)
        if let replies = try JSONSerialization.jsonObject(with: data) as? [Any] {
            for reply in replies { try decode(op: op, result(of: JSONSerialization.data(withJSONObject: reply))) }
        } else {
            try decode(op: op, result(of: data))
        }
    }

    @Test func everyLinkFixtureViewDecodesAndKeepsItsKeys() throws {
        let file = crates.appending(path: "link/fixtures/links.json")
        guard let data = try? Data(contentsOf: file) else { return }
        let cases = try #require(JSONSerialization.jsonObject(with: data) as? [[String: Any]])
        for entry in cases {
            let object = try #require(entry["view"] as? [String: Any])
            let view = try JSONDecoder().decode(ViewSpec.self, from: JSONSerialization.data(withJSONObject: object))
            #expect(Set(view.object.keys) == Set(object.keys))
            let again = try JSONDecoder().decode(ViewSpec.self, from: JSONEncoder().encode(view))
            #expect(again == view)
        }
    }
}
