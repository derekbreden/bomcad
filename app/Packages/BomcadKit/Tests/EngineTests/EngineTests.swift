import Engine
import Foundation
import Testing

@Test func anUnknownRequestFailsWithTheEnginesOwnWords() async throws {
    let engine = try Engine(cacheDirectory: FileManager.default.temporaryDirectory.appending(path: "bomcad-engine-tests"))
    await #expect(throws: EngineError.self) {
        let _: [String: String] = try await engine.call("nope")
    }
    let reply = await engine.send(#"{"op":"nope"}"#)
    #expect(reply.contains(#""ok":false"#))
}

@Test func aTabOnPrintOrFitSaysWhichViewItShows() {
    #expect(ViewSpec(view: "3d", name: "bracket").tabTitle("Bracket") == "Bracket")
    #expect(ViewSpec(view: "print", name: "bracket").tabTitle("Bracket") == "Bracket · Print")
    #expect(ViewSpec(view: "fit", name: "pump-on-bracket").tabTitle("Pump bolted to the bracket") == "Pump bolted to the bracket · Fit")
    #expect(ViewSpec(view: "print").tabTitle("Print") == "Print")
    #expect(ViewSpec(view: "check").tabTitle("Checks") == "Checks")
}

@Test func aFolderThatIsGoneIsNeitherRestoredNorOfferedAsRecent() throws {
    let base = FileManager.default.temporaryDirectory.appending(path: "bomcad-gone-\(ProcessInfo.processInfo.processIdentifier)")
    let there = base.appending(path: "there")
    let gone = base.appending(path: "gone")
    try FileManager.default.createDirectory(at: there, withIntermediateDirectories: true)
    defer { try? FileManager.default.removeItem(at: base) }
    let file = base.appending(path: "file.txt")
    try Data().write(to: file)
    #expect(FolderPath.isThere(there.path))
    #expect(!FolderPath.isThere(gone.path))
    #expect(!FolderPath.isThere(file.path), "a file is not a project's folder")
    #expect(!FolderPath.isThere(FileManager.default.homeDirectoryForCurrentUser.appending(path: ".Trash/x").path))

    var store = BookmarkStore()
    store.record(path: there.path, bookmark: Data(), name: "there", at: Date(timeIntervalSince1970: 1))
    for i in 0..<12 { store.record(path: gone.path + "\(i)", bookmark: Data(), name: "gone \(i)", at: Date(timeIntervalSince1970: Double(100 + i))) }
    #expect(store.recent.allSatisfy { $0.name != "there" }, "the newest ten are all gone")
    #expect(store.recent { FolderPath.isThere($0.path) }.map(\.name) == ["there"])
}
