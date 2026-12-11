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
}
