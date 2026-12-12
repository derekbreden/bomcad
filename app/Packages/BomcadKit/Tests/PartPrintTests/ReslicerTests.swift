import Engine
import Foundation
import Testing

@testable import PartPrint

@Suite struct ReslicerTests {
    private static let root = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../..").standardizedFileURL
    private static let model = root.appending(path: "examples/pump-mount/cad/bracket.stl")
    private static let previous = root.appending(path: "examples/pump-mount/prints/bracket.gcode.3mf")

    @Test func reusesThePlateSettingsAndPassesOnlyTheCurrentSTLToStudio() async throws {
        let original = try Data(contentsOf: Self.previous)
        let output = try await Reslicer.slice(model: Self.model, previous: Self.previous) { folder, arguments in
            let source = try #require(arguments.last)
            #expect(source == folder.appending(path: "bracket.stl").path)
            #expect(try Data(contentsOf: URL(fileURLWithPath: source)) == Data(contentsOf: Self.model))
            #expect(!arguments.contains { $0.contains(Self.previous.path) || $0.contains(Self.model.path) })
            #expect(!arguments.contains("--load-filaments"))
            func option(_ key: String) throws -> String {
                let index = try #require(arguments.firstIndex(of: key))
                return arguments[index + 1]
            }
            #expect(try option("--datadir") == folder.appending(path: "data").path)
            #expect(try option("--orient") == "0")
            #expect(try option("--slice") == "0")
            #expect(try option("--outputdir") == folder.path)
            let paths = try option("--load-settings").split(separator: ";")
            #expect(paths.count == 2)
            for (path, type) in zip(paths, ["machine", "process"]) {
                let data = try Data(contentsOf: URL(fileURLWithPath: String(path)))
                let profile = try #require(try JSONSerialization.jsonObject(with: data) as? [String: Any])
                #expect(profile["type"] as? String == type)
                #expect(profile["from"] as? String == "system")
                #expect(profile["name"] as? String == (type == "machine" ? "Bambu Lab A1 mini 0.4 nozzle" : "0.28mm Extra Draft @BBL A1M"))
                #expect(profile["compatible_printers"] as? [String] == ["Bambu Lab A1 mini 0.4 nozzle"])
                #expect(profile["filament_type"] as? [String] == ["PETG"])
                #expect(profile["curr_bed_type"] as? String == "Textured PEI Plate")
                #expect(profile["sparse_infill_density"] as? String == "15%")
            }
            try original.write(to: folder.appending(path: option("--export-3mf")))
        }
        defer { try? FileManager.default.removeItem(at: output.deletingLastPathComponent()) }
        #expect(output != Self.previous)
        #expect(try Data(contentsOf: output) == original)
        #expect(try Data(contentsOf: Self.previous) == original)
    }

    @Test func refusesScriptsAndMultipleFilamentsBeforeWritingAPreset() throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: UUID().uuidString)
        var settings: [String: Any] = [
            "from": "project", "printer_settings_id": "printer", "print_settings_id": "process",
            "print_compatible_printers": ["printer"], "filament_settings_id": ["PETG"],
            "layer_height": "0.28", "post_process": ["external script"],
        ]
        #expect(throws: Reslicer.Problem.scripts) {
            try Reslicer.profiles(JSONSerialization.data(withJSONObject: settings), in: folder)
        }
        settings["post_process"] = [String]()
        settings["filament_settings_id"] = ["PETG", "PLA"]
        #expect(throws: Reslicer.Problem.complex) {
            try Reslicer.profiles(JSONSerialization.data(withJSONObject: settings), in: folder)
        }
        #expect(!FileManager.default.fileExists(atPath: folder.path))
    }

    @Test func rejectsAChangedProfileOrMissingToolpaths() async throws {
        await #expect(throws: Reslicer.Problem.changed) {
            try await Reslicer.slice(model: Self.model, previous: Self.previous) { folder, _ in
                let other = Self.root.appending(path: "crates/print/tests/data/limit_switch.gcode.3mf")
                try FileManager.default.copyItem(at: other, to: folder.appending(path: "result.gcode.3mf"))
            }
        }
        await #expect(throws: Reslicer.Problem.output) {
            try await Reslicer.slice(model: Self.model, previous: Self.previous) { _, _ in }
        }
    }

    @Test func leavesUnsupportedModelsForManualSlicing() async throws {
        await #expect(throws: Reslicer.Problem.complex) {
            try await Reslicer.slice(model: Self.previous, previous: Self.previous) { _, _ in
                Issue.record("A sliced file reached the slicer as input.")
            }
        }
    }

    @Test(arguments: ["Metadata/plate_2.gcode", "Metadata/layer_config_ranges.xml"])
    func preservesExtraPlatesAndLayerOverridesForManualSlicing(_ member: String) async throws {
        let files = FileManager.default
        let folder = files.temporaryDirectory.appending(path: UUID().uuidString)
        try files.createDirectory(at: folder.appending(path: "Metadata"), withIntermediateDirectories: true)
        defer { try? files.removeItem(at: folder) }
        let archive = folder.appending(path: "multiple.gcode.3mf")
        try files.copyItem(at: Self.previous, to: archive)
        try Data("extra".utf8).write(to: folder.appending(path: member))
        let zip = Process()
        zip.currentDirectoryURL = folder
        zip.executableURL = URL(fileURLWithPath: "/usr/bin/zip")
        zip.arguments = ["-q", archive.path, member]
        try zip.run()
        zip.waitUntilExit()
        try #require(zip.terminationStatus == 0)
        await #expect(throws: Reslicer.Problem.complex) {
            try await Reslicer.slice(model: Self.model, previous: archive) { _, _ in
                Issue.record("Studio should never receive an incomplete plate.")
            }
        }
    }
}

extension ReslicerTests {
    private func resolution(model: URL, slice: URL, scene: URL, plate: Double = 1) -> PrintResolution {
        PrintResolution(
            title: "Bracket",
            stage: .object(["scene": .object(["file": .string(scene.path)]), "print": .object(["file": .string(slice.path)])]),
            view: ViewSpec(view: "print", options: ["plate": .number(plate)]),
            modelFile: model.path, slicerProject: nil, prints: nil, printPart: nil, unmatchedSolid: nil)
    }

    @Test func onlyReslicesTheActualModelAndPlateInsideTheProject() throws {
        let project = Self.model.deletingLastPathComponent().deletingLastPathComponent()
        let valid = resolution(model: Self.model, slice: Self.previous, scene: Self.model)
        let job = try SliceJob(valid, root: project)
        #expect(job.model == Self.model)
        #expect(job.file == Self.previous)
        #expect(throws: Reslicer.Problem.complex) {
            try SliceJob(valid, root: Self.model.deletingLastPathComponent())
        }
        #expect(throws: Reslicer.Problem.complex) {
            try SliceJob(resolution(model: Self.model, slice: Self.previous, scene: project.appending(path: "cad/bracket.step")), root: project)
        }
        #expect(throws: Reslicer.Problem.complex) {
            try SliceJob(resolution(model: Self.model, slice: Self.previous, scene: Self.model, plate: 2), root: project)
        }
    }

    @Test(arguments: ["bracket.stl", "bracket.gcode.3mf"])
    func leavesConcurrentEditsIntact(_ changed: String) async throws {
        let files = FileManager.default
        let folder = files.temporaryDirectory.resolvingSymlinksInPath().appending(component: UUID().uuidString)
        let scratch = folder.appending(component: "temp")
        try files.createDirectory(at: scratch, withIntermediateDirectories: true)
        defer { try? files.removeItem(at: folder) }
        let model = folder.appending(component: "bracket.stl")
        let slice = folder.appending(component: "bracket.gcode.3mf")
        let result = scratch.appending(component: "result.gcode.3mf")
        for url in [model, slice, scratch.appending(component: "previous.3mf"), scratch.appending(component: "bracket.stl")] {
            try Data("original".utf8).write(to: url)
        }
        try Data("result".utf8).write(to: result)
        let job = try SliceJob(resolution(model: model, slice: slice, scene: model), root: folder)
        let edit = folder.appending(component: changed)
        try Data("edited".utf8).write(to: edit)
        await #expect(throws: EngineError.self) { try await job.save(result) }
        #expect(try Data(contentsOf: edit) == Data("edited".utf8))
        try Data("original".utf8).write(to: edit)
        try await job.save(result)
        #expect(try Data(contentsOf: slice) == Data("result".utf8))
    }
}
