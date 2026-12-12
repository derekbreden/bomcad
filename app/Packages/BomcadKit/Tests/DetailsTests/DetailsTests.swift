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

@Test func inspectorRowsTurnFilesAndGroupsIntoActionsAndKeepDocumentsInReach() throws {
    let part = try details().item
    let guide = ViewSpec(view: "guide", name: "docs/assembly.pdf")
    let raw: [PartDetails.Section] = [
        .init(title: "Identity", rows: [.init(label: "Aliases", value: "a, b, c"), .init(label: "Folder", value: "cad/parts")]),
        .init(title: "Model", rows: [
            .init(label: "File", value: "cad/part.step"), .init(label: "Triangles from", value: "cad/part.step.mesh"),
            .init(label: "Size", value: "80 × 20 × 30 mm"), .init(label: "Triangles", value: "42000"),
            .init(label: "Group Seals", value: "o-ring-*, gasket-*"),
        ]),
        .init(title: "Contains and used in", rows: [.init(label: "Contains", links: [.init(title: "3 × Base", view: .init(view: "3d", name: "base"))])]),
        .init(title: "Documents", rows: [
            .init(label: "Guides", links: [.init(title: "Assembly", view: guide)]),
            .init(label: "Group instructions", value: "docs/notes.md"),
        ]),
        .init(title: "More", rows: [.init(label: "relations", value: "[{}]")]),
    ]
    let panel = inspectorSections(shownSections(raw, pick: nil), item: part)
    #expect(panel.map(\.title) == ["Model", "Documents", "Contains", "Groups", "Files"])
    #expect(panel[0].rows == [.value(label: "Size", "80 × 20 × 30 mm")])
    #expect(panel[1].rows == [
        .file(label: "Assembly", path: "docs/assembly.pdf", guide: guide),
        .file(label: "Group instructions", path: "docs/notes.md", guide: nil),
    ])
    let only = ViewSpec(view: "3d", name: part.name, options: ["only": .array([.string("o-ring-*"), .string("gasket-*")])])
    #expect(panel[3].rows == [.links(label: "Groups", [.init(title: "Seals", view: only)], more: nil)])
    #expect(panel[4].rows == [.file(label: "Model", path: "cad/part.step", guide: nil)])
}

@Test func aPickedComponentOpensItsOwnModelAndPrintWithoutLosingTheAssembly() throws {
    let pick = "file: cad/mount.mesh\nsolid: top_cover\nface: plane · n x=0.000 y=0.000 z=1.000\nclick: x=0.000 y=0.000 z=1.000"
    let selection = SelectionSummary(pick)
    #expect(selection.title == "top cover · Flat face")
    let reply = try JSONDecoder().decode(ViewDetails.self, from: Data(#"""
    {"sections":[],"components":[
      {"solids":["TOP_*"], "link":{"title":"Cover","view":{"view":"3d","name":"C"}},
       "print":{"view":"print","name":"Assembly","component":"C"}}
    ]}
    """#.utf8))
    let components = try #require(reply.components)
    let rows = inspectorSections(shownSections([], pick: pick), item: nil, components: components)[0].rows
    #expect(rows[0] == .copy(label: "Pick", pick))
    guard case .links(_, let actions, _) = rows[1] else {
        Issue.record("No selected component actions")
        return
    }
    #expect(actions.map(\.title) == ["Cover", "Print Cover"])
    #expect(actions[0].view == ViewSpec(view: "3d", name: "C"))
    #expect(actions[1].view == ViewSpec(view: "print", name: "Assembly", options: ["component": .string("C")]))
    let conflict = AssemblyComponent(solids: ["top_cover"], link: .init(title: "Other", view: .init(view: "parts", name: "other")), print: nil)
    #expect(AssemblyComponent.matching("top_cover", in: components + [conflict]) == nil)
    #expect(SelectionSummary("solid: A\nsolid: B").title == "2 solids")
    #expect(SelectionSummary("edge: circle ⌀8.000 · center x=0.000").title == "Circle · ⌀8.000 mm")
}

@Test func filesStayInTheProjectAndOnlyKnownTextCanBeRead() throws {
    let manager = FileManager.default
    let folder = manager.temporaryDirectory.appending(path: UUID().uuidString)
    defer { try? manager.removeItem(at: folder) }
    let project = folder.appending(path: "project")
    let notes = project.appending(path: "notes")
    try manager.createDirectory(at: notes, withIntermediateDirectories: true)
    let outside = folder.appending(path: "private.md")
    try "Outside".write(to: outside, atomically: true, encoding: .utf8)
    let unsupported = project.appending(path: "tool.command")
    try "Not a document".write(to: unsupported, atomically: true, encoding: .utf8)
    try manager.createSymbolicLink(at: project.appending(path: "escape.md"), withDestinationURL: outside)
    try manager.createSymbolicLink(at: project.appending(path: "fake.md"), withDestinationURL: unsupported)
    for path in ["../private.md", outside.path, "/etc/hosts", "notes/../fake.md", "escape.md", "fake.md", "notes", "missing.md"] {
        #expect(throws: ProjectFile.Problem.self) { try ProjectFile(root: project.path, path: path) }
    }
    let command = try ProjectFile(root: project.path, path: "tool.command")
    #expect(throws: ProjectFile.Problem.self) { try command.read() }
    try "Helpful context".write(to: project.appending(path: "Intro.md"), atomically: true, encoding: .utf8)
    let body = """
    # Fasteners
    Read the [introduction](../Intro.md).

    - Fit the cover

    | Part | Qty |
    | ---- | --- |
    | Bolt | 2   |
    """
    let url = notes.appending(path: "Instructions.md")
    try body.write(to: url, atomically: true, encoding: .utf8)
    let item = try ProjectFile(root: project.path, path: "notes/Instructions.md")
    #expect(try item.read() == body)
    let prose = try ReadingBlock.read(item)
    guard case .heading(let text, 1) = prose[0], case .paragraph(let paragraph) = prose[1],
          case .table(let table) = prose[3] else {
        Issue.record("Missing headings, lists or table")
        return
    }
    #expect(String(text.characters) == "Fasteners")
    #expect(prose[0].anchor == "fasteners")
    #expect(table.map { $0.map { String($0.characters) } } == [["Part", "Qty"], ["Bolt", "2"]])
    let link = try #require(paragraph.runs.compactMap(\.link).first)
    #expect(try item.linked(link).read() == "Helpful context")
    let rooted = try #require(URL(string: "/Intro.md", relativeTo: item.url))
    #expect(try item.linked(rooted).read() == "Helpful context")
    try "Folder guide".write(to: notes.appending(path: "README.md"), atomically: true, encoding: .utf8)
    let folderLink = try #require(URL(string: "/notes/", relativeTo: item.url))
    #expect(try item.linked(folderLink).read() == "Folder guide")
    #expect(throws: ProjectFile.Problem.self) { try item.linked(outside) }
    for path in ["../../private.md", "/escape.md", "/fake.md", "file://remote.example/file.md", "data:text/plain,hidden"] {
        let unsafe = try #require(URL(string: path, relativeTo: item.url))
        #expect(throws: ProjectFile.Problem.self) { try item.linked(unsafe) }
    }
    try manager.removeItem(at: url)
    try manager.createSymbolicLink(at: url, withDestinationURL: outside)
    #expect(throws: ProjectFile.Problem.self) { try item.read() }
}

@Test func aVerdictRowKeepsItsEvidenceForATooltip() {
    let row = PartDetails.Row(label: "Slice", value: "Matches the current model", help: "Matching geometry · 12720 mm³")
    #expect(DetailRow(row) == .explained(label: "Slice", "Matches the current model", evidence: "Matching geometry · 12720 mm³"))
    #expect(DetailRow(row)?.label == "Slice")
}

@Test func onlyAnExplicitStaleVerdictOffersReslicing() {
    let warning = PartDetails.Row(label: "Slice", value: "Older", help: "Different volume", stale: true)
    #expect(DetailRow(warning) == .staleSlice(evidence: "Different volume"))
    let unknown = PartDetails.Row(label: "Slice", value: "Unknown", help: "No model")
    #expect(DetailRow(unknown) == .explained(label: "Slice", "Unknown", evidence: "No model"))
}

@Test func theFitChartTakesThePlaceOfOnlyTheMeasurementsItShows() {
    let measured = DetailSection(title: "Measured", rows: [.value(label: "Least clearance", "1 mm"), .value(label: "Contact area", "9 mm²")])
    let fit = ViewSpec(view: "fit", name: "cover")
    #expect(fitSection(measured, view: fit, hasReport: false) == measured)
    #expect(fitSection(measured, view: fit, hasReport: true)?.rows == [.value(label: "Contact area", "9 mm²")])
    #expect(fitSection(measured, view: ViewSpec(view: "check"), hasReport: true) == measured)
}
