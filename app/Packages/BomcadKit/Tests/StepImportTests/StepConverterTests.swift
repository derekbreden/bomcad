import Engine
import Foundation
import StepImport
import Testing

let root = URL(fileURLWithPath: #filePath).deletingLastPathComponent().appending(path: "../../../../..").standardizedFileURL
let stepFolder = root.appending(path: "step")
let sample = root.appending(path: "examples/bracket/bracket.step")

func makeConverter() throws -> StepConverter {
    try StepConverter(scripts: stepFolder, occt: stepFolder.appending(path: "node_modules/occt-import-js/dist"))
}

func scratchFolder(_ name: String) throws -> URL {
    let folder = FileManager.default.temporaryDirectory.appending(path: "bomcad-step-tests-\(name)-\(UUID())")
    try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
    return folder
}

/// One case of `step/tests/cases.json`, the cases the Node tests also run.
struct Case: Decodable, CustomTestStringConvertible {
    struct Bounds: Decodable { let solid: String; let min: [Double]; let max: [Double] }
    let `case`: String
    let file: String
    let text: String?
    let header: String?
    let replace: [[String]]?
    let regex: [[String]]?
    let append: String?
    let names: [String]?
    let bounds: Bounds?
    let error: String?

    var testDescription: String { self.case }

    static let all: [Case] = {
        struct File: Decodable { let cases: [Case] }
        let data = try! Data(contentsOf: stepFolder.appending(path: "tests/cases.json"))
        return try! JSONDecoder().decode(File.self, from: data).cases
    }()

    /// The case's file text, built from the sample's text as `cases.json` describes.
    func contents(_ sample: String) throws -> String {
        if let text { return text }
        if let header { return String(sample[..<sample.range(of: "DATA;")!.lowerBound]) + header }
        var text = sample
        for pair in replace ?? [] {
            let found = try #require(text.range(of: pair[0]), "the sample has no \(pair[0])")
            text.replaceSubrange(found, with: pair[1])
        }
        for pair in regex ?? [] {
            let pattern = try NSRegularExpression(pattern: pair[0])
            text = pattern.stringByReplacingMatches(
                in: text, range: NSRange(text.startIndex..., in: text),
                withTemplate: NSRegularExpression.escapedTemplate(for: pair[1]))
        }
        if let append, let end = text.range(of: "ENDSEC;", options: .backwards) {
            text.insert(contentsOf: append, at: end.lowerBound)
        }
        return text
    }
}

/// The solids of a flat scene file: names and positions.
struct Scene {
    let names: [String]
    let positions: [[Float]]

    init(_ data: Data) throws {
        let length = Int(data.withUnsafeBytes { $0.loadUnaligned(as: UInt32.self) })
        let header = try #require(try JSONSerialization.jsonObject(with: data.subdata(in: 4..<4 + length)) as? [String: Any])
        let meshes = try #require(header["meshes"] as? [[String: Any]])
        let blob = data.subdata(in: 4 + length..<data.count)
        names = meshes.compactMap { $0["name"] as? String }
        positions = meshes.map { mesh in
            let range = (mesh["pos"] as? [Int]) ?? [0, 0]
            return blob.subdata(in: range[0]..<range[0] + 4 * range[1]).withUnsafeBytes { Array($0.bindMemory(to: Float.self)) }
        }
    }

    func bounds(of solid: String) -> (min: [Float], max: [Float])? {
        guard let index = names.firstIndex(of: solid) else { return nil }
        var low: [Float] = [.infinity, .infinity, .infinity], high: [Float] = [-.infinity, -.infinity, -.infinity]
        for (i, value) in positions[index].enumerated() {
            low[i % 3] = Swift.min(low[i % 3], value)
            high[i % 3] = Swift.max(high[i % 3], value)
        }
        return (low, high)
    }
}

/// One converter for the suite: starting OpenCascade is the slow part.
let shared = try! makeConverter()

@Test func theBracketConvertsToTheCheckedInSceneByteForByte() throws {
    let scene = try shared.convert(sample)
    #expect(scene == (try Data(contentsOf: root.appending(path: "examples/bracket/bracket.mesh"))))
}

@Test(arguments: Case.all)
func sharedCase(_ c: Case) throws {
    let folder = try scratchFolder("cases")
    defer { try? FileManager.default.removeItem(at: folder) }
    let file = folder.appending(path: c.file)
    try c.contents(try String(contentsOf: sample, encoding: .utf8)).write(to: file, atomically: true, encoding: .utf8)
    if let pattern = c.error {
        let error = try #require(throws: StepError.self) { try shared.convert(file) }
        #expect(error.message.range(of: pattern, options: .regularExpression) != nil, "\(error.message)")
        return
    }
    let scene = try Scene(try shared.convert(file))
    if let names = c.names { #expect(scene.names == names) }
    if let bounds = c.bounds {
        let found = try #require(scene.bounds(of: bounds.solid))
        for (got, want) in zip(found.min + found.max, bounds.min + bounds.max) {
            #expect(abs(Double(got) - want) < 1e-4, "\(bounds.solid): \(found)")
        }
    }
}

@Test func aMissingFileSaysSo() throws {
    let error = try #require(throws: StepError.self) { try shared.convert(URL(fileURLWithPath: "/nonexistent/part.step")) }
    #expect(error.message.hasPrefix("part.step could not be read"))
}

@Test func missingResourcesSayWhatToInstall() throws {
    let folder = try scratchFolder("empty")
    defer { try? FileManager.default.removeItem(at: folder) }
    let error = try #require(throws: StepError.self) { try StepConverter(folder: folder) }
    #expect(error.message.contains("occt-import-js.js"))
}

@Test func theEngineReadsAStepPartThroughTheConverterAndKeepsIt() async throws {
    let folder = try scratchFolder("engine")
    defer { try? FileManager.default.removeItem(at: folder) }
    let project = folder.appending(path: "project")
    try FileManager.default.createDirectory(at: project, withIntermediateDirectories: true)
    try FileManager.default.copyItem(at: sample, to: project.appending(path: "bracket.step"))
    let engine = try Engine(cacheDirectory: folder.appending(path: "cache"))
    let converter = try makeConverter()
    converter.register(with: engine)

    struct Opened: Decodable { let project: String }
    struct Details: Decodable {
        struct Section: Decodable { let title: String; let rows: [Row] }
        struct Row: Decodable { let label: String; let value: String? }
        let sections: [Section]
        func value(_ label: String) -> String? { sections.flatMap(\.rows).first { $0.label == label }?.value }
    }
    let opened: Opened = try await engine.call("project.open", ["root": project.path])
    let details: Details = try await engine.call("part.details", ["project": opened.project, "name": "bracket"])
    #expect(details.value("Solids") == "10")
    #expect(details.value("Could not read") == nil)
    let kept = try FileManager.default.contentsOfDirectory(atPath: folder.appending(path: "cache/step").path)
    #expect(kept.filter { $0.hasSuffix(".mesh") }.count == 1)
}
