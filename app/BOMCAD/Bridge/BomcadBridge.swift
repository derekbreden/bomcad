import AppKit
import BomcadFFI
import CoreServices
import Foundation
import Observation
import simd
import UniformTypeIdentifiers

// MARK: - Bridge Errors

public enum BomcadBridgeError: LocalizedError, Sendable {
    case failedToOpenSample
    case failedToOpenFolder(String)
    case nullResponse(String)
    case coreError(String)
    case decodingFailed(context: String, underlying: String)

    public var errorDescription: String? {
        switch self {
        case .failedToOpenSample:
            return "Could not open the built-in BOMCAD sample project."
        case .failedToOpenFolder(let path):
            return "Could not open project folder at \(path)."
        case .nullResponse(let operation):
            return "Core returned no data for \(operation)."
        case .coreError(let message):
            return message
        case .decodingFailed(let context, let underlying):
            return "Failed to decode \(context): \(underlying)"
        }
    }
}

// MARK: - Managed GPU Buffer Boxes

/// Swift-friendly metadata snapshot for a single mesh inside `SceneBuffersBox`.
public struct MeshDescriptor: Identifiable, Hashable, Sendable {
    public let meshIndex: Int
    public let id: String
    public let name: String
    public let bodyName: String
    public let materialId: String?
    public let colorRGBA: SIMD4<Float>
    public let roughness: Float
    public let metalness: Float
    public let modelMatrix: simd_float4x4
    public let boundsMin: SIMD3<Float>
    public let boundsMax: SIMD3<Float>
    public let vertexCount: Int
    public let indexCount: Int
    public let edgeVertexCount: Int

    public var triangleCount: Int { indexCount / 3 }
    public var center: SIMD3<Float> { (boundsMin + boundsMax) * 0.5 }
    public var size: SIMD3<Float> { simd_max(boundsMax - boundsMin, SIMD3<Float>(repeating: 0)) }

    public func hash(into hasher: inout Hasher) {
        hasher.combine(meshIndex)
        hasher.combine(id)
        hasher.combine(name)
        hasher.combine(bodyName)
        hasher.combine(materialId)
        hasher.combine(colorRGBA)
        hasher.combine(roughness)
        hasher.combine(metalness)
        hasher.combine(modelMatrix.columns.0)
        hasher.combine(modelMatrix.columns.1)
        hasher.combine(modelMatrix.columns.2)
        hasher.combine(modelMatrix.columns.3)
        hasher.combine(boundsMin)
        hasher.combine(boundsMax)
        hasher.combine(vertexCount)
        hasher.combine(indexCount)
        hasher.combine(edgeVertexCount)
    }
}

/// RAII wrapper owning a `BomcadSceneBuffers*` returned by `bomcad_load_scene`.
/// Calls `bomcad_scene_free` automatically in `deinit`.
public nonisolated final class SceneBuffersBox: @unchecked Sendable {
    private let rawPointer: UnsafeMutablePointer<BomcadSceneBuffers>

    public let modelKey: String
    public let sha256: String
    public let meshCount: Int
    public let totalTriangles: Int
    public let totalVertices: Int
    public let sceneMin: SIMD3<Float>
    public let sceneMax: SIMD3<Float>
    public let meshDescriptors: [MeshDescriptor]

    public var pointer: UnsafePointer<BomcadSceneBuffers> {
        UnsafePointer(rawPointer)
    }

    public var raw: BomcadSceneBuffers {
        rawPointer.pointee
    }

    public var sceneCenter: SIMD3<Float> {
        (sceneMin + sceneMax) * 0.5
    }

    public var sceneSize: SIMD3<Float> {
        simd_max(sceneMax - sceneMin, SIMD3<Float>(repeating: 0))
    }

    public var sceneRadius: Float {
        max(simd_length(sceneSize) * 0.5, 1.0)
    }

    /// Zero-copy view over C mesh buffers (valid for the lifetime of this box).
    public var meshesBuffer: UnsafeBufferPointer<BomcadMeshBuffer> {
        let count = Int(rawPointer.pointee.mesh_count)
        guard count > 0, let base = rawPointer.pointee.meshes else {
            return UnsafeBufferPointer(start: nil, count: 0)
        }
        return UnsafeBufferPointer(start: base, count: count)
    }

    public func mesh(at index: Int) -> BomcadMeshBuffer? {
        let buf = meshesBuffer
        guard index >= 0 && index < buf.count else { return nil }
        return buf[index]
    }

    init(takingOwnership ptr: UnsafeMutablePointer<BomcadSceneBuffers>) {
        self.rawPointer = ptr
        let scene = ptr.pointee
        self.modelKey = scene.model_key.map { String(cString: $0) } ?? ""
        self.sha256 = scene.sha256.map { String(cString: $0) } ?? ""
        self.meshCount = Int(scene.mesh_count)
        self.totalTriangles = Int(scene.total_triangles)
        self.totalVertices = Int(scene.total_vertices)
        self.sceneMin = SIMD3<Float>(scene.scene_min.0, scene.scene_min.1, scene.scene_min.2)
        self.sceneMax = SIMD3<Float>(scene.scene_max.0, scene.scene_max.1, scene.scene_max.2)

        var descriptors: [MeshDescriptor] = []
        if scene.mesh_count > 0, let base = scene.meshes {
            descriptors.reserveCapacity(Int(scene.mesh_count))
            for idx in 0..<Int(scene.mesh_count) {
                let mesh = base[idx]
                let id = mesh.id.map { String(cString: $0) } ?? "mesh-\(idx)"
                let name = mesh.name.map { String(cString: $0) } ?? id
                let bodyName = mesh.body_name.map { String(cString: $0) } ?? name
                let materialId = mesh.material_id.map { String(cString: $0) }
                let m = mesh.model_matrix
                let matrix = simd_float4x4(columns: (
                    SIMD4<Float>(m.0, m.1, m.2, m.3),
                    SIMD4<Float>(m.4, m.5, m.6, m.7),
                    SIMD4<Float>(m.8, m.9, m.10, m.11),
                    SIMD4<Float>(m.12, m.13, m.14, m.15)
                ))
                descriptors.append(
                    MeshDescriptor(
                        meshIndex: idx,
                        id: id,
                        name: name,
                        bodyName: bodyName,
                        materialId: materialId,
                        colorRGBA: SIMD4<Float>(mesh.color_rgba.0, mesh.color_rgba.1, mesh.color_rgba.2, mesh.color_rgba.3),
                        roughness: mesh.roughness,
                        metalness: mesh.metalness,
                        modelMatrix: matrix,
                        boundsMin: SIMD3<Float>(mesh.bounds_min.0, mesh.bounds_min.1, mesh.bounds_min.2),
                        boundsMax: SIMD3<Float>(mesh.bounds_max.0, mesh.bounds_max.1, mesh.bounds_max.2),
                        vertexCount: Int(mesh.vertex_count),
                        indexCount: Int(mesh.index_count),
                        edgeVertexCount: Int(mesh.edge_vertex_count)
                    )
                )
            }
        }
        self.meshDescriptors = descriptors
    }

    deinit {
        bomcad_scene_free(rawPointer)
    }
}

/// RAII wrapper owning a `BomcadPrintBuffers*` returned by `bomcad_load_print_playback`.
/// Calls `bomcad_print_free` automatically in `deinit`.
public nonisolated final class PrintBuffersBox: @unchecked Sendable {
    private let rawPointer: UnsafeMutablePointer<BomcadPrintBuffers>

    public let bedWidth: Float
    public let bedDepth: Float
    public let totalSeconds: Float
    public let defaultSpeed: Float
    public let sampleInterval: Float
    public let firstLayer: UInt32
    public let lastLayer: UInt32
    public let boundsMin: SIMD3<Float>
    public let boundsMax: SIMD3<Float>
    public let roadCount: Int
    public let trackCount: Int
    public let metadataJSON: String
    public let metadata: PrintPlaybackMetadata?

    public var pointer: UnsafePointer<BomcadPrintBuffers> {
        UnsafePointer(rawPointer)
    }

    public var raw: BomcadPrintBuffers {
        rawPointer.pointee
    }

    /// Zero-copy view over extruded print road instances (valid for the lifetime of this box).
    public var roadsBuffer: UnsafeBufferPointer<BomcadRoadInstance> {
        let count = Int(rawPointer.pointee.road_count)
        guard count > 0, let base = rawPointer.pointee.roads else {
            return UnsafeBufferPointer(start: nil, count: 0)
        }
        return UnsafeBufferPointer(start: base, count: count)
    }

    /// Zero-copy view over nozzle track samples (valid for the lifetime of this box).
    public var trackBuffer: UnsafeBufferPointer<BomcadTrackSample> {
        let count = Int(rawPointer.pointee.track_count)
        guard count > 0, let base = rawPointer.pointee.track else {
            return UnsafeBufferPointer(start: nil, count: 0)
        }
        return UnsafeBufferPointer(start: base, count: count)
    }

    init(takingOwnership ptr: UnsafeMutablePointer<BomcadPrintBuffers>) {
        self.rawPointer = ptr
        let buf = ptr.pointee
        self.bedWidth = buf.bed_width
        self.bedDepth = buf.bed_depth
        self.totalSeconds = buf.total_seconds
        self.defaultSpeed = buf.default_speed
        self.sampleInterval = buf.sample_interval
        self.firstLayer = buf.first_layer
        self.lastLayer = buf.last_layer
        self.boundsMin = SIMD3<Float>(buf.bounds_min.0, buf.bounds_min.1, buf.bounds_min.2)
        self.boundsMax = SIMD3<Float>(buf.bounds_max.0, buf.bounds_max.1, buf.bounds_max.2)
        self.roadCount = Int(buf.road_count)
        self.trackCount = Int(buf.track_count)
        let rawMeta = buf.metadata_json.map { String(cString: $0) } ?? ""
        self.metadataJSON = rawMeta
        if let data = rawMeta.data(using: .utf8), !rawMeta.isEmpty {
            self.metadata = try? JSONDecoder().decode(PrintPlaybackMetadata.self, from: data)
        } else {
            self.metadata = nil
        }
    }

    deinit {
        bomcad_print_free(rawPointer)
    }
}

// MARK: - C Callback Trampoline for Embedded MCP Server

private nonisolated final class McpCallbackBox: @unchecked Sendable {
    let onEvent: @Sendable (AgentUiEvent) -> Void

    init(onEvent: @escaping @Sendable (AgentUiEvent) -> Void) {
        self.onEvent = onEvent
    }
}

private nonisolated let bomcadMcpCallbackTrampoline: BomcadUiCallback = { eventJsonPtr, userData in
    guard let eventJsonPtr, let userData else { return }
    let rawJSON = String(cString: eventJsonPtr)
    let box = Unmanaged<McpCallbackBox>.fromOpaque(userData).takeUnretainedValue()
    guard let data = rawJSON.data(using: .utf8) else { return }
    if let decoded = try? JSONDecoder().decode(AgentUiEvent.self, from: data) {
        box.onEvent(decoded)
    } else {
        box.onEvent(AgentUiEvent(kind: "toast", message: rawJSON))
    }
}

// MARK: - Safe Core Session Handle

/// Thread-safe RAII wrapper around `BomcadSession*` from `libbomcad_ffi`.
public nonisolated final class BomcadCoreHandle: @unchecked Sendable {
    private let session: OpaquePointer
    private let lock = NSRecursiveLock()
    private var mcpCallbackRetained: Unmanaged<McpCallbackBox>?

    private init(session: OpaquePointer) {
        self.session = session
    }

    deinit {
        lock.lock()
        bomcad_mcp_stop(session)
        mcpCallbackRetained?.release()
        mcpCallbackRetained = nil
        bomcad_free(session)
        lock.unlock()
    }

    // MARK: Session Creation & Reload

    public static func openSample() throws -> BomcadCoreHandle {
        guard let ptr = bomcad_open_sample() else {
            throw BomcadBridgeError.failedToOpenSample
        }
        return BomcadCoreHandle(session: ptr)
    }

    public static func openFolder(path: String) throws -> BomcadCoreHandle {
        let ptr: OpaquePointer? = path.withCString { cPath in
            bomcad_open_folder(cPath)
        }
        guard let ptr else {
            throw BomcadBridgeError.failedToOpenFolder(path)
        }
        return BomcadCoreHandle(session: ptr)
    }

    @discardableResult
    public func reload() throws -> String {
        try withLock {
            try takeRequiredString(bomcad_reload(session), operation: "bomcad_reload")
        }
    }

    // MARK: JSON Queries

    public func getOverview() throws -> ProjectOverview {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_overview_json(session), operation: "bomcad_get_overview_json")
        }
        return try decodeJSON(raw, as: ProjectOverview.self, context: "ProjectOverview")
    }

    public func getParts() throws -> PartsResponse {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_parts_json(session), operation: "bomcad_get_parts_json")
        }
        return try decodeJSON(raw, as: PartsResponse.self, context: "PartsResponse")
    }

    public func getChanges() throws -> [ChangeEntry] {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_changes_json(session), operation: "bomcad_get_changes_json")
        }
        return try decodeListOrWrapped(raw, wrapperKeys: ["changes", "items"], as: ChangeEntry.self, context: "Changes")
    }

    public func getGuides() throws -> [GuideDocument] {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_guides_json(session), operation: "bomcad_get_guides_json")
        }
        return try decodeListOrWrapped(raw, wrapperKeys: ["guides", "documents", "items"], as: GuideDocument.self, context: "Guides")
    }

    public func getCost(finish: String? = nil, horizon: UInt32 = 5) throws -> CostDashboard {
        let raw = try withLock {
            try withOptionalCString(finish) { cFinish in
                try takeRequiredString(
                    bomcad_get_cost_json(session, cFinish, horizon),
                    operation: "bomcad_get_cost_json"
                )
            }
        }
        return try decodeJSON(raw, as: CostDashboard.self, context: "CostDashboard")
    }

    public func getBuild(
        materialId: String? = nil,
        quantity: UInt32 = 1,
        finish: String? = nil
    ) throws -> BuildPlanResponse {
        let raw = try withLock {
            try withOptionalCString(materialId) { cMaterial in
                try withOptionalCString(finish) { cFinish in
                    try takeRequiredString(
                        bomcad_get_build_json(session, cMaterial, quantity, cFinish),
                        operation: "bomcad_get_build_json"
                    )
                }
            }
        }
        return try decodeJSON(raw, as: BuildPlanResponse.self, context: "BuildPlanResponse")
    }

    public func getPlates() throws -> [PlateSummary] {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_plates_json(session), operation: "bomcad_get_plates_json")
        }
        return try decodeListOrWrapped(raw, wrapperKeys: ["plates", "items"], as: PlateSummary.self, context: "Plates")
    }

    public func getFits() throws -> [FitItem] {
        let raw = try withLock {
            try takeRequiredString(bomcad_get_fits_json(session), operation: "bomcad_get_fits_json")
        }
        return try decodeListOrWrapped(raw, wrapperKeys: ["fits", "items"], as: FitItem.self, context: "Fits")
    }

    public func computeFit(
        modelKey: String,
        solidA: String,
        solidB: String,
        motion: String = "slip"
    ) throws -> ComputedFitResult {
        let raw = try withLock {
            try modelKey.withCString { cModel in
                try solidA.withCString { cA in
                    try solidB.withCString { cB in
                        try motion.withCString { cMotion in
                            try takeRequiredString(
                                bomcad_compute_fit_json(session, cModel, cA, cB, cMotion),
                                operation: "bomcad_compute_fit_json"
                            )
                        }
                    }
                }
            }
        }
        return try decodeJSON(raw, as: ComputedFitResult.self, context: "ComputedFitResult")
    }

    public func pickRay(
        modelKey: String,
        origin: SIMD3<Float>,
        direction: SIMD3<Float>
    ) throws -> PickRayResult? {
        let raw = try withLock {
            try modelKey.withCString { cModel in
                try takeRequiredString(
                    bomcad_pick_ray_json(
                        session,
                        cModel,
                        origin.x, origin.y, origin.z,
                        direction.x, direction.y, direction.z
                    ),
                    operation: "bomcad_pick_ray_json"
                )
            }
        }
        let trimmed = raw.trimmingCharacters(in: .whitespacesAndNewlines)
        if trimmed.isEmpty || trimmed == "null" || trimmed == "{}" {
            return nil
        }
        let result = try decodeJSON(trimmed, as: PickRayResult.self, context: "PickRayResult")
        return result.solid.isEmpty ? nil : result
    }

    public func section(
        modelKey: String,
        normal: SIMD3<Float>,
        offsetMm: Float
    ) throws -> SectionResult {
        let raw = try withLock {
            try modelKey.withCString { cModel in
                try takeRequiredString(
                    bomcad_section_json(session, cModel, normal.x, normal.y, normal.z, offsetMm),
                    operation: "bomcad_section_json"
                )
            }
        }
        return try decodeJSON(raw, as: SectionResult.self, context: "SectionResult")
    }

    public func search(
        query: String,
        category: String? = nil,
        limit: UInt32 = 50
    ) throws -> SearchResponse {
        let raw = try withLock {
            try query.withCString { cQuery in
                try withOptionalCString(category) { cCategory in
                    try takeRequiredString(
                        bomcad_search_json(session, cQuery, cCategory, limit),
                        operation: "bomcad_search_json"
                    )
                }
            }
        }
        return try decodeJSON(raw, as: SearchResponse.self, context: "SearchResponse")
    }

    public func runChecks() throws -> ChecksReport {
        let raw = try withLock {
            try takeRequiredString(bomcad_run_checks_json(session), operation: "bomcad_run_checks_json")
        }
        return try decodeJSON(raw, as: ChecksReport.self, context: "ChecksReport")
    }

    public func recordStockEvent(_ input: StockEventInput) throws -> StockEventResult {
        let encoder = JSONEncoder()
        let encoded = try encoder.encode(input)
        guard let jsonString = String(data: encoded, encoding: .utf8) else {
            throw BomcadBridgeError.coreError("Failed to serialize stock event JSON.")
        }
        return try recordStockEvent(rawJSON: jsonString)
    }

    public func recordStockEvent(rawJSON: String) throws -> StockEventResult {
        let raw = try withLock {
            try rawJSON.withCString { cJSON in
                try takeRequiredString(
                    bomcad_record_stock_event_json(session, cJSON),
                    operation: "bomcad_record_stock_event_json"
                )
            }
        }
        return try decodeJSON(raw, as: StockEventResult.self, context: "StockEventResult")
    }

    // MARK: GPU Buffers

    public func loadScene(modelKey: String) -> SceneBuffersBox? {
        withLock {
            let ptr: UnsafeMutablePointer<BomcadSceneBuffers>? = modelKey.withCString { cKey in
                bomcad_load_scene(session, cKey)
            }
            guard let ptr else { return nil }
            return SceneBuffersBox(takingOwnership: ptr)
        }
    }

    public func loadPrintPlayback(plateOrMaterialId: String) -> PrintBuffersBox? {
        withLock {
            let ptr: UnsafeMutablePointer<BomcadPrintBuffers>? = plateOrMaterialId.withCString { cId in
                bomcad_load_print_playback(session, cId)
            }
            guard let ptr else { return nil }
            return PrintBuffersBox(takingOwnership: ptr)
        }
    }

    // MARK: Headless PNG & Finder Quick Look

    public func renderPNG(modelKey: String, optionsJSON: String? = nil) -> Data? {
        withLock {
            var outLen: Int = 0
            let ptr: UnsafeMutablePointer<UInt8>? = modelKey.withCString { cKey in
                withOptionalCString(optionsJSON) { cOpts in
                    bomcad_render_png(session, cKey, cOpts, &outLen)
                }
            }
            guard let ptr else { return nil }
            defer { bomcad_bytes_free(ptr, outLen) }
            guard outLen > 0 else { return nil }
            return Data(bytes: ptr, count: outLen)
        }
    }

    public static func quickLookPNG(filePath: String, width: UInt32, height: UInt32) -> Data? {
        var outLen: Int = 0
        let ptr: UnsafeMutablePointer<UInt8>? = filePath.withCString { cPath in
            bomcad_quicklook_png(cPath, width, height, &outLen)
        }
        guard let ptr else { return nil }
        defer { bomcad_bytes_free(ptr, outLen) }
        guard outLen > 0 else { return nil }
        return Data(bytes: ptr, count: outLen)
    }

    // MARK: Embedded MCP Server

    @discardableResult
    public func startMcp(
        port: UInt16 = 0,
        onEvent: @escaping @Sendable (AgentUiEvent) -> Void
    ) -> UInt16 {
        withLock {
            bomcad_mcp_stop(session)
            mcpCallbackRetained?.release()
            mcpCallbackRetained = nil

            let box = McpCallbackBox(onEvent: onEvent)
            let retained = Unmanaged.passRetained(box)
            let boundPort = bomcad_mcp_start(
                session,
                port,
                bomcadMcpCallbackTrampoline,
                retained.toOpaque()
            )
            if boundPort == 0 {
                retained.release()
                return 0
            }
            mcpCallbackRetained = retained
            return boundPort
        }
    }

    public func stopMcp() {
        withLock {
            bomcad_mcp_stop(session)
            mcpCallbackRetained?.release()
            mcpCallbackRetained = nil
        }
    }

    public func getMcpStatus() throws -> McpStatus {
        let raw = try withLock {
            try takeRequiredString(bomcad_mcp_status_json(session), operation: "bomcad_mcp_status_json")
        }
        return try decodeJSON(raw, as: McpStatus.self, context: "McpStatus")
    }

    // MARK: Private FFI Helpers

    private func withLock<R>(_ body: () throws -> R) rethrows -> R {
        lock.lock()
        defer { lock.unlock() }
        return try body()
    }

    private func takeRequiredString(_ ptr: UnsafeMutablePointer<CChar>?, operation: String) throws -> String {
        guard let ptr else {
            throw BomcadBridgeError.nullResponse(operation)
        }
        defer { bomcad_string_free(ptr) }
        return String(cString: ptr)
    }

    private func withOptionalCString<R>(_ string: String?, _ body: (UnsafePointer<CChar>?) throws -> R) rethrows -> R {
        if let string {
            return try string.withCString { try body($0) }
        }
        return try body(nil)
    }

    private func checkForCoreError(in data: Data) throws {
        struct ErrorEnvelope: Decodable {
            let error: String?
        }
        if let envelope = try? JSONDecoder().decode(ErrorEnvelope.self, from: data),
           let message = envelope.error,
           !message.isEmpty {
            // Only treat as fatal error when the JSON object is solely an error response.
            if let obj = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
               obj.count <= 2,
               obj["error"] != nil,
               obj["running"] == nil {
                throw BomcadBridgeError.coreError(message)
            }
        }
    }

    private func decodeJSON<T: Decodable>(_ raw: String, as type: T.Type, context: String) throws -> T {
        guard let data = raw.data(using: .utf8) else {
            throw BomcadBridgeError.decodingFailed(context: context, underlying: "Invalid UTF-8")
        }
        try checkForCoreError(in: data)
        do {
            return try JSONDecoder().decode(T.self, from: data)
        } catch {
            throw BomcadBridgeError.decodingFailed(context: context, underlying: error.localizedDescription)
        }
    }

    private func decodeListOrWrapped<T: Decodable>(
        _ raw: String,
        wrapperKeys: [String],
        as type: T.Type,
        context: String
    ) throws -> [T] {
        guard let data = raw.data(using: .utf8) else {
            throw BomcadBridgeError.decodingFailed(context: context, underlying: "Invalid UTF-8")
        }
        try checkForCoreError(in: data)
        let decoder = JSONDecoder()
        if let list = try? decoder.decode([T].self, from: data) {
            return list
        }
        do {
            decoder.userInfo[WrappedArrayEnvelope<T>.keysUserInfoKey] = wrapperKeys
            let wrapped = try decoder.decode(WrappedArrayEnvelope<T>.self, from: data)
            return wrapped.values
        } catch {
            throw BomcadBridgeError.decodingFailed(context: context, underlying: error.localizedDescription)
        }
    }
}

private struct WrappedArrayEnvelope<Element: Decodable>: Decodable {
    static var keysUserInfoKey: CodingUserInfoKey {
        CodingUserInfoKey(rawValue: "com.bomcad.wrappedArrayKeys")!
    }

    let values: [Element]

    init(from decoder: Decoder) throws {
        let c = try decoder.container(keyedBy: FlexibleKey.self)
        let preferred = (decoder.userInfo[Self.keysUserInfoKey] as? [String]) ?? []
        let candidates = preferred + ["changes", "guides", "documents", "plates", "fits", "items", "data", "results"]
        for key in candidates {
            if let decoded = try? c.decodeIfPresent([Element].self, forKey: FlexibleKey(key)) {
                self.values = decoded
                return
            }
        }
        self.values = []
    }
}

// MARK: - Live FSEvents Folder Watcher

private nonisolated final class FolderWatcherContext: @unchecked Sendable {
    let queue: DispatchQueue
    let debounceInterval: TimeInterval
    let onChange: @MainActor @Sendable ([String]) -> Void

    private var pendingPaths: Set<String> = []
    private var pendingWorkItem: DispatchWorkItem?
    private var isStopped = false

    init(
        queue: DispatchQueue,
        debounceInterval: TimeInterval,
        onChange: @escaping @MainActor @Sendable ([String]) -> Void
    ) {
        self.queue = queue
        self.debounceInterval = debounceInterval
        self.onChange = onChange
    }

    func enqueue(paths: [String]) {
        guard !isStopped else { return }
        let relevant = paths.filter { !Self.shouldIgnore(path: $0) }
        guard !relevant.isEmpty else { return }

        for p in relevant {
            pendingPaths.insert(p)
        }

        pendingWorkItem?.cancel()
        let work = DispatchWorkItem { [weak self] in
            guard let self, !self.isStopped else { return }
            let changed = Array(self.pendingPaths).sorted()
            self.pendingPaths.removeAll()
            self.pendingWorkItem = nil
            guard !changed.isEmpty else { return }
            let callback = self.onChange
            Task { @MainActor in
                callback(changed)
            }
        }
        pendingWorkItem = work
        queue.asyncAfter(deadline: .now() + debounceInterval, execute: work)
    }

    nonisolated func markStopped() {
        isStopped = true
        pendingWorkItem?.cancel()
        pendingWorkItem = nil
        pendingPaths.removeAll()
    }

    static func shouldIgnore(path: String) -> Bool {
        let normalized = path.replacingOccurrences(of: "\\", with: "/")
        let components = normalized.split(separator: "/")
        for segment in components {
            if segment == ".git" || segment == ".bomcad-cache" || segment == "target" || segment == "node_modules" {
                return true
            }
        }
        let lower = (normalized as NSString).lastPathComponent.lowercased()
        if lower == ".ds_store"
            || lower.hasSuffix(".tmp")
            || lower.hasSuffix(".lock")
            || lower.hasSuffix(".swp")
            || lower.hasSuffix("~") {
            return true
        }
        return false
    }
}

private nonisolated let bomcadFSEventsCallback: FSEventStreamCallback = { (
    _,
    clientCallBackInfo,
    _,
    eventPaths,
    _,
    _
) in
    guard let clientCallBackInfo else { return }
    let ctx = Unmanaged<FolderWatcherContext>.fromOpaque(clientCallBackInfo).takeUnretainedValue()
    let paths = unsafeBitCast(eventPaths, to: NSArray.self) as? [String] ?? []
    ctx.enqueue(paths: paths)
}

/// Debounced macOS FSEvents watcher that notifies `MainActor` whenever project files change.
public nonisolated final class FolderWatcher: @unchecked Sendable {
    public let watchedPath: String

    private let queue: DispatchQueue
    private let context: FolderWatcherContext
    private let lock = NSLock()
    private var stream: FSEventStreamRef?

    public init(
        path: String,
        debounceInterval: TimeInterval = 0.5,
        onChange: @escaping @MainActor @Sendable ([String]) -> Void
    ) {
        self.watchedPath = path
        let serialQueue = DispatchQueue(label: "com.bomcad.fsevents.\(UUID().uuidString)", qos: .utility)
        self.queue = serialQueue
        self.context = FolderWatcherContext(
            queue: serialQueue,
            debounceInterval: debounceInterval,
            onChange: onChange
        )
        start()
    }

    public convenience init(
        path: String,
        debounceInterval: TimeInterval = 0.5,
        onChange: @escaping @MainActor @Sendable () -> Void
    ) {
        self.init(path: path, debounceInterval: debounceInterval) { _ in
            onChange()
        }
    }

    deinit {
        stop()
    }

    private func start() {
        lock.lock()
        defer { lock.unlock() }
        guard stream == nil else { return }

        let pathsToWatch = [watchedPath] as CFArray
        var fsContext = FSEventStreamContext(
            version: 0,
            info: Unmanaged.passUnretained(context).toOpaque(),
            retain: { ptr in
                guard let ptr else { return nil }
                _ = Unmanaged<FolderWatcherContext>.fromOpaque(ptr).retain()
                return ptr
            },
            release: { ptr in
                guard let ptr else { return }
                Unmanaged<FolderWatcherContext>.fromOpaque(ptr).release()
            },
            copyDescription: nil
        )

        let flags = FSEventStreamCreateFlags(
            kFSEventStreamCreateFlagUseCFTypes
            | kFSEventStreamCreateFlagFileEvents
            | kFSEventStreamCreateFlagNoDefer
        )

        guard let created = FSEventStreamCreate(
            kCFAllocatorDefault,
            bomcadFSEventsCallback,
            &fsContext,
            pathsToWatch,
            FSEventStreamEventId(kFSEventStreamEventIdSinceNow),
            0.25,
            flags
        ) else {
            return
        }

        FSEventStreamSetDispatchQueue(created, queue)
        FSEventStreamStart(created)
        stream = created
    }

    nonisolated public func stop() {
        lock.lock()
        let activeStream = stream
        stream = nil
        lock.unlock()

        queue.async { [context] in
            context.markStopped()
        }

        if let activeStream {
            FSEventStreamStop(activeStream)
            FSEventStreamInvalidate(activeStream)
            FSEventStreamRelease(activeStream)
        }
    }
}

// MARK: - Recent Projects & Security-Scoped Bookmarks

private final class SecurityScopeToken: @unchecked Sendable {
    let url: URL
    private let didStartAccess: Bool

    init(url: URL) {
        self.url = url
        self.didStartAccess = url.startAccessingSecurityScopedResource()
    }

    deinit {
        if didStartAccess {
            url.stopAccessingSecurityScopedResource()
        }
    }
}

@Observable
@MainActor
public final class RecentProjectsStore {
    private static let defaultsKey = "com.bomcad.recentProjects.v1"
    private static let maxEntries = 12

    public private(set) var entries: [RecentProjectEntry] = []
    private var activeScopeToken: SecurityScopeToken?

    public init() {
        load()
    }

    public func recordOpened(url: URL, displayName: String? = nil) {
        let standardized = url.standardizedFileURL
        let path = standardized.path
        let name = (displayName?.isEmpty == false ? displayName! : standardized.lastPathComponent)
        let bookmark = Self.createBookmark(for: standardized)

        entries.removeAll { $0.path == path }
        entries.insert(
            RecentProjectEntry(
                path: path,
                name: name,
                bookmarkData: bookmark,
                lastOpenedAt: Date()
            ),
            at: 0
        )
        if entries.count > Self.maxEntries {
            entries = Array(entries.prefix(Self.maxEntries))
        }
        save()
    }

    /// Resolves a recent project bookmark and activates its security-scoped resource access if applicable.
    public func resolveAndActivate(_ entry: RecentProjectEntry) -> URL? {
        if let data = entry.bookmarkData {
            var isStale = false
            if let scopedURL = try? URL(
                resolvingBookmarkData: data,
                options: [.withSecurityScope],
                relativeTo: nil,
                bookmarkDataIsStale: &isStale
            ) {
                activeScopeToken = SecurityScopeToken(url: scopedURL)
                if isStale {
                    recordOpened(url: scopedURL, displayName: entry.name)
                }
                return scopedURL
            }
            if let plainURL = try? URL(
                resolvingBookmarkData: data,
                options: [],
                relativeTo: nil,
                bookmarkDataIsStale: &isStale
            ) {
                activeScopeToken = SecurityScopeToken(url: plainURL)
                if isStale {
                    recordOpened(url: plainURL, displayName: entry.name)
                }
                return plainURL
            }
        }

        let fallbackURL = URL(fileURLWithPath: entry.path, isDirectory: true)
        if FileManager.default.fileExists(atPath: fallbackURL.path) {
            activeScopeToken = SecurityScopeToken(url: fallbackURL)
            return fallbackURL
        }
        return nil
    }

    /// Activates security-scoped access for a newly selected URL (e.g. from `NSOpenPanel`).
    public func activateAccess(for url: URL) {
        activeScopeToken = SecurityScopeToken(url: url)
    }

    public func releaseActiveAccess() {
        activeScopeToken = nil
    }

    public func remove(path: String) {
        entries.removeAll { $0.path == path }
        save()
    }

    public func clearAll() {
        entries.removeAll()
        save()
    }

    private func load() {
        guard let data = UserDefaults.standard.data(forKey: Self.defaultsKey),
              let decoded = try? JSONDecoder().decode([RecentProjectEntry].self, from: data) else {
            entries = []
            return
        }
        entries = decoded.sorted { $0.lastOpenedAt > $1.lastOpenedAt }
    }

    private func save() {
        if let data = try? JSONEncoder().encode(entries) {
            UserDefaults.standard.set(data, forKey: Self.defaultsKey)
        }
    }

    private static func createBookmark(for url: URL) -> Data? {
        if let scoped = try? url.bookmarkData(
            options: [.withSecurityScope],
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        ) {
            return scoped
        }
        return try? url.bookmarkData(
            options: [],
            includingResourceValuesForKeys: nil,
            relativeTo: nil
        )
    }
}

// MARK: - External App Launcher (Bambu Studio, OrcaSlicer, Finder, Save PNG)

@MainActor
public enum ExternalAppLauncher {
    private static var bambuCandidates: [URL] {
        [
            URL(fileURLWithPath: "/Applications/BambuStudio.app"),
            FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications/BambuStudio.app")
        ]
    }

    private static var orcaCandidates: [URL] {
        [
            URL(fileURLWithPath: "/Applications/OrcaSlicer.app"),
            FileManager.default.homeDirectoryForCurrentUser.appendingPathComponent("Applications/OrcaSlicer.app")
        ]
    }

    public static var detectedSlicerName: String {
        if bambuCandidates.contains(where: { FileManager.default.fileExists(atPath: $0.path) }) {
            return "Bambu Studio"
        }
        if orcaCandidates.contains(where: { FileManager.default.fileExists(atPath: $0.path) }) {
            return "OrcaSlicer"
        }
        return "Default Slicer"
    }

    /// Opens a `.3mf` or `.stl` file in Bambu Studio (preferred), falling back to OrcaSlicer, then default macOS handler.
    @discardableResult
    public static func openInSlicer(filePath: String) -> String {
        let fileURL = URL(fileURLWithPath: filePath)
        guard FileManager.default.fileExists(atPath: fileURL.path) else {
            return "File not found: \(fileURL.lastPathComponent)"
        }

        let config = NSWorkspace.OpenConfiguration()
        config.activates = true

        if let bambuURL = bambuCandidates.first(where: { FileManager.default.fileExists(atPath: $0.path) }) {
            NSWorkspace.shared.open([fileURL], withApplicationAt: bambuURL, configuration: config, completionHandler: nil)
            return "Opened in Bambu Studio"
        }

        if let orcaURL = orcaCandidates.first(where: { FileManager.default.fileExists(atPath: $0.path) }) {
            NSWorkspace.shared.open([fileURL], withApplicationAt: orcaURL, configuration: config, completionHandler: nil)
            return "Opened in OrcaSlicer"
        }

        if NSWorkspace.shared.open(fileURL) {
            return "Opened \(fileURL.lastPathComponent)"
        }
        return "Could not open \(fileURL.lastPathComponent)"
    }

    public static func revealInFinder(path: String) {
        let url = URL(fileURLWithPath: path)
        if FileManager.default.fileExists(atPath: url.path) {
            NSWorkspace.shared.activateFileViewerSelecting([url])
        } else {
            let parent = url.deletingLastPathComponent()
            if FileManager.default.fileExists(atPath: parent.path) {
                NSWorkspace.shared.open(parent)
            }
        }
    }

    @discardableResult
    public static func savePNGDialog(data: Data, suggestedName: String) -> URL? {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.png]
        panel.canCreateDirectories = true
        panel.isExtensionHidden = false
        let cleanName = suggestedName.trimmingCharacters(in: .whitespacesAndNewlines)
        let baseName = cleanName.isEmpty ? "bomcad-snapshot" : cleanName
        panel.nameFieldStringValue = baseName.lowercased().hasSuffix(".png") ? baseName : "\(baseName).png"

        guard panel.runModal() == .OK, let targetURL = panel.url else {
            return nil
        }

        do {
            try data.write(to: targetURL, options: .atomic)
            return targetURL
        } catch {
            return nil
        }
    }

    public static func copyToPasteboard(_ text: String) {
        NSPasteboard.general.clearContents()
        NSPasteboard.general.setString(text, forType: .string)
    }

    public static func openExternalURL(_ urlString: String) {
        guard let url = URL(string: urlString),
              let scheme = url.scheme?.lowercased(),
              scheme == "https" || scheme == "http" else {
            return
        }
        NSWorkspace.shared.open(url)
    }
}

// MARK: - Deep Link & Universal Link Router

public struct DeepLinkAction: Equatable, Hashable, Sendable {
    public var place: BomcadPlace?
    public var part: String?
    public var model: String?
    public var view: PartSubMode?
    public var plate: String?
    public var fit: String?
    public var host: String?
    public var mate: String?
    public var change: String?
    public var guide: String?
    public var pick: String?
    public var projectPath: String?
    public var layer: Int?

    public init(
        place: BomcadPlace? = nil,
        part: String? = nil,
        model: String? = nil,
        view: PartSubMode? = nil,
        plate: String? = nil,
        fit: String? = nil,
        host: String? = nil,
        mate: String? = nil,
        change: String? = nil,
        guide: String? = nil,
        pick: String? = nil,
        projectPath: String? = nil,
        layer: Int? = nil
    ) {
        self.place = place
        self.part = part
        self.model = model
        self.view = view
        self.plate = plate
        self.fit = fit
        self.host = host
        self.mate = mate
        self.change = change
        self.guide = guide
        self.pick = pick
        self.projectPath = projectPath
        self.layer = layer
    }

    public var isEmpty: Bool {
        place == nil
            && part == nil
            && model == nil
            && view == nil
            && plate == nil
            && fit == nil
            && host == nil
            && mate == nil
            && change == nil
            && guide == nil
            && pick == nil
            && projectPath == nil
            && layer == nil
    }
}

public enum DeepLinkRouter {
    /// Parses both `bomcad://open?...` custom scheme URLs and `https://bomcad.com/open?...` Universal Links.
    public static func parse(_ url: URL) -> DeepLinkAction? {
        guard let components = URLComponents(url: url, resolvingAgainstBaseURL: true) else {
            return nil
        }

        let scheme = components.scheme?.lowercased() ?? ""
        let host = components.host?.lowercased() ?? ""
        let pathSegments = components.path
            .split(separator: "/")
            .map(String.init)
            .filter { !$0.isEmpty }

        let isCustomScheme = (scheme == "bomcad")
        let isUniversalLink = (scheme == "https" || scheme == "http")
            && (host == "bomcad.com" || host == "www.bomcad.com")

        guard isCustomScheme || isUniversalLink else {
            return nil
        }

        if isUniversalLink {
            guard let first = pathSegments.first?.lowercased(),
                  first == "open" || BomcadPlace(deepLinkValue: first) != nil else {
                return nil
            }
        }

        var queryMap: [String: String] = [:]
        for item in components.queryItems ?? [] {
            let key = item.name.lowercased()
            if let value = item.value, !value.isEmpty {
                queryMap[key] = value
            }
        }

        var action = DeepLinkAction(
            place: queryMap["place"].flatMap(BomcadPlace.init(deepLinkValue:)),
            part: queryMap["part"] ?? queryMap["material"] ?? queryMap["material_id"],
            model: queryMap["model"] ?? queryMap["model_key"],
            view: (queryMap["view"] ?? queryMap["mode"] ?? queryMap["submode"]).flatMap(PartSubMode.init(queryValue:)),
            plate: queryMap["plate"] ?? queryMap["plate_id"],
            fit: queryMap["fit"] ?? queryMap["fit_id"],
            host: queryMap["host"] ?? queryMap["host_solid"],
            mate: queryMap["mate"] ?? queryMap["mate_solid"],
            change: queryMap["change"] ?? queryMap["change_id"],
            guide: queryMap["guide"] ?? queryMap["guide_path"] ?? queryMap["doc"],
            pick: queryMap["pick"] ?? queryMap["q"] ?? queryMap["query"],
            projectPath: queryMap["project"] ?? queryMap["folder"],
            layer: queryMap["layer"].flatMap(Int.init)
        )

        // Support shorthand custom-scheme paths like `bomcad://parts`, `bomcad://part/frame_top`, `bomcad://guide/assembly.pdf`.
        if isCustomScheme && host != "open" && !host.isEmpty {
            if action.place == nil, let place = BomcadPlace(deepLinkValue: host) {
                action.place = place
            }
            if let firstSeg = pathSegments.first {
                switch host {
                case "part", "parts", "material":
                    if action.part == nil { action.part = firstSeg }
                case "plate", "print":
                    if action.plate == nil { action.plate = firstSeg }
                case "fit":
                    if action.fit == nil { action.fit = firstSeg }
                case "change", "changes":
                    if action.change == nil { action.change = firstSeg }
                case "guide", "guides":
                    if action.guide == nil { action.guide = pathSegments.joined(separator: "/") }
                default:
                    break
                }
            }
        } else if isUniversalLink,
                  let first = pathSegments.first,
                  first.lowercased() != "open",
                  action.place == nil,
                  let place = BomcadPlace(deepLinkValue: first) {
            action.place = place
        }

        return action.isEmpty ? nil : action
    }

    public static func makeURL(for action: DeepLinkAction, universal: Bool = false) -> URL? {
        var components = URLComponents()
        if universal {
            components.scheme = "https"
            components.host = "bomcad.com"
            components.path = "/open"
        } else {
            components.scheme = "bomcad"
            components.host = "open"
        }

        var items: [URLQueryItem] = []
        if let place = action.place { items.append(URLQueryItem(name: "place", value: place.rawValue)) }
        if let part = action.part { items.append(URLQueryItem(name: "part", value: part)) }
        if let model = action.model { items.append(URLQueryItem(name: "model", value: model)) }
        if let view = action.view { items.append(URLQueryItem(name: "view", value: view.rawValue)) }
        if let plate = action.plate { items.append(URLQueryItem(name: "plate", value: plate)) }
        if let fit = action.fit { items.append(URLQueryItem(name: "fit", value: fit)) }
        if let host = action.host { items.append(URLQueryItem(name: "host", value: host)) }
        if let mate = action.mate { items.append(URLQueryItem(name: "mate", value: mate)) }
        if let change = action.change { items.append(URLQueryItem(name: "change", value: change)) }
        if let guide = action.guide { items.append(URLQueryItem(name: "guide", value: guide)) }
        if let pick = action.pick { items.append(URLQueryItem(name: "pick", value: pick)) }
        if let projectPath = action.projectPath { items.append(URLQueryItem(name: "project", value: projectPath)) }
        if let layer = action.layer { items.append(URLQueryItem(name: "layer", value: String(layer))) }

        components.queryItems = items.isEmpty ? nil : items
        return components.url
    }
}
