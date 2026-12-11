import CBomcad
import Foundation
import Testing

@Test func theEngineAnswersEveryRequest() throws {
    let engine = bc_engine_new(#"{"cache_dir":"\#(NSTemporaryDirectory())bomcad-engine-tests"}"#)
    defer { bc_engine_free(engine) }
    let reply = try #require(bc_call(engine, #"{"op":"nope"}"#))
    defer { bc_free(reply) }
    #expect(String(cString: reply).contains(#""ok":false"#))
}
