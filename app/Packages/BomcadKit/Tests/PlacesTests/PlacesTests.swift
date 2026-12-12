import Design
import Engine
import Foundation
import PDFKit
import SwiftUI
import Testing

@testable import Places

private func check(_ id: String, _ state: CheckState) -> ChecksList.Check {
    ChecksList.Check(id: id, title: id, state: state)
}

private func fixture<T: Decodable>(_ op: String, as type: T.Type = T.self) throws -> T {
    let file = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../crates/service/fixtures/\(op).json")
    return try JSONDecoder().decode(Envelope<T>.self, from: Data(contentsOf: file)).result
}

private struct Envelope<T: Decodable>: Decodable {
    let result: T
}

// MARK: Checks

@Test func checksGroupFailingFirstThenUnmeasuredThenPassing() {
    let checks = [check("a", .pass), check("b", .fail), check("c", .unmeasured), check("d", .fail), check("e", .pass)]
    let groups = grouped(checks)
    #expect(groups.map(\.state) == [.fail, .unmeasured, .pass])
    #expect(groups.map { $0.checks.map(\.id) } == [["b", "d"], ["c"], ["a", "e"]])
    #expect(groups.map(\.title) == ["Failing", "Could not be measured", "Passing"])
}

@Test func emptyGroupsAreLeftOut() {
    #expect(grouped([check("a", .pass)]).map(\.state) == [.pass])
    #expect(grouped([]).isEmpty)
}

@Test(arguments: [
    ([CheckState](), "There are no checks."),
    ([.pass], "The one check passes."),
    ([.pass, .pass, .pass], "All 3 checks pass."),
    ([.fail], "The one check fails."),
    ([.fail, .fail], "All 2 checks fail."),
    ([.unmeasured], "The one check could not be measured."),
    ([.unmeasured, .unmeasured], "None of the 2 checks could be measured."),
    ([.fail, .pass, .pass], "1 check fails; the other 2 pass."),
    ([.fail, .fail, .pass], "2 checks fail; the other passes."),
    ([.unmeasured, .pass], "1 check could not be measured; the other passes."),
    ([.unmeasured, .unmeasured, .pass, .pass, .pass], "2 checks could not be measured; the other 3 pass."),
    ([.fail, .unmeasured], "1 check fails and 1 could not be measured."),
    ([.fail, .fail, .unmeasured, .pass, .pass, .pass, .pass, .pass], "2 checks fail and 1 could not be measured; the other 5 pass."),
])
func theSummarySaysWhetherEverythingHolds(states: [CheckState], line: String) {
    let checks = states.enumerated().map { check("c\($0.offset)", $0.element) }
    #expect(summary(of: checks) == line)
}

@Test func theFixturesDecodeAndEveryCheckWithGeometryHasAStage() throws {
    let listed: ChecksList = try fixture("checks.list")
    let run: ChecksList = try fixture("check.run")
    #expect(listed.checks.count == 8)
    #expect(run.checks.allSatisfy { $0.state == .pass })
    let byId = Dictionary(uniqueKeysWithValues: run.checks.map { ($0.id, $0) })
    #expect(stageView(of: byId["catalog"]!) == nil)
    #expect(stageView(of: byId["fit:pump-on-bracket"]!)?.view == "fit")
    #expect(stageView(of: byId["print:PM-0003"]!)?.view == "print")
    let rule = stageView(of: byId["rule:pump-clears-the-cover-by-1-mm"]!)
    #expect(rule?.view == "3d")
    #expect(rule?.options["highlight"] == .array([.string("pump"), .string("cover")]))
    #expect(openTitle(for: rule!) == "Open in 3D")
    #expect(openTitle(for: ViewSpec(view: "fit", name: "x")) == "Open the Fit")
}

@Test func aCheckOfAFitWithNoEvidenceViewShowsItsOwnFit() {
    let fit = ChecksList.Check(id: "fit:a", kind: "fit", title: "A", state: .pass, view: ViewSpec(view: "fit", name: "a"))
    #expect(stageView(of: fit) == ViewSpec(view: "fit", name: "a"))
    let rule = ChecksList.Check(id: "rule:a", title: "A", state: .pass, view: ViewSpec(view: "check", name: "rule:a"))
    #expect(stageView(of: rule) == nil)
}

@Test func evidenceListsTextOnly() {
    let problems = ChecksList.Check(id: "catalog", title: "C", state: .fail, evidence: .array([.string("part A names x.step, which does not exist")]))
    #expect(evidenceLines(of: problems) == ["part A names x.step, which does not exist"])
    #expect(evidenceLines(of: ChecksList.Check(id: "r", title: "R", state: .pass, evidence: .object([:]))).isEmpty)
}

// MARK: Changes

@Test func numberedPicturesPairInNumberOrder() {
    let change = ChangesList.Change(
        id: "c", title: "C",
        pictures: ["/c/10-after.png", "/c/10-before.png", "/c/2-after.png", "/c/2-before.png", "/c/side-after.webp", "/c/side-before.webp"])
    let pairs = picturePairs(of: change)
    #expect(pairs.map(\.key) == ["2", "10", "side"])
    #expect(pairs[0] == PicturePair(key: "2", before: "/c/2-before.png", after: "/c/2-after.png", caption: nil))
}

@Test func namedPicturesPairByTheirNamesAndViewsSetOrderAndCaptions() {
    let views: JSONValue = .object([
        "views": .array([
            .object(["name": .string("upper"), "caption": .string("The upper knuckle"), "before": .string("upper-before.webp"), "after": .string("upper-after.webp")]),
            .object(["name": .string("lower-crossings"), "before": .string("lower-crossings-before.webp"), "after": .string("lower-crossings-after.webp")]),
        ])
    ])
    let change = ChangesList.Change(
        id: "c", title: "C",
        pictures: ["/c/lower-crossings-after.webp", "/c/lower-crossings-before.webp", "/c/odd-before.webp", "/c/upper-after.webp", "/c/upper-before.webp"],
        views: views)
    let pairs = picturePairs(of: change)
    #expect(pairs.map(\.key) == ["upper", "lower-crossings", "odd"])
    #expect(pairs[0].caption == "The upper knuckle")
    #expect(pairs[1].before == "/c/lower-crossings-before.webp")
    #expect(pairs[2] == PicturePair(key: "odd", before: "/c/odd-before.webp", after: nil, caption: nil))
}

@Test func withoutPicturesTheEnginesPairsAreUsed() throws {
    let list: ChangesList = try fixture("changes.list")
    let fromPictures = picturePairs(of: list.changes[0])
    #expect(fromPictures.map(\.key) == ["1", "2"])
    for (index, pair) in fromPictures.enumerated() {
        #expect(pair.before?.hasSuffix("\(index + 1)-before.png") == true)
        #expect(pair.after?.hasSuffix("\(index + 1)-after.png") == true)
    }
    let bare = ChangesList.Change(
        id: "c", title: "C", pairs: [.init(number: 2, before: "/b2", after: nil), .init(number: 1, before: "/b1", after: "/a1"), .init(number: 3, before: nil, after: nil)])
    #expect(picturePairs(of: bare).map(\.key) == ["1", "2"])
}

@Test func changesAreNewestFirst() {
    let changes = [
        ChangesList.Change(id: "a", title: "A", date: "2026-10-20T21:54:57-05:00"),
        ChangesList.Change(id: "b", title: "B", date: "2026-12-09T15:30:49-06:00"),
        ChangesList.Change(id: "c", title: "C", date: nil),
        ChangesList.Change(id: "d", title: "D", date: "2026-12-01"),
    ]
    let ordered = newestFirst(changes)
    #expect(ordered.map(\.id) == ["b", "d", "a", "c"])
    #expect(changeDate("2026-12-01").map { Calendar.current.component(.day, from: $0) } == 1, "a date alone is that day where the Mac is")
}

// MARK: Guides

@Test func thePageOptionRoundTrips() {
    let view = ViewSpec(view: "guide", name: "docs/a.pdf", options: ["page": .number(4)])
    #expect(page(of: view) == 4)
    #expect(page(of: ViewSpec(view: "guide", name: "x")) == 1)
    #expect(page(of: ViewSpec(view: "guide", name: "x", options: ["page": .string("3")])) == 3)
    #expect(page(of: ViewSpec(view: "guide", name: "x", options: ["page": .number(0)])) == 1)
    #expect(page(of: ViewSpec(view: "guide", name: "x", options: ["page": .number(2.5)])) == 1)
    let kept: [String: JSONValue] = ["other": .string("kept")]
    #expect(options(kept, showingPage: 7) == ["other": .string("kept"), "page": .number(7)])
    #expect(options(["page": .number(7)], showingPage: 1) == [:], "page 1 is the default, so a link leaves it out")
    for shown in [1, 2, 31] {
        #expect(page(of: ViewSpec(view: "guide", name: "x", options: options([:], showingPage: shown))) == shown)
    }
}

@Test func guidesShelveAsTheReplyGroupsThem() throws {
    let list: GuidesList = try fixture("guides.list")
    #expect(shelves(list.guides, projectName: "P").map(\.title) == ["Docs"])
    let guides = [
        GuidesList.Guide(name: "a/x.pdf", title: "X", section: "a", path: "/a/x.pdf"),
        GuidesList.Guide(name: "b/y.pdf", title: "Y", section: "b", path: "/b/y.pdf"),
        GuidesList.Guide(name: "a/z.pdf", title: "Z", section: "a", path: "/a/z.pdf"),
        GuidesList.Guide(name: "w.pdf", title: "W", path: "/w.pdf"),
    ]
    let shelved = shelves(guides, projectName: "Pump mount")
    #expect(shelved.map(\.title) == ["A", "B", "Pump mount"])
    #expect(shelved[0].guides.map(\.title) == ["X", "Z"])
}

@Test func aShelfIsHeadedByItsFoldersOwnName() {
    #expect(shelfTitle("documents/assembly-manuals") == "Assembly manuals")
    #expect(shelfTitle("service_notes") == "Service notes")
    #expect(shelfTitle("a/b--c") == "B c")
    let guides = [
        GuidesList.Guide(name: "pump/manuals/x.pdf", title: "X", section: "pump/manuals", path: "/x.pdf"),
        GuidesList.Guide(name: "valve/manuals/y.pdf", title: "Y", section: "valve/manuals", path: "/y.pdf"),
        GuidesList.Guide(name: "parts-list/z.pdf", title: "Z", section: "parts-list", path: "/z.pdf"),
    ]
    #expect(shelves(guides, projectName: "P").map(\.title) == ["Pump › Manuals", "Valve › Manuals", "Parts list"])
}

// MARK: The catalog page

@Test func theHoldingsLineNamesWhatTheProjectHolds() {
    #expect(holdings(.init(parts: 7, fits: 2, rules: 3, changes: 1, guides: 1)) == "7 parts, 3 rules, 2 fits, 1 change and 1 guide")
    #expect(holdings(.init(parts: 1)) == "1 part")
    #expect(holdings(.init(parts: 156, changes: 198, guides: 23)) == "156 parts, 198 changes and 23 guides")
    #expect(holdings(.init(parts: 0)) == "Nothing yet")
}

@Test func searchMatchesEveryWordIgnoringCase() {
    #expect(matches("brack", ["Bracket", "PM-0003", nil]))
    #expect(matches("pm 3", ["Bracket", "PM-0003"]))
    #expect(!matches("cover", ["Bracket", "PM-0003"]))
    #expect(matches("  ", ["anything"]))
}

// MARK: Prose

@Test func proseReadsParagraphsListsAndHeadings() {
    let text = """
    The 3 mm foot flexed when the pump ran. It is 4 mm now;
    the screws sit 1 mm higher.

    ## What changed

    - the foot is *thicker*
    - the screws are
      longer
    1. first
    2. second

    See [the guide](https://example.com/guide) and `bomcad check`.
    """
    let blocks = prose(text)
    #expect(blocks.count == 5)
    guard case .paragraph(let first) = blocks[0] else { Issue.record("not a paragraph"); return }
    #expect(String(first.characters) == "The 3 mm foot flexed when the pump ran. It is 4 mm now; the screws sit 1 mm higher.")
    guard case .heading(let heading) = blocks[1] else { Issue.record("not a heading"); return }
    #expect(String(heading.characters) == "What changed")
    guard case .list(false, _, let bullets) = blocks[2] else { Issue.record("not a bulleted list"); return }
    #expect(bullets.map { String($0.characters) } == ["the foot is thicker", "the screws are longer"])
    #expect(bullets[0].runs.contains { $0.inlinePresentationIntent?.contains(.emphasized) == true })
    guard case .list(true, 1, let numbered) = blocks[3] else { Issue.record("not a numbered list"); return }
    #expect(numbered.count == 2)
    guard case .paragraph(let last) = blocks[4] else { Issue.record("not a paragraph"); return }
    #expect(String(last.characters) == "See the guide and bomcad check.")
    #expect(last.runs.contains { $0.link == URL(string: "https://example.com/guide") })
    #expect(last.runs.contains { $0.inlinePresentationIntent?.contains(.code) == true })
}

@Test func textThatIsNotMarkdownStaysAsWritten() {
    let blocks = prose("The owner asked: \"...fix [this\" and 2*3 = 6")
    guard case .paragraph(let text)? = blocks.first else { Issue.record("not a paragraph"); return }
    #expect(String(text.characters).contains("fix [this"))
    #expect(prose("").isEmpty)
}

// MARK: Print and Preview

@MainActor
@Test func aGuideCanBePrintedAndOpenedInPreviewWithoutAnythingBeingSent() throws {
    let pdf = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../examples/pump-mount/docs/assembly.pdf")
    let controller = PDFController()
    controller.document = try #require(PDFDocument(url: pdf))
    #expect(controller.pageCount == 1)
    let operation = try #require(controller.printOperation())
    #expect(operation.showsPrintPanel)
    #expect(previewApplication() != nil)
}

@Test func checkSummariesDistinguishOverlapFromClearance() {
    let fit = ChecksList.Check(id: "a", kind: "fit", title: "Mount", state: .pass,
        evidence: .object(["least_mm": .number(0.20000076), "interference_mm3": .number(0)]))
    let collision = ChecksList.Check(id: "b", kind: "fit", title: "Mount", state: .fail,
        evidence: .object(["least_mm": .number(0), "interference_mm3": .number(0.00004)]))
    #expect(fit.measurementSummary == "\(0.2.formatted(.number.precision(.fractionLength(2)))) mm minimum clearance")
    #expect(collision.measurementSummary?.hasSuffix("mm³ overlap") == true)
    #expect(collision.measurementSummary?.contains("4") == true)
}

@Test func checkRowsReadAsPlainSentences() {
    let solids = ChecksList.Check(
        id: "solids:A", kind: "solids", title: "A parts list", state: .fail, measured: .string("174 of 737 solids assigned"),
        meant: .string("Every solid belongs to a part or group"))
    #expect(rowDetail(of: solids) == "174 of 737 solids assigned")
    let gap = ChecksList.Check(id: "rule:g", title: "gap", state: .pass, measured: .string("1.5 mm"), meant: .string("at least 1 mm"))
    #expect(rowDetail(of: gap) == "1.5 mm  ·  Target at least 1 mm")
    let print = ChecksList.Check(
        id: "print:A", kind: "print", title: "A print", state: .fail, measured: .string("Sliced 11 days before the model last changed"),
        meant: .string("Slice matches the current model"),
        evidence: .object(["model": .string("cad/a.step"), "slice": .string("prints/a.gcode.3mf")]))
    #expect(rowDetail(of: print) == "Sliced 11 days before the model last changed")
    #expect(evidenceFile(of: print, "model") == "cad/a.step")
    #expect(evidenceFile(of: gap, "model") == nil)
}
