import Design
import Engine
import Foundation
import Testing

@testable import Catalog

/// The sidebar after the sample's script rebuilds its models while its tiles are on screen.
@MainActor
@Suite struct RebuildTests {
    /// The folder of the sample in this checkout.
    private static let sample = URL(fileURLWithPath: #filePath)
        .deletingLastPathComponent().deletingLastPathComponent().deletingLastPathComponent()
        .appending(path: "../../../examples/pump-mount").standardizedFileURL

    private func until(_ seconds: Double, _ done: () -> Bool) async -> Bool {
        let end = Date().addingTimeInterval(seconds)
        while !done() {
            if Date() > end { return false }
            try? await Task.sleep(for: .milliseconds(50))
        }
        return true
    }

    @Test func theFirstModelUpdatesAnOpenFolderWithoutNavigating() async throws {
        let dir = FileManager.default.temporaryDirectory.appending(path: "bomcad-empty-\(UUID())")
        let root = dir.appending(path: "project")
        try FileManager.default.createDirectory(at: root, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let engine = try Engine(cacheDirectory: dir.appending(path: "cache"))
        let project: ProjectInfo = try await engine.call("project.open", ["root": root.path])
        let tab = TabModel(engine: engine, project: project, view: ViewSpec(view: "parts"))
        let model = CatalogModel(tab: tab, requests: .engine(engine))
        let following = Task { await model.follow() }
        defer { following.cancel() }
        await model.loadPlace()
        #expect(model.places.isEmpty)
        #expect(model.count(for: .parts) == 0)

        let file = root.appending(path: "bracket.stl")
        try FileManager.default.copyItem(at: Self.sample.appending(path: "cad/bracket.stl"), to: file)
        func refresh() async throws {
            let _: RefreshResult = try await engine.call("project.refresh", ["project": project.project])
            let summary: ProjectInfo = try await engine.call("project.open", ["root": project.root])
            #expect(summary.project == project.project)
            tab.updateProject(summary)
        }
        try await refresh()
        #expect(model.places == [.parts])
        #expect(tab.project.counts?.parts == 1)
        #expect(await until(5) { model.count(for: .parts) == 1 })
        #expect(tab.current == ViewSpec(view: "parts"))
        #expect(!tab.canGoBack)

        let item = try #require(model.parts.value?.first?.items.first)
        tab.show(item.defaultView)
        let history = tab.history
        try FileManager.default.copyItem(at: Self.sample.appending(path: "docs/assembly.pdf"), to: root.appending(path: "assembly.pdf"))
        try await refresh()
        #expect(model.places == [.parts, .guides])
        #expect(tab.project.counts?.guides == 1)
        #expect(tab.current == item.defaultView)
        #expect(tab.history == history)

        tab.goBack()
        try FileManager.default.removeItem(at: file)
        try await refresh()
        #expect(model.places == [.guides])
        #expect(model.place == .guides)
        #expect(tab.canGoForward)
    }

    @Test func tilesOnScreenShowTheirModelsAsTheyAreNowAfterARebuild() async throws {
        guard FileManager.default.isExecutableFile(atPath: "/usr/bin/python3") else { return }
        let dir = FileManager.default.temporaryDirectory.appending(path: "bomcad-rebuild-\(ProcessInfo.processInfo.processIdentifier)")
        try? FileManager.default.removeItem(at: dir)
        try FileManager.default.createDirectory(at: dir, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: dir) }
        let root = dir.appending(path: "pump-mount")
        try FileManager.default.copyItem(at: Self.sample, to: root)
        let engine = try Engine(cacheDirectory: dir.appending(path: "cache"))
        let project: ProjectInfo = try await engine.call("project.open", ["root": root.path])
        let tab = TabModel(engine: engine, project: project, view: ViewSpec(view: "parts"))
        let model = CatalogModel(tab: tab, requests: .engine(engine))
        let following = Task { await model.follow() }
        defer { following.cancel() }
        await model.loadPlace()
        let items = (model.parts.value ?? []).flatMap(\.items).filter { !$0.views.isEmpty }
        for item in items { model.want(item) }
        let named = { (name: String) in items.first { $0.name == name }! }
        #expect(await until(30) { items.allSatisfy { model.thumbPath(for: named($0.name)) != nil } })
        let before = Dictionary(uniqueKeysWithValues: items.map { ($0.name, model.thumbPath(for: $0)) })

        let script = root.appending(path: "pump_mount.py")
        let text = try String(contentsOf: script, encoding: .utf8)
        try text.replacingOccurrences(of: "FOOT_T = 4.0\n", with: "FOOT_T = 6.0\n").write(to: script, atomically: true, encoding: .utf8)
        let python = Process()
        python.executableURL = URL(fileURLWithPath: "/usr/bin/python3")
        python.arguments = ["-I", script.path]
        python.currentDirectoryURL = root
        try python.run()
        python.waitUntilExit()
        #expect(python.terminationStatus == 0)
        struct Refreshed: Decodable, Sendable {}
        _ = try await engine.call("project.refresh", ["project": project.project], as: Refreshed.self)

        // Every part drawn from a rebuilt file gets a new picture, though its tile never left.
        for name in ["PM-0001", "PM-0002", "PM-0003", "PM-0004", "PM-0006"] {
            let shown = await until(30) {
                let item = (model.parts.value ?? []).flatMap(\.items).first { $0.name == name }
                guard let item, let path = model.thumbPath(for: item) else { return false }
                return path != before[name] ?? nil && FileManager.default.fileExists(atPath: path)
            }
            #expect(shown, "\(name) shows its model as it is now")
        }
        // A part whose file the rebuild left alone keeps its picture.
        let rebuilt: Set<String> = ["PM-0001", "PM-0002", "PM-0003", "PM-0004", "PM-0006"]
        for item in items where !rebuilt.contains(item.name) {
            let listed = (model.parts.value ?? []).flatMap(\.items).first { $0.name == item.name }
            let path = listed.flatMap { model.thumbPath(for: $0) }
            #expect(path.map { FileManager.default.fileExists(atPath: $0) } == true, "\(item.name) keeps its picture")
        }
    }
}
