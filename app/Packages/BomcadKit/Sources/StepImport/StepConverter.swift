import CryptoKit
import Foundation
import JavaScriptCore
import os

/// Why a CAD file could not be converted, in words for the person who opened it.
public struct StepError: Error, Sendable, CustomStringConvertible {
    public let message: String

    public init(_ message: String) { self.message = message }

    public var description: String { message }
}

/// Reads STEP, IGES and BREP files into bomcad's flat scene file inside the app.
///
/// It runs `step/convert.cjs`, the conversion the `bomcad` command runs under Node, here under
/// JavaScriptCore with OpenCascade compiled to WebAssembly (occt-import-js), on a queue of its
/// own: one file at a time, never on the caller's thread. The JavaScript context is kept while
/// files keep coming and let go after a short idle, so its memory is returned.
public final class StepConverter: @unchecked Sendable {
    /// The script files this converter runs, in the order they are evaluated.
    public static let scripts = ["occt-import-js.js", "convert.cjs", "jsc.js"]
    /// The WebAssembly module, given to the loader as bytes.
    public static let wasm = "occt-import-js.wasm"

    /// Names this converter and its scripts: a new version converts cached files again.
    public let version: String
    /// Seconds without a conversion before the JavaScript context and its memory are let go.
    private static let idleRelease: TimeInterval = 20

    private let sources: [(name: String, text: String)]
    private let wasmURL: URL
    private let queue = DispatchQueue(label: "com.bomcad.step", qos: .utility)
    private var context: JSContext?
    private var generation = 0
    private static let log = Logger(subsystem: "com.bomcad.mac.app", category: "step")

    /// A converter over the scripts in `scripts` (`convert.cjs`, `jsc.js`) and the occt-import-js
    /// files in `occt` (`occt-import-js.js`, `occt-import-js.wasm`); the app keeps all four in one
    /// folder.
    public init(scripts: URL, occt: URL) throws {
        func folder(for name: String) -> URL { name.hasPrefix("occt-import-js") ? occt : scripts }
        var sources: [(String, String)] = []
        for name in Self.scripts {
            let url = folder(for: name).appending(path: name)
            guard let text = try? String(contentsOf: url, encoding: .utf8) else {
                throw StepError("Reading STEP files needs \(name), which is not in \(url.deletingLastPathComponent().path).")
            }
            sources.append((name, text))
        }
        wasmURL = occt.appending(path: Self.wasm)
        guard let size = (try? wasmURL.resourceValues(forKeys: [.fileSizeKey]))?.fileSize, size > 0 else {
            throw StepError("Reading STEP files needs \(Self.wasm), which is not in \(occt.path).")
        }
        self.sources = sources
        let digest = SHA256.hash(data: Data(sources.map(\.1).joined(separator: "\u{0}").utf8))
        let short = digest.prefix(8).map { String(format: "%02x", $0) }.joined()
        version = "jsc occt-import-js \(short) wasm \(size)"
    }

    /// A converter over one folder holding every file, as the app bundle's `step` folder does.
    public convenience init(folder: URL) throws {
        try self.init(scripts: folder, occt: folder)
    }

    /// The app bundle's `step` resource folder, where the app build copies every file.
    public static var bundledFolder: URL {
        (Bundle.main.resourceURL ?? Bundle.main.bundleURL).appending(path: "step", directoryHint: .isDirectory)
    }

    /// The flat scene file for the CAD file at `input`. Blocks until converted.
    public func convert(_ input: URL) throws -> Data {
        let name = input.lastPathComponent
        let bytes: Data
        do {
            bytes = try Data(contentsOf: input, options: .mappedIfSafe)
        } catch {
            throw StepError("\(name) could not be read: \(error.localizedDescription)")
        }
        let src = SHA256.hash(data: bytes).map { String(format: "%02x", $0) }.joined()
        return try queue.sync {
            generation += 1
            defer { scheduleRelease() }
            return try run(bytes: bytes, name: name, src: src)
        }
    }

    /// Converts the CAD file at `input` and writes the flat scene file at `output`.
    public func convert(_ input: URL, to output: URL) throws {
        let scene = try convert(input)
        do {
            try scene.write(to: output, options: .atomic)
        } catch {
            throw StepError("The converted \(input.lastPathComponent) could not be saved: \(error.localizedDescription)")
        }
    }

    // MARK: On the queue

    private func scheduleRelease() {
        let ticket = generation
        queue.asyncAfter(deadline: .now() + Self.idleRelease) { [weak self] in
            guard let self, self.generation == ticket else { return }
            self.context = nil
        }
    }

    /// The context with OpenCascade started, made on first use.
    private func started() throws -> JSContext {
        if let context { return context }
        guard let context = JSContext() else { throw StepError("JavaScriptCore did not start.") }
        var thrown: String?
        context.exceptionHandler = { _, exception in thrown = exception?.toString() }
        let host = JSValue(newObjectIn: context)!
        let log: @convention(block) (String) -> Void = { Self.log.debug("occt: \($0, privacy: .public)") }
        host.setObject(log, forKeyedSubscript: "log" as NSString)
        let wasm: Data
        do {
            wasm = try Data(contentsOf: wasmURL, options: .mappedIfSafe)
        } catch {
            throw StepError("Reading STEP files needs \(Self.wasm), which could not be read: \(error.localizedDescription)")
        }
        host.setObject(try bytes(wasm, in: context), forKeyedSubscript: "wasm" as NSString)
        context.globalObject.setObject(host, forKeyedSubscript: "bomcadHost" as NSString)
        for (name, text) in sources {
            context.evaluateScript(text, withSourceURL: URL(fileURLWithPath: name))
            if let thrown { throw StepError("OpenCascade could not be started (\(name): \(thrown)).") }
        }
        host.deleteProperty("wasm")
        JSGarbageCollect(context.jsGlobalContextRef)
        self.context = context
        return context
    }

    private func run(bytes: Data, name: String, src: String) throws -> Data {
        let context = try started()
        var thrown: String?
        context.exceptionHandler = { _, exception in
            thrown = exception?.objectForKeyedSubscript("message")?.toString() ?? exception?.toString()
        }
        defer { JSGarbageCollect(context.jsGlobalContextRef) }
        let input = try self.bytes(bytes, in: context)
        let convert = context.objectForKeyedSubscript("bomcadStepConvert")
        let result = convert?.call(withArguments: [input, name, src, 0.01, 5])
        if let thrown {
            // A run that stops inside OpenCascade can leave its memory in any state.
            self.context = nil
            throw StepError(thrown)
        }
        guard let result, let object = result.jsValueRef.flatMap({ JSValueToObject(context.jsGlobalContextRef, $0, nil) }) else {
            throw StepError("\(name): the converter returned nothing.")
        }
        let global = context.jsGlobalContextRef
        guard let base = JSObjectGetTypedArrayBytesPtr(global, object, nil) else {
            throw StepError("\(name): the converter did not return bytes.")
        }
        let length = JSObjectGetTypedArrayByteLength(global, object, nil)
        return Data(bytes: base, count: length)
    }

    /// A `Uint8Array` in `context` holding a copy of `data`, freed when the context lets it go.
    private func bytes(_ data: Data, in context: JSContext) throws -> JSValue {
        guard let copy = malloc(max(data.count, 1)) else { throw StepError("There is not enough memory to read the file.") }
        data.copyBytes(to: copy.assumingMemoryBound(to: UInt8.self), count: data.count)
        let array = JSObjectMakeTypedArrayWithBytesNoCopy(
            context.jsGlobalContextRef, kJSTypedArrayTypeUint8Array, copy, data.count,
            { bytes, _ in free(bytes) }, nil, nil)
        guard let array else {
            free(copy)
            throw StepError("There is not enough memory to read the file.")
        }
        return JSValue(jsValueRef: array, in: context)
    }
}
