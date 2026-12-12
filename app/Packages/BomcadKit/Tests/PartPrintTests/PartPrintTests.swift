import Foundation
import Testing

@testable import PartPrint

private let apps = [
    "com.bambulab.bambu-connect": URL(fileURLWithPath: "/Applications/Bambu Connect.app"),
    "com.bambulab.bambu-studio": URL(fileURLWithPath: "/Applications/BambuStudio.app"),
    "com.prusa3d.slic3r": URL(fileURLWithPath: "/Applications/PrusaSlicer.app"),
]

@Test func onlyInstalledAppsAreOfferedInTheirOrder() {
    let installed = PrintTargets.installed { apps[$0] }
    #expect(installed.map(\.name) == ["Bambu Connect", "Bambu Studio", "PrusaSlicer"])
    #expect(PrintTargets.installed { _ in nil }.isEmpty)
}

@Test func printSendsToAPrinterAppUntilThePersonChoosesAnother() {
    let installed = PrintTargets.installed { apps[$0] }
    #expect(PrintTargets.main(of: installed, chosen: nil)?.name == "Bambu Connect")
    #expect(PrintTargets.main(of: installed, chosen: "com.prusa3d.slic3r")?.name == "PrusaSlicer")
    #expect(PrintTargets.others(of: installed, chosen: "com.prusa3d.slic3r").map(\.name) == ["Bambu Connect", "Bambu Studio"])
}

@Test func aChoiceThatIsNoLongerInstalledFallsBack() {
    let installed = PrintTargets.installed { apps[$0] }
    #expect(PrintTargets.main(of: installed, chosen: "nl.ultimaker.cura")?.name == "Bambu Connect")
}

@Test func withNoPrinterAppASlicerPrints() {
    let installed = PrintTargets.installed { $0 == "com.bambulab.bambu-connect" ? nil : apps[$0] }
    #expect(PrintTargets.main(of: installed, chosen: nil)?.name == "Bambu Studio")
    #expect(PrintTargets.slicers(of: installed).map(\.name) == ["Bambu Studio", "PrusaSlicer"])
    #expect(PrintTargets.main(of: [], chosen: nil) == nil)
}

@Test func timesReadAsAClockAndAsADuration() {
    #expect(PrintFormat.clock(0) == "0:00")
    #expect(PrintFormat.clock(727.9) == "12:07")
    #expect(PrintFormat.clock(15127) == "4:12:07")
    #expect(PrintFormat.duration(45) == "45 s")
    #expect(PrintFormat.duration(286) == "5 min")
    #expect(PrintFormat.duration(3600) == "1 h")
    #expect(PrintFormat.duration(11100) == "3 h 5 min")
    #expect(PrintFormat.duration(134_159) == "37 h 16 min")
    #expect(PrintFormat.duration(126_368) == "35 h 6 min", "as Details writes it")
}

@Test func filamentReadsAsMaterialAndWeight() {
    #expect(PrintFormat.grams(3.42) == "3.4 g")
    #expect(PrintFormat.grams(411.6) == "412 g")
    #expect(PrintFormat.grams(1240) == "1.24 kg")
    #expect(PrintFormat.filament(material: "PLA", grams: 411.6) == "PLA · 412 g")
    #expect(PrintFormat.filament(material: nil, grams: 2) == "2.0 g")
}

@Test func speedsAndDisagreementsReadPlainly() {
    #expect(PrintFormat.speed(60) == "60×")
    #expect(PrintFormat.speed(1.5) == "1.5×")
    let line = PrintFormat.disagreement(.init(statedSeconds: 7200, toolpathSeconds: 9000))
    #expect(line == "The file says 2 h; its moves take 2 h 30 min.")
}

@Test func theLayerAtAMomentComesFromWhenEachLayerStarts() throws {
    let json = #"""
    {"file": "/p/a.gcode.3mf", "plate": 1, "stale": null, "seconds": 100, "layers": 3,
     "summary": {"plates": 1, "layers": 3, "seconds": 100, "grams": 2, "printer": null, "nozzle": 0.4, "time_disagreement": null},
     "legend": [], "ramps": {"height": {"colors": [], "low": 0, "high": 1}, "speed": {"colors": [], "low": 0, "high": 1}},
     "filaments": [], "speed": 10, "speeds": [1, 10], "layer_starts": [5, 40, 70]}
    """#
    let info = try JSONDecoder().decode(PrintInfo.self, from: Data(json.utf8))
    #expect(info.layer(at: 0) == 0)
    #expect(info.layer(at: 5) == 1)
    #expect(info.layer(at: 69.9) == 2)
    #expect(info.layer(at: 100) == 3)
    #expect(info.end(ofLayer: 1) == 40)
    #expect(info.end(ofLayer: 3) == 100)
}

@Test func componentSwitchKeepsAssemblyAndClearsPlateAndPlayback() throws {
    let json = #"""
    {"title":"Assembly","view":{"view":"print","name":"kit","component":"lid","plate":2,"time":45,"solid":"lid"},
     "stage":{"print":{"file":"/work/recording.json.gz","plate":2}},
     "prints":[{"id":"body","name":"Body","plate":1,"recording":false},
               {"id":"lid","name":"Lid","plate":2,"recording":true,"material":"PETG","printer":"Shop"}],
     "printPart":"lid","modelFile":"/work/lid.stl","slicerProject":"/work/kit.3mf"}
    """#
    let print = try JSONDecoder().decode(PrintResolution.self, from: Data(json.utf8))
    #expect(print.current?.id == "lid")
    #expect(print.model?.lastPathComponent == "lid.stl")
    #expect(print.project?.lastPathComponent == "kit.3mf")
    let body = try #require(print.prints?.first)
    let next = print.selection(body)
    #expect(next.name == "kit")
    #expect(next.options == ["component": .string("body")])

    let playback = #"""
    {"file":"/work/recording.json.gz","plate":2,"seconds":100,"layers":3,
     "summary":{"plates":1,"layers":3,"seconds":100,"seconds_source":"recording","grams":0},
     "legend":[],"ramps":{"height":{"colors":[],"low":0,"high":1},"speed":{"colors":[],"low":0,"high":1}},
     "filaments":[],"speed":10,"speeds":[1,10],"layer_starts":[5,40,70]}
    """#
    let info = try JSONDecoder().decode(PrintInfo.self, from: Data(playback.utf8))
    #expect(info.recording)
    let brief = print.brief(info: info)
    #expect(brief.contains("Lid (lid)"))
    #expect(brief.contains("Plate 2"))
    #expect(brief.contains("PETG"))
    #expect(brief.contains("Recorded preview"))
    #expect(!brief.contains(".json.gz"))
}

@Test func aSliceReadsAsAShortVerdictWithTheEvidenceKeptAside() throws {
    let json = #"{"state": "current", "verdict": "Matches the current model", "why": "The slice holds the model as it is now", "said": "matching geometry · 12720 mm³", "next": null}"#
    let slice = try JSONDecoder().decode(PrintInfo.Slice.self, from: Data(json.utf8))
    #expect(slice.shownVerdict == "Matches the current model")
    #expect(slice.said.hasPrefix("matching geometry"))
    #expect(PrintInfo.Slice(state: "stale", said: "sliced 11 days before").shownVerdict == "Older than the model: slice again")
    #expect(PrintInfo.Slice(state: "unknown", said: "could not tell").shownVerdict == "Could not be compared")
    let unknown = PrintInfo.Slice(state: "unknown", verdict: "Could not be compared: the model file is missing", said: "could not tell")
    #expect(unknown.shownVerdict == "Could not be compared: the model file is missing")
}
