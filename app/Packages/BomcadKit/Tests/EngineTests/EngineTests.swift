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
