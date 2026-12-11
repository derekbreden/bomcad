import CBomcad
import Foundation

/// Why a request failed, as the engine said it.
public struct EngineError: Error, Decodable, Sendable, CustomStringConvertible {
    public let code: String
    public let message: String
    public let hint: String?

    public init(code: String, message: String, hint: String? = nil) {
        self.code = code
        self.message = message
        self.hint = hint
    }

    public var description: String { hint.map { "\(message) \($0)" } ?? message }
}

/// One thing the engine reported by itself.
public struct EngineEvent: Sendable {
    /// The event's name, such as `view.loaded` or `thumb.ready`.
    public let name: String
    /// The whole event object as JSON.
    public let json: Data

    public func decode<T: Decodable>(_ type: T.Type = T.self) throws -> T {
        try JSONDecoder().decode(T.self, from: json)
    }
}

/// The engine: one per process. Requests are in `crates/service/API.md`.
public final class Engine: @unchecked Sendable {
    /// The `BCEngine *` the C functions in `CBomcad` take.
    public let handle: OpaquePointer
    private let hub = EventHub()

    /// `cacheDirectory` holds thumbnails, converted models and model history.
    public init(cacheDirectory: URL, appVersion: String = "") throws {
        let options = try JSONSerialization.data(withJSONObject: ["cache_dir": cacheDirectory.path, "app_version": appVersion])
        guard let handle = String(decoding: options, as: UTF8.self).withCString({ bc_engine_new($0) }) else {
            throw EngineError(code: "internal", message: "The engine did not start.")
        }
        self.handle = handle
        bc_engine_on_event(
            handle,
            { context, text in
                guard let context, let text else { return }
                let json = Data(bytes: text, count: strlen(text))
                let name = (try? JSONSerialization.jsonObject(with: json) as? [String: Any])?["event"] as? String
                Unmanaged<EventHub>.fromOpaque(context).takeUnretainedValue().send(EngineEvent(name: name ?? "", json: json))
            },
            Unmanaged.passUnretained(hub).toOpaque())
    }

    deinit {
        bc_engine_free(handle)
        hub.finish()
    }

    /// One request, with its `result` decoded. Never blocks the caller's thread.
    public func call<Result: Decodable & Sendable>(
        _ op: String, _ arguments: [String: Any] = [:], as type: Result.Type = Result.self
    ) async throws -> Result {
        var request = arguments
        request["op"] = op
        let text = String(decoding: try JSONSerialization.data(withJSONObject: request), as: UTF8.self)
        let reply = Data(await send(text).utf8)
        let envelope = try JSONDecoder().decode(Envelope<Result>.self, from: reply)
        if let result = envelope.result, envelope.ok { return result }
        throw envelope.error ?? EngineError(code: "internal", message: "The engine sent a reply with no result.")
    }

    /// One request as JSON text, and the reply as the engine wrote it.
    public func send(_ requestJSON: String) async -> String {
        await withCheckedContinuation { continuation in
            DispatchQueue.global(qos: .userInitiated).async { [self] in
                let reply = requestJSON.withCString { bc_call(handle, $0) }
                defer { bc_free(reply) }
                continuation.resume(returning: reply.map { String(cString: $0) } ?? Self.noReply)
            }
        }
    }

    /// Every event from now on. Each caller gets its own stream.
    public func events() -> AsyncStream<EngineEvent> { hub.stream() }

    private static let noReply = #"{"ok":false,"error":{"code":"internal","message":"The engine sent no reply."}}"#
}

private struct Envelope<Result: Decodable>: Decodable {
    let ok: Bool
    let result: Result?
    let error: EngineError?
}

/// Fans engine events out to every listener.
private final class EventHub: @unchecked Sendable {
    private let lock = NSLock()
    private var listeners: [UUID: AsyncStream<EngineEvent>.Continuation] = [:]

    func stream() -> AsyncStream<EngineEvent> {
        AsyncStream { continuation in
            let id = UUID()
            lock.withLock { listeners[id] = continuation }
            continuation.onTermination = { [weak self] _ in
                guard let self else { return }
                self.lock.withLock { _ = self.listeners.removeValue(forKey: id) }
            }
        }
    }

    func send(_ event: EngineEvent) {
        let current = lock.withLock { Array(listeners.values) }
        for listener in current { listener.yield(event) }
    }

    func finish() {
        let current = lock.withLock {
            defer { listeners.removeAll() }
            return Array(listeners.values)
        }
        for listener in current { listener.finish() }
    }
}
