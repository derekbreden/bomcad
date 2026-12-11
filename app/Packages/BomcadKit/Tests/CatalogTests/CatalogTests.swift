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

@Test func checksListFailingFirstThenUnmeasured() throws {
    let reply = try decode(#"""
    {"checks": [
      {"id": "a", "title": "A", "state": "pass", "measured": "0.2 mm"},
      {"id": "b", "title": "B", "state": "unmeasured"},
      {"id": "c", "title": "C", "state": "fail", "measured": -0.4, "meant": [0.1, 0.3], "view": {"view": "check", "name": "c"}},
      {"id": "d", "title": "D", "state": "pass"},
      {"id": "e", "title": "E", "state": "fail"}
    ]}
    """#, as: ChecksReply.self)
    #expect(ordered(reply.checks).map(\.id) == ["c", "e", "b", "a", "d"])
    #expect(reply.checks[2].measured?.displayText == "-0.4")
    #expect(reply.checks[0].shownView == ViewSpec(view: "check", name: "a"))
}

@Test func changesListNewestFirstWithModelsChangedOnDiskBeforeThem() throws {
    let reply = try decode(#"""
    {"changes": [
      {"id": "old", "title": "Old", "date": "2026-12-01T09:00:00-06:00"},
      {"id": "disk", "title": "Cover", "kind": "disk"},
      {"id": "new", "title": "New", "date": "2026-12-09T15:30:00-06:00", "before": "/b.png", "after": "/a.png"},
      {"id": "day", "title": "Day", "date": "2026-12-05"}
    ]}
    """#, as: ChangesReply.self)
    #expect(ordered(reply.changes).map(\.id) == ["disk", "new", "day", "old"])
}

@Test func guidesDecodeAndOpenTheirDocument() throws {
    let reply = try decode(#"{"guides": [{"name": "docs/a.pdf", "title": "Assembly", "pages": 12, "cover": "/c.png", "parts": ["A-1"]}]}"#, as: GuidesReply.self)
    #expect(reply.guides[0].shownView == ViewSpec(view: "guide", name: "docs/a.pdf"))
}
