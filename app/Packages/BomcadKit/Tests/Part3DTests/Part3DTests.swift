import Engine
import Foundation
import Testing
import simd

@testable import Part3D
@testable import Stage

@Test func findListsTheSolidsHoldingEveryWord() {
    let names = ["base", "bracket", "cover", "screw-1", "screw-2"]
    #expect(matches(names, query: "") == names)
    #expect(matches(names, query: "cov") == ["cover"])
    #expect(matches(names, query: "SCREW 2") == ["screw-2"])
    #expect(matches(names, query: "nothing").isEmpty)
}

@Test func aSectionReadsBothFormsAndWritesTheObject() {
    let text = SectionPlane(.string("50,30,25.25:0,-1,0"))
    #expect(text == SectionPlane(at: SIMD3(50, 30, 25.25), normal: SIMD3(0, -1, 0)))
    #expect(text?.axis == .y)
    let object = SectionPlane(.object(["at": .array([.number(1), .number(2), .number(3)]), "normal": .array([.number(0), .number(0), .number(1)])]))
    #expect(object?.axis == .z)
    let written = SectionPlane(at: SIMD3(1.23456, 0, -0.0001), normal: SIMD3(0.70710678, 0.70710678, 0)).value
    #expect(written == .object([
        "at": .array([.number(1.235), .number(0), .number(0)]),
        "normal": .array([.number(0.7071), .number(0.7071), .number(0)]),
    ]))
    #expect(SectionPlane(at: .zero, normal: SIMD3(1, 1, 0)).axis == nil)
    #expect(SectionPlane(.string("nonsense")) == nil)
}

@Test func numbersAreWrittenAsLinksWriteThem() {
    #expect(linkNumber(12.5, places: 3) == "12.5")
    #expect(linkNumber(-0.0001, places: 3) == "0")
    #expect(linkNumber(3, places: 3) == "3")
    #expect(millimetres(50.5) == "50.5 mm")
    #expect(millimetres(1234.56) == "1235 mm")
}

@Test func aCutFacesTheCamera() throws {
    let json = #"{"ok":true,"result":{"view_proj":[1,0,0,0, 0,1,0,0, 0,0,1,0, 0,0,0,1],"width":200,"height":100,"dir":[-1,0,0],"up":[0,0,1],"ortho":true,"box":{"min":[0,0,0],"max":[10,20,30]},"section":null}}"#
    let camera = try #require(StageCamera(json: Data(json.utf8)))
    #expect(SectionAxis.x.facing(camera) == SIMD3(-1, 0, 0))
    #expect(SectionAxis.y.facing(camera) == SIMD3(0, 1, 0))
    #expect(camera.box?.max == SIMD3(10, 20, 30))
    #expect(camera.project(SIMD3(0, 0, 0), in: CGSize(width: 200, height: 100)) == CGPoint(x: 100, y: 50))
    #expect(camera.project(SIMD3(1, 1, 0), in: CGSize(width: 200, height: 100)) == CGPoint(x: 200, y: 0))
}
