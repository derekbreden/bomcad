import Design
import Engine
import Foundation
import Testing

@testable import Catalog

private func decode<T: Decodable>(_ json: String, as type: T.Type = T.self) throws -> T {
    try JSONDecoder().decode(T.self, from: Data(json.utf8))
}

private func project(places: [String]) throws -> ProjectInfo {
    let places = places.map { "\"\($0)\"" }.joined(separator: ",")
    return try decode(#"{"project":"p1","id":"x","name":"X","root":"/x","places":[\#(places)],"problems":[]}"#)
}

private let partsJSON = #"""
{"sections": [
  {"title": "Assemblies", "items": [
    {"name": "A-1", "title": "Bench valve module", "kind": "assembly", "views": ["3d"]}]},
  {"title": "Made", "items": [
    {"name": "M-2", "title": "Manifold block", "subtitle": "M-2", "kind": "made", "views": ["3d", "print"]},
    {"name": "M-3", "title": "Valve spool", "subtitle": "M-3", "kind": "made", "views": ["3d"]},
    {"name": "cad/bracket", "title": "Bracket", "subtitle": "cad/bracket", "kind": "file", "views": ["3d"]}]},
  {"title": "Bought", "items": [
    {"name": "B-4", "title": "O-ring, FKM, dash 012", "kind": "bought", "views": ["3d"]}]}
]}
"""#

private func names(_ sections: [ShownSection]) -> [[String]] {
    sections.map { $0.items.map(\.name) }
}

// MARK: Search

@Test func anEmptySearchShowsEverySection() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    let shown = filter(list.sections, by: SearchQuery("  "))
    #expect(shown.map(\.title) == ["Assemblies", "Made", "Bought"])
    #expect(names(shown) == [["A-1"], ["M-2", "M-3", "cad/bracket"], ["B-4"]])
}

@Test func searchMatchesTitlesIgnoringCaseAndLeavesOutEmptySections() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    let shown = filter(list.sections, by: SearchQuery("VALVE"))
    #expect(shown.map(\.title) == ["Assemblies", "Made"])
    #expect(names(shown) == [["A-1"], ["M-3"]])
}

@Test func searchMatchesIdsAndPaths() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    #expect(names(filter(list.sections, by: SearchQuery("m-2"))) == [["M-2"]])
    #expect(names(filter(list.sections, by: SearchQuery("cad/"))) == [["cad/bracket"]])
}

@Test func everyWordOfASearchMustMatch() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    #expect(names(filter(list.sections, by: SearchQuery("valve spool"))) == [["M-3"]])
    #expect(filter(list.sections, by: SearchQuery("valve bracket")).isEmpty)
}

@Test func searchIgnoresAccents() throws {
    #expect(SearchQuery("cafe").matches(["Café table"]))
}

@Test func partsTheEngineMatchedByAliasAreShownInTheirSection() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    let shown = filter(list.sections, by: SearchQuery("manifold-alias"), alsoMatched: ["M-2"])
    #expect(shown.map(\.title) == ["Made"])
    #expect(names(shown) == [["M-2"]])
}

// MARK: Places

@Test func onlyThePlacesTheProjectListsAreShownInItsOrder() throws {
    #expect(Place.shown(for: try project(places: ["parts", "guides", "checks"])) == [.parts, .guides, .checks])
    #expect(Place.shown(for: try project(places: [])) == [])
}

@Test func placesThisAppDoesNotKnowAreLeftOut() throws {
    #expect(Place.shown(for: try project(places: ["parts", "weather", "parts", "cost"])) == [.parts, .cost])
}

@Test func projectDestinationsStayWithinTheProject() throws {
    let list = try project(places: ["parts", "erp", "build", "books", "checks", "guides"])
    #expect(Place.shown(for: list) == [.parts, .build, .checks, .guides])
}

@Test func theChosenPlaceIsTheOneHoldingTheCurrentView() {
    let places: [Place] = [.parts, .checks, .changes]
    #expect(Place.holding(ViewSpec(view: "print", name: "M-2"), among: places) == .parts)
    #expect(Place.holding(ViewSpec(view: "check", name: "fit-1"), among: places) == .checks)
    #expect(Place.holding(ViewSpec(view: "guide", name: "a.pdf"), among: places) == nil)
}

// MARK: Selection

@Test func aPartIsSelectedWhenTheTabShowsItInAnyMode() {
    #expect(selectedName(for: ViewSpec(view: "3d", name: "M-2"), in: .parts) == "M-2")
    #expect(selectedName(for: ViewSpec(view: "print", name: "M-2", options: ["layer": .number(4)]), in: .parts) == "M-2")
    #expect(selectedName(for: ViewSpec(view: "fit", name: "spool-in-bore"), in: .parts) == nil)
    #expect(selectedName(for: ViewSpec(view: "check", name: "M-2"), in: .parts) == nil)
}

@Test func aCheckChangeOrGuideIsSelectedOnlyInItsOwnPlace() {
    #expect(selectedName(for: ViewSpec(view: "check", name: "c1"), in: .checks) == "c1")
    #expect(selectedName(for: ViewSpec(view: "check", name: "c1"), in: .changes) == nil)
    #expect(selectedName(for: ViewSpec(view: "change", name: "x"), in: .changes) == "x")
    #expect(selectedName(for: ViewSpec(view: "guide", name: "docs/a.pdf"), in: .guides) == "docs/a.pdf")
    #expect(selectedName(for: ViewSpec(view: "cost"), in: .cost) == nil)
}

@Test func clickingAPartKeepsPrintModeWhenThePartHasAPrint() throws {
    let list = try decode(partsJSON, as: PartsList.self)
    let manifold = list.sections[1].items[0]
    let spool = list.sections[1].items[1]
    let printing = ViewSpec(view: "print", name: "X", options: ["layer": .number(12)])
    #expect(view(for: manifold, from: printing) == ViewSpec(view: "print", name: "M-2"))
    #expect(view(for: spool, from: printing) == ViewSpec(view: "3d", name: "M-3"))
    #expect(view(for: spool, from: ViewSpec(view: "3d", name: "X", options: ["cam": .array([.number(1)])])) == ViewSpec(view: "3d", name: "M-3"))
}

@Test func aPartWithout3DOpensInItsFirstView() throws {
    let item = try decode(#"{"name":"p","title":"p","kind":"file","views":["print"]}"#, as: Item.self)
    #expect(view(for: item, from: ViewSpec(view: "parts")) == ViewSpec(view: "print", name: "p"))
}

@Test func catalogOnlyPartsHaveTheirOwnAddressEvenFromPrint() throws {
    let item = try decode(#"{"name":"PM-0005","title":"Screw","kind":"bought","views":[]}"#, as: Item.self)
    let record = ViewSpec(view: "parts", name: "PM-0005")
    #expect(item.defaultView == record)
    #expect(view(for: item, from: ViewSpec(view: "print", name: "p")) == record)
    #expect(selectedName(for: record, in: .parts) == item.name)
}

@Test func partFitsKeepTheirSelectionWithoutSelectingAnUnrelatedNamedFit() {
    let fit = ViewSpec(view: "fit", name: "PM-0003")
    #expect(selectedName(for: fit, in: .parts, partIDs: ["PM-0003"]) == "PM-0003")
    #expect(selectedName(for: fit, in: .parts, partIDs: ["PM-0001"]) == nil)
}

@Test func everyDestinationOpensTheCorrectOverviewAndBrowsesItsDetails() {
    let places = Place.allCases
    for (place, mode) in [(Place.parts, "parts"), (.checks, "check"), (.guides, "guide"), (.changes, "change")] {
        #expect(place.overview == ViewSpec(view: mode))
        #expect(Place.holding(place.overview, among: places) == place)
        #expect(Place.browser(for: place.overview, among: places) == .parts)
        #expect(Place.browser(for: ViewSpec(view: mode, name: "entry"), among: places) == place)
    }
    #expect(Place.browser(for: Place.guides.overview, among: [.guides]) == .guides)
}

// MARK: Grid keys

@Test func arrowKeysWalkAGridOfSections() {
    // Sections of 1, 5 and 2 tiles, two across:
    //   0
    //   1 2 / 3 4 / 5
    //   6 7
    let sizes = [1, 5, 2]
    #expect(move(.right, from: 0, sectionSizes: sizes, columns: 2) == 1)
    #expect(move(.left, from: 1, sectionSizes: sizes, columns: 2) == 0)
    #expect(move(.down, from: 0, sectionSizes: sizes, columns: 2) == 1)
    #expect(move(.down, from: 2, sectionSizes: sizes, columns: 2) == 4)
    #expect(move(.down, from: 4, sectionSizes: sizes, columns: 2) == 5)
    #expect(move(.down, from: 5, sectionSizes: sizes, columns: 2) == 6)
    #expect(move(.up, from: 7, sectionSizes: sizes, columns: 2) == 5)
    #expect(move(.up, from: 1, sectionSizes: sizes, columns: 2) == 0)
    #expect(move(.up, from: 0, sectionSizes: sizes, columns: 2) == nil)
    #expect(move(.right, from: 7, sectionSizes: sizes, columns: 2) == nil)
}

// MARK: Checks and changes

@Test func checksListFailingFirstThenUnmeasuredThenMeasuring() throws {
    let reply = try decode(#"""
    {"checks": [
      {"id": "a", "kind": "rule", "title": "A", "state": "pass", "measured": "0.2 mm"},
      {"id": "b", "kind": "rule", "title": "B", "state": "unmeasured"},
      {"id": "c", "kind": "fit", "title": "C", "state": "fail", "measured": -0.4, "meant": [0.1, 0.3], "view": {"view": "fit", "name": "c"}},
      {"id": "m", "kind": "rule", "title": "M", "state": "measuring"},
      {"id": "d", "kind": "rule", "title": "D", "state": "pass"},
      {"id": "e", "kind": "rule", "title": "E", "state": "fail"},
      {"id": "f", "kind": "rule", "title": "F", "state": "weighing"}
    ]}
    """#, as: ChecksList.self)
    #expect(ordered(reply.checks).map(\.id) == ["c", "e", "b", "f", "m", "a", "d"])
    #expect(reply.checks[2].measured?.lineText == "-0.4")
    #expect(reply.checks[3].state == .measuring)
    #expect(reply.checks[6].state == .unmeasured, "a state this app does not know is never a pass")
    #expect(reply.checks[2].shownView == ViewSpec(view: "check", name: "c"))
}

@Test func theChecksFixtureDecodes() throws {
    let data = try Data(contentsOf: fixture("checks.list"))
    let reply = try JSONDecoder().decode(Envelope<ChecksList>.self, from: data).result
    #expect(!reply.checks.isEmpty)
}

@Test func changesListModelsChangedOnDiskFirstThenRecordedNewestFirst() throws {
    let reply = try decode(#"""
    {"changes": [
      {"id": "old", "title": "Old", "date": "2026-12-01T09:00:00-06:00", "parts": [], "pairs": []},
      {"id": "new", "title": "New", "date": "2026-12-09T15:30:00-06:00", "parts": ["M-2"],
       "pairs": [{"number": 1, "before": "/c/1-before.png", "after": "/c/1-after.png"}],
       "pictures": ["/c/1-after.png", "/c/1-before.png"]},
      {"id": "day", "title": "Day", "date": "2026-12-05", "parts": [], "pairs": []}
    ],
    "on_disk": [
      {"file": "cad/cover.step", "name": "M-6", "modified": 100},
      {"file": "cad/base.stl", "name": null, "modified": 200}
    ]}
    """#, as: ChangesList.self)
    #expect(entries(of: reply).map(\.id) == ["disk:cad/base.stl", "disk:cad/cover.step", "new", "day", "old"])
    #expect(entries(of: reply)[0].view == ViewSpec(view: "3d", name: "cad/base.stl"))
    guard case .recorded(let change) = entries(of: reply)[2] else {
        Issue.record("the third row is not a recorded change")
        return
    }
    let pair = picturePairs(of: change).first
    #expect(pair?.before == "/c/1-before.png")
    #expect(pair?.after == "/c/1-after.png")
}

@Test func theChangesFixtureDecodes() throws {
    let data = try Data(contentsOf: fixture("changes.list"))
    let reply = try JSONDecoder().decode(Envelope<ChangesList>.self, from: data).result
    #expect(entries(of: reply).count == reply.changes.count + reply.onDisk.count)
}

@Test func guidesDecodeAndOpenTheirDocument() throws {
    let reply = try decode(
        #"{"guides": [{"name": "docs/a.pdf", "title": "Assembly", "pages": 12, "section": "docs", "parts": ["A-1"], "path": "/p/docs/a.pdf"}]}"#,
        as: GuidesList.self)
    #expect(reply.guides[0].shownView == ViewSpec(view: "guide", name: "docs/a.pdf"))
}

private struct Envelope<Result: Decodable>: Decodable {
    let result: Result
}

/// A reply the engine's own tests wrote, in `crates/service/fixtures`.
private func fixture(_ op: String) -> URL {
    URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../crates/service/fixtures/\(op).json").standardizedFileURL
}

@Test @MainActor func aCatalogTileUsesMoreDetailThanTheSidebarPreview() async throws {
    let source = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../../examples/pump-mount/changes/2026-12-10-0930-thicker-foot/1-after.png")
        .standardizedFileURL.path
    let cache = ImageCache.shared
    defer { cache.forget(source) }
    let row = await cache.load(source, longSide: 96)
    let tile = await cache.load(source, longSide: 384)
    let nextRow = await cache.load(source, longSide: 96)
    #expect(row?.width == 96)
    #expect(tile?.width == 384)
    #expect(nextRow?.width == 384)
}

@MainActor @Test func stageSwitchingRemembersPoseAndTheAgentGetsTheExactPick() async throws {
    let p = try project(places: ["parts", "build"])
    let engine = try Engine(cacheDirectory: FileManager.default.temporaryDirectory.appending(path: "bomcad-engine-tests"))
    let tab = TabModel(engine: engine, project: p, view: ViewSpec(view: "3d", name: "Rig"))
    tab.stageState = { ViewSpec(view: "3d", name: "Rig", options: ["hide": .array([.string("clamp")])]) }
    let pick = "file: rig.mesh\nsolid: jaw-4\nclick: x=1 y=2 z=3"
    tab.pick = pick
    let brief = AgentBrief(project: p, view: tab.current, title: "Clamping jig", pick: pick, note: nil)
    let link = try #require(await brief.link(using: engine))
    #expect(link.hasPrefix("bomcad:"))
    #expect(brief.context(link: link).contains(pick))
    tab.switchMode(to: "print")
    #expect(tab.current.options["solid"] == .string("jaw-4"))
    tab.update(options: ["solid": .string("jaw-4"), "time": .number(6)])
    tab.pick = nil
    tab.switchMode(to: "fit")
    #expect(tab.current.options["moving"] == .string("jaw-4"))
    tab.show(ViewSpec(view: "fit", name: "Rig", options: ["moving": .string("jaw-4"), "fixed": .string("jaw-2")]))
    tab.switchMode(to: "print")
    #expect(tab.current.options["time"] == .number(6))
    tab.switchMode(to: "fit")
    #expect(tab.current.options["fixed"] == .string("jaw-2"))
    tab.switchMode(to: "3d")
    #expect(tab.current.options["hide"]?.array == [.string("clamp")])
    tab.pick = pick
    tab.switchMode(to: "fit")
    #expect(tab.current.options["moving"] == .string("jaw-4"))
    tab.show(ViewSpec(view: "3d", name: "Other"))
    tab.pick = nil
    tab.switchMode(to: "print")
    #expect(tab.current.options.isEmpty)
}

@Test func askingTheAgentAboutProblemsIncludesEachOne() throws {
    let p = try project(places: ["parts"])
    let problems = [
        ProjectInfo.Problem(file: "bomcad.toml", line: 33, message: "a fit needs a: solid globs or a part id"),
        ProjectInfo.Problem(file: "changes/x/views.json", message: "not JSON"),
    ]
    let brief = AgentBrief(project: p, view: ViewSpec(view: "parts"), title: nil, pick: nil, note: nil, problems: problems)
    #expect(brief.subject == "2 problems opening the project")
    #expect(brief.suggestion.contains("Fix them"))
    let context = brief.context(link: nil)
    #expect(context.contains("- bomcad.toml, line 33: a fit needs a: solid globs or a part id"))
    #expect(context.contains("- changes/x/views.json: not JSON"))
}
