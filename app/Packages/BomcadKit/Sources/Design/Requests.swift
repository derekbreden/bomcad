import Engine
import Foundation
import SwiftUI

/// Where an area sends its requests: the engine, or replies recorded in a folder.
///
/// Areas read it from the environment and fall back to the tab's engine, so a demo can show an
/// area against recorded replies (`<op>.json`, as in `crates/service/fixtures`) before the
/// engine answers them.
public struct Requests: Sendable {
    private let reply: @Sendable (_ op: String, _ requestJSON: String) async -> Data

    public init(reply: @escaping @Sendable (_ op: String, _ requestJSON: String) async -> Data) {
        self.reply = reply
    }

    /// Every request goes to `engine`.
    public static func engine(_ engine: Engine) -> Requests {
        Requests { _, request in Data(await engine.send(request).utf8) }
    }

    /// A request whose op has a file `<op>.json` in `folder` is answered from it; the rest go to
    /// `engine`. A file holds a whole reply (`{"ok": true, "result": ...}`) or just the result.
    public static func recorded(in folder: URL, otherwise engine: Engine) -> Requests {
        Requests { op, request in
            let file = folder.appending(path: op + ".json")
            guard let data = try? Data(contentsOf: file) else { return Data(await engine.send(request).utf8) }
            if let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any], object["ok"] != nil {
                return data
            }
            return Data(#"{"ok":true,"result":"#.utf8) + data + Data("}".utf8)
        }
    }

    /// One request, with its `result` decoded.
    public func call<Result: Decodable & Sendable>(
        _ op: String, _ arguments: [String: JSONValue] = [:], as type: Result.Type = Result.self
    ) async throws -> Result {
        var request = arguments
        request["op"] = .string(op)
        let text = String(decoding: try JSONEncoder().encode(request), as: UTF8.self)
        let data = await reply(op, text)
        let envelope: Envelope<Result>
        do {
            envelope = try JSONDecoder().decode(Envelope<Result>.self, from: data)
        } catch {
            throw EngineError(code: "internal", message: "The reply to \(op) could not be read: \(error.localizedDescription)")
        }
        if envelope.ok, let result = envelope.result { return result }
        throw envelope.error ?? EngineError(code: "internal", message: "The engine sent a reply with no result.")
    }
}

private struct Envelope<Result: Decodable>: Decodable {
    let ok: Bool
    let result: Result?
    let error: EngineError?
}

extension EnvironmentValues {
    /// Requests set by a host in place of the tab's engine.
    @Entry public var requests: Requests? = nil
}

/// Something being fetched: waiting, here, or failed in the engine's words.
public enum Loadable<Value> {
    case loading
    case loaded(Value)
    case failed(EngineError)

    public var value: Value? {
        if case .loaded(let value) = self { value } else { nil }
    }

    public var error: EngineError? {
        if case .failed(let error) = self { error } else { nil }
    }
}

extension Loadable: Sendable where Value: Sendable {}

extension EngineError {
    /// Any error as the engine would word it.
    public init(_ error: any Error) {
        if let error = error as? EngineError {
            self = error
        } else {
            self.init(code: "internal", message: error.localizedDescription)
        }
    }
}
