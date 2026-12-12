import Foundation
import Security

enum Reslicer {
    enum Problem: LocalizedError {
        case unavailable, settings, complex, scripts, failed, timeout, output, changed

        var errorDescription: String? {
            switch self {
            case .unavailable: "Bomcad couldn’t start Bambu Studio. Open the model in your slicer."
            case .settings: "The saved slice doesn’t have reusable Bambu Studio settings. Choose the settings in your slicer."
            case .complex: "Open this model in your slicer. Bomcad can re-slice a single STL with one filament and no custom placement or part settings."
            case .scripts: "This print uses external files or scripts. Review them in your slicer."
            case .failed: "Bambu Studio couldn’t slice this model. Check the plate and settings in your slicer."
            case .timeout: "Bambu Studio took too long to finish. Open the model in your slicer."
            case .output: "Bambu Studio didn’t produce a complete sliced plate. Open the model in your slicer."
            case .changed: "Bambu Studio changed the print settings. Check them in your slicer."
            }
        }
    }

    /// The caller owns the returned file's temporary folder. The project stays untouched.
    @concurrent static func slice(model: URL, previous: URL, studio: URL) async throws -> URL {
        try await slice(model: model, previous: previous) { folder, arguments in
            let identity = #"anchor apple generic and identifier "com.bambulab.bambu-studio" and certificate leaf[subject.OU] = "T3UBR9Y3B2""#
            var code: SecStaticCode?
            var requirement: SecRequirement?
            guard let executable = Bundle(url: studio)?.executableURL,
                  SecStaticCodeCreateWithPath(studio as CFURL, [], &code) == errSecSuccess, let code,
                  SecRequirementCreateWithString(identity as CFString, [], &requirement) == errSecSuccess, let requirement,
                  SecStaticCodeCheckValidity(code, SecCSFlags(rawValue: kSecCSDoNotValidateResources), requirement) == errSecSuccess
            else { throw Problem.unavailable }
            _ = try await run(executable, arguments, in: folder, timeout: .seconds(300))
        }
    }

    static func slice(model: URL, previous: URL, runStudio: @Sendable (URL, [String]) async throws -> Void) async throws -> URL {
        try Task.checkCancellation()
        guard model.pathExtension.lowercased() == "stl", previous.lastPathComponent.lowercased().hasSuffix(".gcode.3mf") else {
            throw Problem.complex
        }
        let files = FileManager.default
        let folder = files.temporaryDirectory.appending(path: "bomcad-slice-\(UUID().uuidString)", directoryHint: .isDirectory)
        try files.createDirectory(at: folder, withIntermediateDirectories: false, attributes: [.posixPermissions: 0o700])
        do {
            let source = folder.appending(component: model.lastPathComponent)
            let original = folder.appending(path: "previous.3mf")
            let output = folder.appending(path: "result.gcode.3mf")
            let data = folder.appending(path: "data")
            try files.createDirectory(at: data, withIntermediateDirectories: false)
            try files.copyItem(at: model, to: source)
            try files.copyItem(at: previous, to: original)

            let archive = Archive(file: original)
            try await archive.checkPlate()
            let settings = try await archive.member("Metadata/project_settings.config")
            let presets = try profiles(settings, in: folder)
            try Task.checkCancellation()
            try await runStudio(folder, [
                "--datadir", data.path, "--load-settings", presets,
                "--arrange", "1", "--orient", "0", "--ensure-on-bed", "--slice", "0",
                "--outputdir", folder.path, "--export-3mf", output.lastPathComponent, source.path,
            ])
            try Task.checkCancellation()
            let result = Archive(file: output)
            do {
                try await result.checkPlate()
                let saved = try await result.member("Metadata/project_settings.config")
                guard try canonical(saved) == canonical(settings) else { throw Problem.changed }
                let code = String(decoding: try await result.member("Metadata/plate_1.gcode", prefixOnly: true), as: UTF8.self)
                guard let layer = code.range(of: "\n; CHANGE_LAYER"),
                      code[layer.upperBound...].contains(#/\nG[123] [XY][^\n;]* E[0-9.]/#) else { throw Problem.output }
            } catch Problem.changed { throw Problem.changed }
            catch is CancellationError { throw CancellationError() }
            catch { throw Problem.output }
            return output
        } catch {
            try? files.removeItem(at: folder)
            throw error
        }
    }

    private static func canonical(_ data: Data) throws -> Data {
        try JSONSerialization.data(withJSONObject: JSONSerialization.jsonObject(with: data), options: .sortedKeys)
    }

    /// Studio accepts these as machine and process presets. The merged settings already
    /// carry the filament, so passing a separate filament preset would override it.
    static func profiles(_ data: Data, in folder: URL) throws -> String {
        guard var profile = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
              profile.allSatisfy({ key, value in
                  key.wholeMatch(of: #/[A-Za-z0-9_]+/#) != nil && (value is String || value is [String])
              }),
              profile["from"] as? String == "project",
              let printer = profile["printer_settings_id"] as? String, !printer.isEmpty,
              let process = profile["print_settings_id"] as? String, !process.isEmpty,
              let compatible = profile["print_compatible_printers"] as? [String], compatible.contains(printer),
              let filaments = profile["filament_settings_id"] as? [String], !filaments.isEmpty,
              let height = profile["layer_height"] as? String, (Double(height) ?? 0) > 0 else { throw Problem.settings }
        guard filaments.count == 1 else { throw Problem.complex }
        guard (profile["post_process"] as? [String]) == [],
              profile["include"] == nil, profile["inherits"] == nil,
              ["bed_custom_model", "bed_custom_texture", "template_custom_gcode"].allSatisfy({
                  profile[$0] == nil || profile[$0] as? String == ""
              }) else {
            throw Problem.scripts
        }
        profile["from"] = "system"
        profile["compatible_printers"] = compatible
        return try [("machine", printer), ("process", process)].map { type, name in
            profile["type"] = type
            profile["name"] = name
            let file = folder.appending(path: type + ".json")
            try JSONSerialization.data(withJSONObject: profile).write(to: file)
            return file.path
        }.joined(separator: ";")
    }

    private struct Archive {
        let file: URL

        func member(_ name: String, prefixOnly: Bool = false) async throws -> Data {
            try await run(URL(fileURLWithPath: "/usr/bin/unzip"), ["-p", file.path, name],
                          in: file.deletingLastPathComponent(), timeout: .seconds(15), limit: 1 << 20, prefixOnly: prefixOnly)
        }

        func checkPlate() async throws {
            let listing = try await run(URL(fileURLWithPath: "/usr/bin/unzip"), ["-Z1", file.path],
                                        in: file.deletingLastPathComponent(), timeout: .seconds(15), limit: 65536)
            let names = String(decoding: listing, as: UTF8.self).lowercased().split(separator: "\n")
            guard names.filter({ $0.hasSuffix(".gcode") }) == ["metadata/plate_1.gcode"],
                  names.filter({ $0.hasSuffix(".model") }).count == 2,
                  !names.contains(where: { $0.hasPrefix("metadata/layer_") || $0.hasPrefix("metadata/custom_gcode") })
            else { throw Problem.complex }
            let metadata = try await member("Metadata/model_settings.config")
            let model = try await member("3D/3dmodel.model")
            let config = try document(metadata)
            let geometry = try document(model)
            guard try config.nodes(forXPath: "/config/plate").count == 1,
                  try config.nodes(forXPath: "/config/plate/model_instance").count == 1,
                  try config.nodes(forXPath: "/config/object").count == 1,
                  try config.nodes(forXPath: "/config/object/part").count == 1,
                  try config.nodes(forXPath: "/config/object/part[@subtype='normal_part']").count == 1,
                  try config.nodes(forXPath: "/config/plate/metadata[@key='gcode_file' and @value='Metadata/plate_1.gcode']").count == 1,
                  try geometry.nodes(forXPath: "//*[local-name()='metadata' and @name='Application' and starts-with(., 'BambuStudio-')]").count == 1
            else { throw Problem.complex }
            let keys: Set<String> = ["name", "extruder", "source_file", "source_object_id", "source_volume_id",
                                     "source_offset_x", "source_offset_y", "source_offset_z", "matrix"]
            let overrides = try config.nodes(forXPath: "/config/object//metadata/@key").compactMap(\.stringValue)
            guard keys.isSuperset(of: overrides) else { throw Problem.complex }
            for element in ["component", "item"] {
                let instances = try geometry.nodes(forXPath: "//*[local-name()='\(element)']")
                guard instances.count == 1 else { throw Problem.complex }
                if let raw = try instances[0].nodes(forXPath: "@transform").first?.stringValue {
                    let values = raw.split(separator: " ").compactMap { Double($0) }
                    guard values.count == 12, values.prefix(9).elementsEqual([1, 0, 0, 0, 1, 0, 0, 0, 1]) else { throw Problem.complex }
                }
            }
        }

        private func document(_ data: Data) throws -> XMLDocument {
            guard let text = String(data: data, encoding: .utf8), !text.contains("<!"),
                  let xml = try? XMLDocument(xmlString: text, options: .nodeLoadExternalEntitiesNever) else { throw Problem.settings }
            return xml
        }
    }

    /// Read selected members through a bounded pipe. No member path is extracted to disk.
    private static func run(_ tool: URL, _ arguments: [String], in folder: URL, timeout: Duration,
                            limit: Int = 0, prefixOnly: Bool = false) async throws -> Data {
        try Task.checkCancellation()
        let process = Process()
        process.executableURL = tool
        process.arguments = arguments
        process.currentDirectoryURL = folder
        process.environment = ["HOME": folder.path, "TMPDIR": folder.path, "PATH": "/usr/bin:/bin"]
        process.standardInput = FileHandle.nullDevice
        process.standardError = FileHandle.nullDevice
        let pipe = limit > 0 ? Pipe() : nil
        if let pipe { process.standardOutput = pipe } else { process.standardOutput = FileHandle.nullDevice }
        let exited = DispatchSemaphore(value: 0)
        process.terminationHandler = { _ in exited.signal() }
        do { try process.run() } catch { throw Problem.unavailable }
        let deadline = ContinuousClock.now + timeout
        let watchdog = Task {
            try await Task.sleep(until: deadline, clock: .continuous)
            if process.isRunning { kill(process.processIdentifier, SIGKILL) }
        }
        defer { watchdog.cancel() }
        let bytes: Data = try await withTaskCancellationHandler {
            try await withCheckedThrowingContinuation { done in
                DispatchQueue.global(qos: .userInitiated).async {
                    done.resume(with: Result {
                        var bytes = Data()
                        defer { exited.wait() }
                        if let reader = pipe?.fileHandleForReading {
                            defer { try? reader.close() }
                            while let chunk = try reader.read(upToCount: 65536), !chunk.isEmpty {
                                bytes.append(chunk)
                                if bytes.count > limit {
                                    guard prefixOnly else { throw Problem.settings }
                                    return bytes.prefix(limit)
                                }
                            }
                        }
                        return bytes
                    })
                }
            }
        } onCancel: {
            if process.isRunning { process.terminate() }
        }
        try Task.checkCancellation()
        guard ContinuousClock.now < deadline else { throw Problem.timeout }
        guard process.terminationStatus == 0 || (prefixOnly && bytes.count == limit) else {
            throw limit > 0 ? Problem.settings : Problem.failed
        }
        return bytes
    }
}
