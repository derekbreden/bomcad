import Engine
import Foundation
import Testing

@testable import Details

private let detailsJSON = #"""
{"item": {"name": "M-2", "title": "Manifold block", "kind": "made", "views": ["3d"]},
 "sections": [
  {"title": "Part", "rows": [{"label": "Kind", "value": "Made"}, {"label": "Note", "value": ""}]},
  {"title": "Model", "rows": [{"label": "Size", "value": "120 × 64 × 40 mm"}]},
  {"title": "Contains", "rows": []},
  {"title": "Used in", "rows": [{"label": "Used in", "links": [{"title": "Bench valve module", "view": {"view": "3d", "name": "A-1"}}]}]},
  {"title": "Fits", "rows": [{"label": "Fits", "links": []}]},
  {"title": "Pick", "rows": [{"label": "Pick", "copy": "manifold · face 3"}]}
 ]}
"""#

private func details() throws -> PartDetails {
    try JSONDecoder().decode(PartDetails.self, from: Data(detailsJSON.utf8))
}

@Test func sectionsAndRowsWithNothingInThemAreLeftOut() throws {
    let sections = shownSections(try details(), view: ViewSpec(view: "3d", name: "M-2"))
    #expect(sections.map(\.title) == ["Part", "Model", "Used in", "Pick"])
    #expect(sections[0].rows == [.value(label: "Kind", "Made")])
}

@Test func eachRowIsAValueLinksOrTextToCopy() throws {
    let sections = shownSections(try details(), view: ViewSpec(view: "3d", name: "M-2"))
    guard case .links(let label, let links) = sections[2].rows[0] else {
        Issue.record("Used in is not links")
        return
    }
    #expect(label == "Used in")
    #expect(links.map(\.view) == [ViewSpec(view: "3d", name: "A-1")])
    #expect(sections[3].rows == [.copy(label: "Pick", "manifold · face 3")])
}

@Test func theSelectionComesAfterIdentityAndModel() throws {
    let view = ViewSpec(view: "3d", name: "M-2", options: ["pick": .array([.string("a · face 1"), .string("a · edge 2")])])
    let sections = shownSections(try details(), view: view)
    #expect(sections.map(\.title) == ["Part", "Model", "Selection", "Used in", "Pick"])
    #expect(sections[2].rows == [.copy(label: "Pick", "a · face 1"), .copy(label: "Pick", "a · edge 2")])
}

@Test func aSinglePickIsText() {
    #expect(picks(in: ViewSpec(view: "3d", name: "x", options: ["pick": .string("x · face 1")])) == ["x · face 1"])
    #expect(picks(in: ViewSpec(view: "3d", name: "x")) == [])
}

@Test func detailsFollowPartsShownIn3DOrPrint() {
    #expect(partName(for: ViewSpec(view: "3d", name: "M-2")) == "M-2")
    #expect(partName(for: ViewSpec(view: "print", name: "M-2")) == "M-2")
    #expect(partName(for: ViewSpec(view: "fit", name: "spool-in-bore")) == nil)
    #expect(partName(for: ViewSpec(view: "parts")) == nil)
}
