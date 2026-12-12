import Engine
import Foundation
import Testing

@testable import PartFit

/// A measured report as `fit.report` writes it.
private func report(_ extra: String) throws -> FitReport {
    let json = """
        {"status": "measured", "a": ["PM-0004"], "b": ["PM-0003"], "kind": "sliding",
         "meant": [0.15, 0.35], "legend": [], "pose": "seated", "map": true, "section": "off",
         \(extra)}
        """
    return try FitReport.decode(Data(json.utf8))
}

@Test func theVerdictIsOneOfFiveWords() {
    #expect(FitWords.verdict("fits") == "Fits")
    #expect(FitWords.verdict("tight") == "Too tight")
    #expect(FitWords.verdict("loose") == "Too loose")
    #expect(FitWords.verdict("cuts") == "Cuts in")
    #expect(FitWords.verdict("unmeasured") == "Could not measure")
    #expect(FitWords.verdict(nil) == "Could not measure")
}

@Test func theLeastClearanceReadsAgainstTheRangeMeant() throws {
    let fits = try report(#""state": "fits", "least": {"mm": 0.2234, "on_a": [0,0,0], "on_b": [0,0,0]}"#)
    #expect(FitWords.least(fits) == "Minimum gap 0.22 mm · Target 0.15 to 0.35 mm")
    var clear = fits
    clear.meant = [0.5, nil]
    #expect(FitWords.least(clear) == "Minimum gap 0.22 mm · Target ≥0.50 mm")
    var press = fits
    press.meant = [-0.2, -0.01]
    press.least?.mm = -0.05
    #expect(FitWords.least(press) == "Minimum gap \u{2212}0.050 mm · Target \u{2212}0.20 to \u{2212}0.01 mm")
}

@Test func lengthsKeepThreeDecimalsBelowATenthAndNeverShowMinusZero() {
    #expect(FitWords.mm(1.5) == "1.50")
    #expect(FitWords.mm(0.0538) == "0.054")
    #expect(FitWords.mm(-0.1518) == "\u{2212}0.15")
    #expect(FitWords.mm(-0.0001) == "0.000")
}

@Test func anOverlapIsSaidOnlyWhenThereIsOne() {
    #expect(FitWords.interference(nil) == nil)
    #expect(FitWords.interference(0) == nil)
    #expect(FitWords.interference(47.27) == "They overlap by 47.3 mm³")
    #expect(FitWords.interference(0.5) == "They overlap by 0.50 mm³")
}

@Test func travelSaysHowFarAndWhatStopsIt() throws {
    let blocked = try report(#""state": "fits", "pull": {"direction": [1,0,0], "frees": true, "clear_mm": 0.1}, "travel": {"free_mm": 12.4, "limit_mm": 100, "meant_mm": 12.5, "blocked_by": "cover"}"#)
    #expect(FitWords.travel(blocked) == "It travels 12.40 mm along the pull, then meets cover. It needs 12.50 mm, so it is short.")
    let free = try report(#""state": "fits", "pull": {"direction": [0,0,1], "frees": true}, "travel": {"free_mm": 100, "limit_mm": 100}"#)
    #expect(FitWords.travel(free) == "It travels at least 100.00 mm along the pull without meeting anything.")
    let captive = try report(#""state": "cuts", "pull": {"frees": false}, "apart": {"available": false, "why": "Nothing lets this part out without cutting in: it is held captive, so it cannot be drawn apart."}"#)
    #expect(FitWords.travel(captive) == "Nothing lets this part out without cutting in: it is held captive, so it cannot be drawn apart.")
}

@Test func waitingSaysWhatTheMeasurementIsDoing() throws {
    #expect(FitWords.waiting(nil) == "Opening the fit…")
    var measuring = try report(#""doing": "Reading the model""#)
    measuring.status = "measuring"
    #expect(FitWords.waiting(measuring) == "Reading the model…")
}

@Test func aBandHoldsTheClearancesFromItsStartUpToItsEnd() {
    let meant = FitReport.Band(key: "meant", label: "As meant", from: 0.15, to: 0.35)
    #expect(meant.holds(0.15) && meant.holds(0.2) && !meant.holds(0.35) && !meant.holds(0.1))
    let cuts = FitReport.Band(key: "cuts", label: "Cuts in", from: nil, to: 0)
    #expect(cuts.holds(-3) && !cuts.holds(0))
}

@Test func theMovingSideOfALinkIsItsFirstHalf() {
    #expect(movingSide(of: "PM-0004+bracket", report: ["x"]) == "PM-0004")
    #expect(movingSide(of: "pump-on-bracket", report: ["PM-0004"]) == "PM-0004")
    #expect(movingSide(of: "pump-on-bracket", report: []) == nil)
}

@Test func partsThatDoNotMeetSayNothingOfTravel() throws {
    let apartFar = try report(#""state": "unmeasured", "meets": false, "pull": {"frees": false}, "apart": {"available": false, "why": "Apart needs a way out."}"#)
    #expect(FitWords.travel(apartFar) == nil)
    #expect(!apartFar.hasMeasurements)
}

@Test func fitReportNeedsMeasuredSurfaceAreaOrTravel() throws {
    var measured = try report(#""state": "fits", "histogram": {"start_mm": 0, "bin_mm": 0.05, "area_mm2": [0, 0]}"#)
    #expect(!measured.hasMeasurements)
    measured.histogram?.areaMm2[1] = 0.012
    #expect(measured.hasMeasurements)
    #expect(measured.surfaceHistogram?.areaMm2 == [0, 0.012])
    measured.status = "measuring"
    #expect(!measured.hasMeasurements)
    measured.status = "failed"
    #expect(!measured.hasMeasurements)
    let travelOnly = try report(#""pull": {"direction": [1,0,0], "frees": true}, "travel": {"free_mm": 10, "limit_mm": 10}"#)
    #expect(travelOnly.hasMeasurements)
    #expect(travelOnly.surfaceHistogram == nil)
}

@Test @MainActor func fitInspectorFollowsOnlyItsOwnLivePair() throws {
    let tabID = UUID()
    let workspace = FitWorkspace()
    let pair = FitPair(ViewSpec(view: "fit", name: "assembly", options: ["moving": .string("pump"), "fixed": .string("bracket")]))
    let stage = FitMeasurement(tabID: tabID, view: pair.view)
    workspace.active = stage
    #expect(workspace.report(tabID: tabID, view: pair.view) == nil)

    let measured = try report(#""state": "fits", "histogram": {"start_mm": 0, "bin_mm": 0.05, "area_mm2": [12, 4]}"#)
    stage.report = measured
    var apart = pair.view
    apart.options["pose"] = .string("apart")
    #expect(workspace.report(tabID: tabID, view: apart) == measured)
    #expect(workspace.report(tabID: UUID(), view: pair.view) == nil)
    #expect(workspace.report(tabID: tabID, view: pair.swapped) == nil)
    #expect(workspace.report(tabID: tabID, view: pair.replacingFixed) == nil)
    #expect(workspace.report(tabID: tabID, view: ViewSpec(view: "fit", name: "assembly")) == nil)

    workspace.active = FitMeasurement(tabID: tabID, view: pair.view)
    stage.report = measured
    #expect(workspace.report(tabID: tabID, view: pair.view) == nil)
}

@Test func fitPicksStayInTheAssemblyAndNeverCompareASolidToItself() throws {
    var pair = FitPair(ViewSpec(view: "fit", name: "PM-0001"))
    let first = pair.pick("pump")
    #expect(first == nil)
    #expect(pair.moving == "pump")
    let repeated = pair.pick("PUMP")
    #expect(repeated == nil)
    let cover = pair.pick("cover")
    let measured = try #require(cover)
    #expect(measured.name == "PM-0001")
    #expect(measured.options == ["moving": .string("pump"), "fixed": .string("cover")])
    var next = FitPair(pair.replacingFixed)
    #expect(next.moving == "pump" && next.fixed == nil)
    let bracket = next.pick("bracket")
    let again = try #require(bracket)
    #expect(!again.showsSameThing(as: measured))
    #expect(!pair.swapped.showsSameThing(as: measured))
    #expect(FitPair(pair.swapped).swapped == measured)
    var zoomed = measured
    zoomed.options["distance"] = .number(32)
    #expect(zoomed.showsSameThing(as: measured))
    #expect(FitPair(zoomed) == pair)
}

@Test func aSolidAlreadySelectedIn3DOnlyNeedsOneMorePick() throws {
    let original = ViewSpec(view: "fit", name: "assembly.step", options: ["moving": .string("part/2")])
    var pair = FitPair(original)
    let picked = pair.pick("plug+1")
    let next = try #require(picked)
    #expect(next.name == original.name)
    #expect(next.options["fixed"] == .string("plug+1"))
    #expect(!next.showsSameThing(as: original))
}

@Test func namedSolidsAppearOnlyOnceAcrossRepeatedBodies() {
    let solids: [JSONValue] = ["core", "cavity", "core", "CORE", "rod"].map { .object(["name": .string($0)]) }
    #expect(FitPair.names(in: .object(["solids": .array(solids)])) == ["core", "cavity", "rod"])
}

@Test func aMeasurementForThePreviousPairCannotOverwriteTheNext() throws {
    let data = Data(#"{"stage":{"fit":{"a":["PM-0004"],"b":["PM-0003"]},"solids":["PM-0004","PM-0003"]}}"#.utf8)
    let resolved = try JSONDecoder().decode(FitResolution.self, from: data)
    var result = try report(#""state": "fits", "least": {"mm": 0.201, "on_a": [0,0,0], "on_b": [0,0,0]}"#)
    #expect(resolved.matches(result))
    #expect(FitWords.agentNote(result) == "PM-0004 against PM-0003, seated · Minimum gap 0.20 mm · Target 0.15 to 0.35 mm · Fits")
    result.meant = []
    #expect(FitWords.agentNote(result) == "PM-0004 against PM-0003, seated · Minimum gap 0.20 mm")
    #expect(FitWords.measurement(result) == "Minimum gap")
    result.least?.mm = -0.02
    #expect(FitWords.measurement(result) == "Overlap")
    result.b = ["PM-0006"]
    #expect(!resolved.matches(result))
    result.status = "measuring"
    #expect(FitWords.agentNote(result) == nil)
}
