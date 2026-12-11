// StepImportDemo: STEP files read the way the app reads them, under JavaScriptCore.
//
//   swift run StepImportDemo convert <file.step> [--out scene.mesh] [--runs N]
//   swift run StepImportDemo project <folder> --out <dir>
//
// `convert` reads one file (N times, the first run starting OpenCascade) and prints each run's
// seconds and size and the process's peak memory.
// `project` starts the engine with the converter registered (its cache in <dir>/cache), opens
// the folder as a project, lists its parts, and for every part writes a stage picture and then
// its thumbnail into <dir>, printing the engine's step.* events and each one's seconds.
// Both read the scripts from this repository's step/ folder; run `npm ci` in step/ first.

import CBomcad
import Engine
import Foundation
import QuartzCore
import StepImport

func fail(_ message: String) -> Never {
    FileHandle.standardError.write(Data((message + "\n").utf8))
    exit(1)
}

/// The most memory this process has held at once, in megabytes.
func peakMegabytes() -> Double {
    var info = rusage_info_v4()
    let status = withUnsafeMutablePointer(to: &info) {
        $0.withMemoryRebound(to: rusage_info_t?.self, capacity: 1) { proc_pid_rusage(getpid(), RUSAGE_INFO_V4, $0) }
    }
    return status == 0 ? Double(info.ri_lifetime_max_phys_footprint) / 1_000_000 : .nan
}

let step = URL(fileURLWithPath: #filePath).deletingLastPathComponent()
    .appending(path: "../../../../../step").standardizedFileURL

func converter() -> StepConverter {
    do {
        return try StepConverter(scripts: step, occt: step.appending(path: "node_modules/occt-import-js/dist"))
    } catch {
        fail("\(error)")
    }
}

func path(_ text: String) -> URL { URL(fileURLWithPath: (text as NSString).expandingTildeInPath).standardizedFileURL }

func convert(_ arguments: [String]) {
    guard let input = arguments.first.map(path) else { fail("usage: StepImportDemo convert <file.step> [--out scene.mesh] [--runs N]") }
    let out = arguments.firstIndex(of: "--out").flatMap { arguments.indices.contains($0 + 1) ? path(arguments[$0 + 1]) : nil }
    let runs = arguments.firstIndex(of: "--runs").flatMap { arguments.indices.contains($0 + 1) ? Int(arguments[$0 + 1]) : nil } ?? 1
    let converter = converter()
    for run in 1...max(runs, 1) {
        let started = CACurrentMediaTime()
        do {
            let scene = try converter.convert(input)
            let seconds = CACurrentMediaTime() - started
            if let out { try scene.write(to: out) }
            print(String(format: "%@ run %d: %d bytes in %.2f s, peak %.0f MB", input.lastPathComponent, run, scene.count, seconds, peakMegabytes()))
        } catch {
            fail("\(error)")
        }
    }
}

struct Opened: Decodable { let project: String }
struct Listed: Decodable {
    struct Section: Decodable { let title: String; let items: [Item] }
    struct Item: Decodable { let name: String; let title: String }
    let sections: [Section]
}
struct Thumb: Decodable { let path: String }

/// Waits for this view's `view.loaded` or `view.failed`, printing what the engine says meanwhile.
func loaded(_ events: AsyncStream<EngineEvent>, view: UInt64) async -> String? {
    for await event in events {
        guard let object = try? JSONSerialization.jsonObject(with: event.json) as? [String: Any] else { continue }
        if event.name.hasPrefix("step.") { print("  event \(String(decoding: event.json, as: UTF8.self))") }
        guard (object["view"] as? NSNumber)?.uint64Value == view else { continue }
        if event.name == "view.loaded" { return nil }
        if event.name == "view.failed" { return String(decoding: event.json, as: UTF8.self) }
    }
    return "the engine stopped"
}

func project(_ arguments: [String]) async {
    guard let folder = arguments.first.map(path),
          let out = arguments.firstIndex(of: "--out").flatMap({ arguments.indices.contains($0 + 1) ? path(arguments[$0 + 1]) : nil })
    else { fail("usage: StepImportDemo project <folder> --out <dir>") }
    do {
        try FileManager.default.createDirectory(at: out, withIntermediateDirectories: true)
        let engine = try Engine(cacheDirectory: out.appending(path: "cache"))
        converter().register(with: engine)
        var started = CACurrentMediaTime()
        let opened: Opened = try await engine.call("project.open", ["root": folder.path])
        let listed: Listed = try await engine.call("parts.list", ["project": opened.project])
        let items = listed.sections.flatMap(\.items)
        print(String(format: "project.open and parts.list: %d parts in %.2f s", items.count, CACurrentMediaTime() - started))
        for item in items {
            started = CACurrentMediaTime()
            guard let view = bc_view_new(engine.handle, nil) else { fail("no view") }
            defer { bc_view_free(view) }
            bc_view_resize(view, 1200, 800, 2)
            let events = engine.events()
            let show = try JSONSerialization.data(withJSONObject: ["project": opened.project, "view": ["view": "3d", "name": item.name]])
            String(decoding: show, as: UTF8.self).withCString { bc_view_show(view, $0) }
            if let failure = await loaded(events, view: bc_view_id(view)) {
                print("\(item.title): the stage failed: \(failure)")
                continue
            }
            var length = 0
            guard let bytes = bc_view_png(view, 1200, 800, &length) else { fail("\(item.title): no picture") }
            let png = out.appending(path: "\(item.title)-stage.png")
            try Data(bytes: bytes, count: length).write(to: png)
            bc_bytes_free(bytes, length)
            print(String(format: "%@: stage picture in %.2f s -> %@", item.title, CACurrentMediaTime() - started, png.path))
        }
        for item in items {
            started = CACurrentMediaTime()
            let thumb: Thumb = try await engine.call("thumb", ["project": opened.project, "name": item.name, "px": 256])
            let png = out.appending(path: "\(item.title)-thumb.png")
            try? FileManager.default.removeItem(at: png)
            try FileManager.default.copyItem(at: URL(fileURLWithPath: thumb.path), to: png)
            print(String(format: "%@: thumbnail in %.2f s -> %@", item.title, CACurrentMediaTime() - started, png.path))
        }
        print(String(format: "peak %.0f MB", peakMegabytes()))
    } catch {
        fail("\(error)")
    }
}

let arguments = Array(CommandLine.arguments.dropFirst())
switch arguments.first {
case "convert": convert(Array(arguments.dropFirst()))
case "project": await project(Array(arguments.dropFirst()))
default: fail("usage: StepImportDemo convert <file.step> [--out scene.mesh] [--runs N] | project <folder> --out <dir>")
}
