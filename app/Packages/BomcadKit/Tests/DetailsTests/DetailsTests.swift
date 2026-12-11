import Design
import Engine
import Foundation
import Testing

@testable import Details

private let detailsJSON = #"""
{"item": {"name": "M-2", "title": "Manifold block", "kind": "made", "views": ["3d"]},
 "sections": [
  {"title": "Identity", "rows": [{"label": "Kind", "value": "Made"}, {"label": "Note", "value": ""}]},
  {"title": "Model", "rows": [{"label": "Size", "value": "120 × 64 × 40 mm"}, {"label": "Group Fasteners", "value": "screw-*"}, {"label": "Group Seals", "value": "o-ring-*"}]},
  {"title": "Contains", "rows": []},
  {"title": "Used in", "rows": [{"label": "Used in", "links": [{"title": "Bench valve module", "view": {"view": "3d", "name": "A-1"}}], "value": "and 40 more"}]},
  {"title": "Fits", "rows": [{"label": "Fits", "links": []}]}
 ]}
"""#

private func details() throws -> PartDetails {
    try JSONDecoder().decode(PartDetails.self, from: Data(detailsJSON.utf8))
}

@Test func sectionsAndRowsWithNothingInThemAreLeftOut() throws {
    let sections = shownSections(try details().sections, pick: nil)
    #expect(sections.map(\.title) == ["Identity", "Model", "Groups", "Used in"])
    #expect(sections[0].rows == [.value(label: "Kind", "Made")])
}

@Test func aModelsSolidGroupsAreTheirOwnSection() throws {
    let sections = shownSections(try details().sections, pick: nil)
    #expect(sections[1].rows == [.value(label: "Size", "120 × 64 × 40 mm")])
    #expect(sections[2].rows == [.value(label: "Fasteners", "screw-*"), .value(label: "Seals", "o-ring-*")])
}

@Test func linksKeepTheirMore() throws {
    let sections = shownSections(try details().sections, pick: nil)
    guard case .links(let label, let links, let more) = sections[3].rows[0] else {
        Issue.record("Used in is not links")
        return
    }
    #expect(label == "Used in")
    #expect(links.map(\.view) == [ViewSpec(view: "3d", name: "A-1")])
    #expect(more == "and 40 more")
}

@Test func theSelectionIsOneRowWithTheWholePickAfterIdentityAndModel() throws {
    let view = ViewSpec(view: "3d", name: "M-2", options: ["pick": .array([.string("a · face 1"), .string("a · edge 2")])])
    let pick = pickText(stage: nil, view: view)
    #expect(pick == "a · face 1\na · edge 2")
    let sections = shownSections(try details().sections, pick: pick)
    #expect(sections.map(\.title) == ["Identity", "Model", "Groups", "Selection", "Used in"])
    #expect(sections[3].rows == [.copy(label: "Pick", "a · face 1\na · edge 2")])
}

@Test func theStagesSelectionWinsOverTheLinksPicks() {
    let view = ViewSpec(view: "3d", name: "x", options: ["pick": .string("x · face 1")])
    #expect(pickText(stage: "x · edge 4\nx · edge 5", view: view) == "x · edge 4\nx · edge 5")
    #expect(pickText(stage: nil, view: view) == "x · face 1")
    #expect(pickText(stage: nil, view: ViewSpec(view: "3d", name: "x")) == nil)
}

@Test func partDetailsFollowPartsShownIn3DOrPrint() {
    #expect(partName(for: ViewSpec(view: "3d", name: "M-2")) == "M-2")
    #expect(partName(for: ViewSpec(view: "print", name: "M-2")) == "M-2")
    #expect(partName(for: ViewSpec(view: "fit", name: "spool-in-bore")) == nil)
    #expect(partName(for: ViewSpec(view: "parts")) == nil)
}

@Test func aCheckIsDescribedFromItsEntry() {
    let check = ChecksList.Check(
        id: "rule:a", title: "a clears b", state: .unmeasured, meant: .string("at least 1 mm"), reason: "not measured yet",
        evidenceView: ViewSpec(view: "3d", name: "cad/x.mesh"))
    let sections = checkSections(check)
    #expect(sections.map(\.title) == ["Check", "Evidence"])
    #expect(sections[0].rows.map(\.label) == ["State", "Meant", "Why not", "Kind"])
}

@Test func thePartDetailsFixtureShowsItsGroupApart() throws {
    let url = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "../../../../../crates/service/fixtures/part.details.json")
    struct Envelope: Decodable { let result: PartDetails }
    let reply = try JSONDecoder().decode(Envelope.self, from: Data(contentsOf: url.standardizedFileURL)).result
    let sections = shownSections(reply.sections, pick: nil)
    #expect(sections.map(\.title).contains("Groups"))
}

@Test func momentsAreWrittenInThePersonsFormat() throws {
    let utc = TimeZone(identifier: "UTC")!
    let locale = Locale(identifier: "en_US")
    let zoned = try #require(moment("2025-06-03T09:30:00Z"))
    let written = personTime(zoned, lead: nil, locale: locale, timeZone: utc).replacingOccurrences(of: "\u{202F}", with: " ")
    #expect(written == "Jun 3, 2025 at 9:30 AM", "\(written)")
    let local = try #require(moment("2026-12-11T08:53:48"))
    #expect(Calendar.current.component(.hour, from: local) == 8, "a time without a zone is the person's own")
    #expect(moment("2026-12-10") != nil)
    let now = Date()
    #expect(personTime(now, lead: "The version read", locale: locale).hasPrefix("The version read today at "))
    let row = try #require(DetailRow(PartDetails.Row(label: "Digest", value: "e4838ab3f975", code: true)))
    #expect(row == .code(label: "Digest", "e4838ab3f975"))
    #expect(DetailRow(PartDetails.Row(label: "Triangles", value: "9345678")) == .value(label: "Triangles", grouped("9345678")))
    #expect(grouped("PM-0001") == "PM-0001")
}

@Test func theInspectorShowsIdentityOnceAndKeepsThePickAboveTheModel() throws {
    let part = try details()
    let groups = inspectorSections(shownSections(part.sections, pick: "bore"), item: part.item)
    #expect(groups.map(\.title) == ["Selection", "Model", "Used in", "Groups"])
    #expect(groups[0].rows == [.copy(label: "Pick", "bore")])
    #expect(groups[2].rows.first?.label == "Used in")
}

@Test func aComponentCountKeepsTheDimensionsInItsName() {
    let screw = componentLabel("2 × Screw, M4 × 10, socket head")
    #expect(screw.title == "Screw, M4 × 10, socket head")
    #expect(screw.quantity == "2")
    #expect(componentLabel("M4 × 10").quantity == nil)
    #expect(componentLabel("0.25 × Wire").quantity == "0.25")
}
