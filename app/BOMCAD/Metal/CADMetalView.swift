import AppKit
import BomcadFFI
import Foundation
import Metal
import MetalKit
import QuartzCore
import SwiftUI
import simd

// MARK: - Section Axis & Viewport Controller

public enum SectionAxis: String, CaseIterable, Identifiable, Sendable {
    case x
    case y
    case z

    public var id: String { rawValue }

    public var displayName: String {
        rawValue.uppercased()
    }

    public var unitVector: SIMD3<Float> {
        switch self {
        case .x: SIMD3<Float>(1, 0, 0)
        case .y: SIMD3<Float>(0, 1, 0)
        case .z: SIMD3<Float>(0, 0, 1)
        }
    }
}

/// Reference controller allowing SwiftUI buttons, menus, and MCP commands to drive
/// the live Metal CAD viewport and export crisp retina PNG snapshots.
@Observable
@MainActor
public final class CADViewportController {
    public let camera: OrbitCamera
    public private(set) var sceneBoundsMin: SIMD3<Float> = SIMD3<Float>(-50, -50, -50)
    public private(set) var sceneBoundsMax: SIMD3<Float> = SIMD3<Float>(50, 50, 50)
    public private(set) var loadedMeshCount: Int = 0
    public private(set) var loadedTriangleCount: Int = 0
    public private(set) var loadedModelKey: String = ""

    @ObservationIgnored internal weak var mtkView: CADMetalMTKView?

    public init(camera: OrbitCamera = OrbitCamera()) {
        self.camera = camera
    }

    public func capturePNG(scale: CGFloat? = nil) -> Data? {
        mtkView?.capturePNG(scale: scale)
    }

    public func snap(to preset: CameraPreset, animated: Bool = true) {
        camera.snap(to: preset, animated: animated)
        mtkView?.notifyCameraChanged()
    }

    public func frameAll(preset: CameraPreset? = nil, animated: Bool = true) {
        camera.frameBounds(min: sceneBoundsMin, max: sceneBoundsMax, preset: preset, animated: animated)
        mtkView?.notifyCameraChanged()
    }

    public func frameSolid(id: String, animated: Bool = true) {
        guard let bounds = mtkView?.boundsForSolid(id: id) else { return }
        camera.frameBounds(min: bounds.min, max: bounds.max, animated: animated)
        mtkView?.notifyCameraChanged()
    }

    public func toggleProjection() {
        camera.toggleProjection()
        mtkView?.notifyCameraChanged()
    }

    public func requestRedraw() {
        mtkView?.requestRedraw()
    }

    internal func updateSceneStats(
        min bMin: SIMD3<Float>,
        max bMax: SIMD3<Float>,
        meshCount: Int,
        triangleCount: Int,
        modelKey: String
    ) {
        sceneBoundsMin = bMin
        sceneBoundsMax = bMax
        loadedMeshCount = meshCount
        loadedTriangleCount = triangleCount
        loadedModelKey = modelKey
    }
}

// MARK: - CAD Render State Snapshot

public struct CADViewportState: Equatable, Sendable {
    public var blueprintXRay: Bool = false
    public var showRulers: Bool = false
    public var showEdges: Bool = true
    public var sectionEnabled: Bool = false
    public var sectionAxis: SectionAxis = .z
    public var sectionOffset: Float = 0
    public var sectionFlipped: Bool = false
    public var selectedSolidId: String? = nil
    public var hoveredSolidId: String? = nil
    public var hiddenSolidIds: Set<String> = []
    public var isolatedSolidId: String? = nil
    public var fitMode: Bool = false
    public var fitHostSolid: String? = nil
    public var fitMateSolid: String? = nil
    public var fitApart: Float = 0
    public var fitPullVector: SIMD3<Float> = SIMD3<Float>(0, 0, 1)
    public var fitCaliperA: SIMD3<Float>? = nil
    public var fitCaliperB: SIMD3<Float>? = nil

    public init() {}
}

// MARK: - GPU Slab Allocator & Scene Storage (8 GB Apple Silicon M3 Friendly)

private struct BufferSlice {
    let bufferIndex: Int
    let byteOffset: Int
    let count: Int
}

private struct PointerSliceKey: Hashable {
    let ptr: UInt
    let count: UInt32
}

private final class MetalSlabArena {
    private let device: MTLDevice
    private let maxSlabBytes: Int
    private var remainingPlannedBytes: Int
    private(set) var buffers: [MTLBuffer] = []
    private var currentOffset: Int = 0
    private var currentCapacity: Int = 0

    init(device: MTLDevice, plannedTotalBytes: Int, maxSlabBytes: Int = 128 * 1024 * 1024) {
        self.device = device
        self.maxSlabBytes = max(maxSlabBytes, 65536)
        self.remainingPlannedBytes = max(plannedTotalBytes, 65536)
    }

    /// Packs data in single-pass `memcpy` slabs sized tightly to remaining bytes to stay within 8 GB M3 RAM.
    func allocateAndCopy(from source: UnsafeRawPointer, byteLength: Int, alignment: Int = 16) -> (bufferIndex: Int, byteOffset: Int)? {
        guard byteLength > 0 else { return nil }
        let alignedOffset = (currentOffset + alignment - 1) & ~(alignment - 1)

        if buffers.isEmpty || alignedOffset + byteLength > currentCapacity {
            let desired = min(maxSlabBytes, max(remainingPlannedBytes, byteLength))
            let allocSize = max(byteLength, desired)
            guard let buf = device.makeBuffer(
                length: allocSize,
                options: [.storageModeShared, .cpuCacheModeWriteCombined]
            ) else {
                return nil
            }
            buffers.append(buf)
            currentCapacity = allocSize
            currentOffset = 0
        }

        let start = (currentOffset + alignment - 1) & ~(alignment - 1)
        let idx = buffers.count - 1
        memcpy(buffers[idx].contents().advanced(by: start), source, byteLength)
        currentOffset = start + byteLength
        remainingPlannedBytes = max(0, remainingPlannedBytes - (byteLength + alignment))
        return (idx, start)
    }
}

private struct GPUMeshItem {
    let id: String
    let name: String
    let bodyName: String
    let materialId: String?
    let colorRGBA: SIMD4<Float>
    let roughness: Float
    let metalness: Float
    let modelMatrix: simd_float4x4
    let normalMatrix: simd_float4x4
    let isMirrored: Bool
    let boundsMin: SIMD3<Float>
    let boundsMax: SIMD3<Float>
    let vertexSlice: BufferSlice
    let indexSlice: BufferSlice
    let edgeSlice: BufferSlice?
}

private final class UploadedCADScene {
    let modelKey: String
    let sha256: String
    let sceneMin: SIMD3<Float>
    let sceneMax: SIMD3<Float>
    let totalTriangles: Int
    let vertexBuffers: [MTLBuffer]
    let indexBuffers: [MTLBuffer]
    let edgeBuffers: [MTLBuffer]
    let meshes: [GPUMeshItem]
    let meshIndexById: [String: Int]

    init(
        device: MTLDevice,
        scene: BomcadSceneBuffers
    ) {
        self.modelKey = scene.model_key.map { String(cString: $0) } ?? ""
        self.sha256 = scene.sha256.map { String(cString: $0) } ?? ""
        self.sceneMin = SIMD3<Float>(scene.scene_min.0, scene.scene_min.1, scene.scene_min.2)
        self.sceneMax = SIMD3<Float>(scene.scene_max.0, scene.scene_max.1, scene.scene_max.2)
        self.totalTriangles = Int(scene.total_triangles)

        let meshCount = Int(scene.mesh_count)
        guard meshCount > 0, let meshPtr = scene.meshes else {
            self.vertexBuffers = []
            self.indexBuffers = []
            self.edgeBuffers = []
            self.meshes = []
            self.meshIndexById = [:]
            return
        }

        // First pass: estimate total unique byte sizes so we can allocate tight slabs (zero wasted RAM!)
        var seenVerts = Set<PointerSliceKey>()
        var seenIdx = Set<PointerSliceKey>()
        var seenEdges = Set<PointerSliceKey>()
        var totalVertBytes = 0
        var totalIdxBytes = 0
        var totalEdgeBytes = 0

        for i in 0..<meshCount {
            let m = meshPtr[i]
            if let vp = m.vertices, m.vertex_count > 0 {
                let key = PointerSliceKey(ptr: UInt(bitPattern: vp), count: m.vertex_count)
                if seenVerts.insert(key).inserted {
                    totalVertBytes += Int(m.vertex_count) * 24 + 16
                }
            }
            if let ip = m.indices, m.index_count > 0 {
                let key = PointerSliceKey(ptr: UInt(bitPattern: ip), count: m.index_count)
                if seenIdx.insert(key).inserted {
                    totalIdxBytes += Int(m.index_count) * 4 + 16
                }
            }
            if let ep = m.edge_vertices, m.edge_vertex_count > 0 {
                let key = PointerSliceKey(ptr: UInt(bitPattern: ep), count: m.edge_vertex_count)
                if seenEdges.insert(key).inserted {
                    totalEdgeBytes += Int(m.edge_vertex_count) * 12 + 16
                }
            }
        }

        let maxSlab = 128 * 1024 * 1024
        let vertArena = MetalSlabArena(device: device, plannedTotalBytes: totalVertBytes, maxSlabBytes: maxSlab)
        let idxArena = MetalSlabArena(device: device, plannedTotalBytes: totalIdxBytes, maxSlabBytes: maxSlab)
        let edgeArena = MetalSlabArena(device: device, plannedTotalBytes: totalEdgeBytes, maxSlabBytes: maxSlab)

        var vertCache: [PointerSliceKey: BufferSlice] = [:]
        var idxCache: [PointerSliceKey: BufferSlice] = [:]
        var edgeCache: [PointerSliceKey: BufferSlice] = [:]
        vertCache.reserveCapacity(seenVerts.count)
        idxCache.reserveCapacity(seenIdx.count)
        edgeCache.reserveCapacity(seenEdges.count)

        var uploadedMeshes: [GPUMeshItem] = []
        uploadedMeshes.reserveCapacity(meshCount)
        var byId: [String: Int] = [:]
        byId.reserveCapacity(meshCount)

        for i in 0..<meshCount {
            let m = meshPtr[i]
            guard let vp = m.vertices, m.vertex_count > 0,
                  let ip = m.indices, m.index_count >= 3 else {
                continue
            }

            let vKey = PointerSliceKey(ptr: UInt(bitPattern: vp), count: m.vertex_count)
            let vSlice: BufferSlice
            if let cached = vertCache[vKey] {
                vSlice = cached
            } else {
                guard let alloc = vertArena.allocateAndCopy(
                    from: UnsafeRawPointer(vp),
                    byteLength: Int(m.vertex_count) * 24,
                    alignment: 16
                ) else { continue }
                vSlice = BufferSlice(bufferIndex: alloc.bufferIndex, byteOffset: alloc.byteOffset, count: Int(m.vertex_count))
                vertCache[vKey] = vSlice
            }

            let iKey = PointerSliceKey(ptr: UInt(bitPattern: ip), count: m.index_count)
            let iSlice: BufferSlice
            if let cached = idxCache[iKey] {
                iSlice = cached
            } else {
                guard let alloc = idxArena.allocateAndCopy(
                    from: UnsafeRawPointer(ip),
                    byteLength: Int(m.index_count) * 4,
                    alignment: 16
                ) else { continue }
                iSlice = BufferSlice(bufferIndex: alloc.bufferIndex, byteOffset: alloc.byteOffset, count: Int(m.index_count))
                idxCache[iKey] = iSlice
            }

            var eSlice: BufferSlice? = nil
            if let ep = m.edge_vertices, m.edge_vertex_count >= 2 {
                let eKey = PointerSliceKey(ptr: UInt(bitPattern: ep), count: m.edge_vertex_count)
                if let cached = edgeCache[eKey] {
                    eSlice = cached
                } else if let alloc = edgeArena.allocateAndCopy(
                    from: UnsafeRawPointer(ep),
                    byteLength: Int(m.edge_vertex_count) * 12,
                    alignment: 16
                ) {
                    let s = BufferSlice(bufferIndex: alloc.bufferIndex, byteOffset: alloc.byteOffset, count: Int(m.edge_vertex_count))
                    edgeCache[eKey] = s
                    eSlice = s
                }
            }

            let mm = m.model_matrix
            let modelMatrix = simd_float4x4(
                SIMD4<Float>(mm.0, mm.1, mm.2, mm.3),
                SIMD4<Float>(mm.4, mm.5, mm.6, mm.7),
                SIMD4<Float>(mm.8, mm.9, mm.10, mm.11),
                SIMD4<Float>(mm.12, mm.13, mm.14, mm.15)
            )
            let (normalMatrix, isMirrored) = Self.computeNormalMatrix(modelMatrix)

            let idStr = m.id.map { String(cString: $0) } ?? "solid_\(i)"
            let nameStr = m.name.map { String(cString: $0) } ?? idStr
            let bodyStr = m.body_name.map { String(cString: $0) } ?? nameStr
            let matStr = m.material_id.map { String(cString: $0) }

            let alpha = m.color_rgba.3 > 0.001 ? m.color_rgba.3 : 1.0
            let color = SIMD4<Float>(m.color_rgba.0, m.color_rgba.1, m.color_rgba.2, alpha)
            let bMin = SIMD3<Float>(m.bounds_min.0, m.bounds_min.1, m.bounds_min.2)
            let bMax = SIMD3<Float>(m.bounds_max.0, m.bounds_max.1, m.bounds_max.2)

            let item = GPUMeshItem(
                id: idStr,
                name: nameStr,
                bodyName: bodyStr,
                materialId: matStr,
                colorRGBA: color,
                roughness: m.roughness,
                metalness: m.metalness,
                modelMatrix: modelMatrix,
                normalMatrix: normalMatrix,
                isMirrored: isMirrored,
                boundsMin: bMin,
                boundsMax: bMax,
                vertexSlice: vSlice,
                indexSlice: iSlice,
                edgeSlice: eSlice
            )

            byId[idStr] = uploadedMeshes.count
            uploadedMeshes.append(item)
        }

        self.vertexBuffers = vertArena.buffers
        self.indexBuffers = idxArena.buffers
        self.edgeBuffers = edgeArena.buffers
        self.meshes = uploadedMeshes
        self.meshIndexById = byId
    }

    private static func computeNormalMatrix(_ m: simd_float4x4) -> (simd_float4x4, Bool) {
        let m3 = simd_float3x3(
            SIMD3<Float>(m.columns.0.x, m.columns.0.y, m.columns.0.z),
            SIMD3<Float>(m.columns.1.x, m.columns.1.y, m.columns.1.z),
            SIMD3<Float>(m.columns.2.x, m.columns.2.y, m.columns.2.z)
        )
        let det = simd_determinant(m3)
        let n3: simd_float3x3 = abs(det) > 1e-10 ? m3.inverse.transpose : matrix_identity_float3x3
        let n4 = simd_float4x4(
            SIMD4<Float>(n3.columns.0.x, n3.columns.0.y, n3.columns.0.z, 0),
            SIMD4<Float>(n3.columns.1.x, n3.columns.1.y, n3.columns.1.z, 0),
            SIMD4<Float>(n3.columns.2.x, n3.columns.2.y, n3.columns.2.z, 0),
            SIMD4<Float>(0, 0, 0, 1)
        )
        return (n4, det < 0)
    }
}

// MARK: - Frustum Culling Helper (Metal [0, 1] NDC Z)

private struct MetalFrustum {
    let planes: (SIMD4<Float>, SIMD4<Float>, SIMD4<Float>, SIMD4<Float>, SIMD4<Float>, SIMD4<Float>)

    init(viewProj m: simd_float4x4) {
        let r0 = SIMD4<Float>(m.columns.0.x, m.columns.1.x, m.columns.2.x, m.columns.3.x)
        let r1 = SIMD4<Float>(m.columns.0.y, m.columns.1.y, m.columns.2.y, m.columns.3.y)
        let r2 = SIMD4<Float>(m.columns.0.z, m.columns.1.z, m.columns.2.z, m.columns.3.z)
        let r3 = SIMD4<Float>(m.columns.0.w, m.columns.1.w, m.columns.2.w, m.columns.3.w)

        planes = (
            r3 + r0, // Left
            r3 - r0, // Right
            r3 + r1, // Bottom
            r3 - r1, // Top
            r2,      // Near (Metal z_ndc >= 0)
            r3 - r2  // Far  (Metal z_ndc <= 1)
        )
    }

    @inline(__always)
    func intersectsAABB(min bMin: SIMD3<Float>, max bMax: SIMD3<Float>) -> Bool {
        if !Self.testPlane(planes.0, bMin, bMax) { return false }
        if !Self.testPlane(planes.1, bMin, bMax) { return false }
        if !Self.testPlane(planes.2, bMin, bMax) { return false }
        if !Self.testPlane(planes.3, bMin, bMax) { return false }
        if !Self.testPlane(planes.4, bMin, bMax) { return false }
        if !Self.testPlane(planes.5, bMin, bMax) { return false }
        return true
    }

    @inline(__always)
    private static func testPlane(_ p: SIMD4<Float>, _ bMin: SIMD3<Float>, _ bMax: SIMD3<Float>) -> Bool {
        let vx = p.x >= 0 ? bMax.x : bMin.x
        let vy = p.y >= 0 ? bMax.y : bMin.y
        let vz = p.z >= 0 ? bMax.z : bMin.z
        return (p.x * vx + p.y * vy + p.z * vz + p.w) >= 0
    }
}

// MARK: - Interactive Metal CAD MTKView

@MainActor
public final class CADMetalMTKView: MTKView, MTKViewDelegate {
    public let camera: OrbitCamera
    public weak var controller: CADViewportController?
    public var state: CADViewportState = CADViewportState() {
        didSet {
            if state != oldValue {
                requestRedraw()
            }
        }
    }

    public var onPickRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)?
    public var onHoverRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)?

    // Metal core objects
    private var commandQueue: MTLCommandQueue?
    private var backdropPSO: MTLRenderPipelineState?
    private var opaqueSolidPSO: MTLRenderPipelineState?
    private var translucentSolidPSO: MTLRenderPipelineState?
    private var edgePSO: MTLRenderPipelineState?
    private var coloredLinePSO: MTLRenderPipelineState?

    private var depthDisabledState: MTLDepthStencilState?
    private var depthReadWriteState: MTLDepthStencilState?
    private var depthReadOnlyState: MTLDepthStencilState?

    // Ring-buffered per-mesh uniform slots (256B aligned per macOS Metal constant alignment)
    private static let uniformSlotStride = 256
    private static let ringCount = 3
    private var meshUniformRing: [MTLBuffer] = []
    private var meshUniformCapacity: Int = 0
    private var edgeUniformRing: [MTLBuffer] = []
    private var edgeUniformCapacity: Int = 0
    private var lineVertexRing: [MTLBuffer] = []
    private var lineVertexCapacity: Int = 0
    private var frameIndex: Int = 0
    private let renderStartTime: CFTimeInterval = CACurrentMediaTime()

    // Uploaded GPU Scene
    private var uploadedScene: UploadedCADScene?
    private var loadedScenePointer: UInt = 0
    private var loadedSceneRevision: Int = -1
    private var hasFramedInitialScene: Bool = false

    // Interaction state
    private enum DragMode { case none, orbit, pan }
    private var dragMode: DragMode = .none
    private var mouseDownPoint: NSPoint = .zero
    private var lastDragPoint: NSPoint = .zero
    private var totalDragDistance: CGFloat = 0
    private var lastHoverTimestamp: CFTimeInterval = 0
    private var hoverTrackingArea: NSTrackingArea?
    private var lastCameraRevision: UInt64 = 0

    public init(frame frameRect: NSRect, device: MTLDevice?, camera: OrbitCamera) {
        self.camera = camera
        let resolvedDevice = device ?? MTLCreateSystemDefaultDevice()
        super.init(frame: frameRect, device: resolvedDevice)
        configureMetal()
        camera.registerRedrawHandler(owner: self) { [weak self] in
            self?.notifyCameraChanged()
        }
    }

    @available(*, unavailable)
    required init(coder: NSCoder) {
        fatalError("init(coder:) is not supported")
    }

    public override var acceptsFirstResponder: Bool { true }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        if let existing = hoverTrackingArea {
            removeTrackingArea(existing)
        }
        let area = NSTrackingArea(
            rect: bounds,
            options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect],
            owner: self,
            userInfo: nil
        )
        addTrackingArea(area)
        hoverTrackingArea = area
    }

    private func configureMetal() {
        guard let device = self.device else { return }

        colorPixelFormat = .bgra8Unorm
        depthStencilPixelFormat = .depth32Float
        clearColor = MTLClearColor(red: 0.31, green: 0.36, blue: 0.38, alpha: 1.0)
        clearDepth = 1.0
        sampleCount = device.supportsTextureSampleCount(4) ? 4 : 1
        framebufferOnly = true
        preferredFramesPerSecond = 60
        enableSetNeedsDisplay = true
        isPaused = true
        delegate = self

        if let metalLayer = self.layer as? CAMetalLayer {
            metalLayer.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
        }

        commandQueue = device.makeCommandQueue()
        buildPipelines(device: device)
    }

    private func buildPipelines(device: MTLDevice) {
        guard let library = try? MetalShaders.makeLibrary(device: device) else {
            assertionFailure("Failed to compile BOMCAD MSL 2.4 shaders at runtime")
            return
        }

        let msaa = sampleCount

        // 1. Studio Backdrop PSO
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Backdrop"
            desc.vertexFunction = library.makeFunction(name: "backdropVertex")
            desc.fragmentFunction = library.makeFunction(name: "backdropFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            backdropPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        let cadVD = MetalShaders.makeCADVertexDescriptor()

        // 2. Opaque Studio CAD PBR PSO
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.CADSolidOpaque"
            desc.vertexFunction = library.makeFunction(name: "cadVertex")
            desc.fragmentFunction = library.makeFunction(name: "cadFragment")
            desc.vertexDescriptor = cadVD
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            opaqueSolidPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 3. Translucent / Blueprint X-Ray CAD PSO
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.CADSolidTranslucent"
            desc.vertexFunction = library.makeFunction(name: "cadVertex")
            desc.fragmentFunction = library.makeFunction(name: "cadFragment")
            desc.vertexDescriptor = cadVD
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.colorAttachments[0].isBlendingEnabled = true
            desc.colorAttachments[0].rgbBlendOperation = .add
            desc.colorAttachments[0].alphaBlendOperation = .add
            desc.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
            desc.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
            desc.colorAttachments[0].sourceAlphaBlendFactor = .one
            desc.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            translucentSolidPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 4. Crisp CAD Edge Line PSO
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.CADEdges"
            desc.vertexFunction = library.makeFunction(name: "edgeVertex")
            desc.fragmentFunction = library.makeFunction(name: "edgeFragment")
            desc.vertexDescriptor = MetalShaders.makeEdgeVertexDescriptor()
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.colorAttachments[0].isBlendingEnabled = true
            desc.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
            desc.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
            desc.colorAttachments[0].sourceAlphaBlendFactor = .one
            desc.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            edgePSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 5. Colored Line PSO (Rulers + Caliper)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.ColoredLines"
            desc.vertexFunction = library.makeFunction(name: "coloredLineVertex")
            desc.fragmentFunction = library.makeFunction(name: "coloredLineFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.colorAttachments[0].isBlendingEnabled = true
            desc.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
            desc.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
            desc.colorAttachments[0].sourceAlphaBlendFactor = .one
            desc.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            coloredLinePSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // Depth Stencil States
        let dOff = MTLDepthStencilDescriptor()
        dOff.depthCompareFunction = .always
        dOff.isDepthWriteEnabled = false
        depthDisabledState = device.makeDepthStencilState(descriptor: dOff)

        let dRW = MTLDepthStencilDescriptor()
        dRW.depthCompareFunction = .less
        dRW.isDepthWriteEnabled = true
        depthReadWriteState = device.makeDepthStencilState(descriptor: dRW)

        let dRO = MTLDepthStencilDescriptor()
        dRO.depthCompareFunction = .less
        dRO.isDepthWriteEnabled = false
        depthReadOnlyState = device.makeDepthStencilState(descriptor: dRO)
    }

    // MARK: - Scene Upload & Bounds Queries

    public func loadSceneIfNeeded(
        _ scenePtr: UnsafePointer<BomcadSceneBuffers>?,
        revision: Int = 0
    ) {
        let addr = scenePtr.map { UInt(bitPattern: $0) } ?? 0
        if addr == loadedScenePointer && revision == loadedSceneRevision {
            return
        }
        loadedScenePointer = addr
        loadedSceneRevision = revision

        // Free previous scene FIRST so peak RAM stays well within 8 GB M3 budget
        let previousModelKey = uploadedScene?.modelKey ?? ""
        uploadedScene = nil

        guard let ptr = scenePtr, let device = self.device else {
            requestRedraw()
            return
        }

        let uploaded = UploadedCADScene(device: device, scene: ptr.pointee)
        uploadedScene = uploaded

        controller?.updateSceneStats(
            min: uploaded.sceneMin,
            max: uploaded.sceneMax,
            meshCount: uploaded.meshes.count,
            triangleCount: uploaded.totalTriangles,
            modelKey: uploaded.modelKey
        )

        if !hasFramedInitialScene || uploaded.modelKey != previousModelKey {
            hasFramedInitialScene = true
            camera.frameBounds(
                min: uploaded.sceneMin,
                max: uploaded.sceneMax,
                preset: .iso,
                animated: false
            )
        }
        notifyCameraChanged()
    }

    public func boundsForSolid(id: String) -> (min: SIMD3<Float>, max: SIMD3<Float>)? {
        guard let scene = uploadedScene,
              let idx = scene.meshIndexById[id] else {
            return nil
        }
        let mesh = scene.meshes[idx]
        if state.fitMode && state.fitMateSolid == mesh.id && state.fitApart != 0 {
            let offset = state.fitPullVector * state.fitApart
            return (mesh.boundsMin + offset, mesh.boundsMax + offset)
        }
        return (mesh.boundsMin, mesh.boundsMax)
    }

    // MARK: - Redraw & Camera Scheduling

    private func setContinuousRendering(_ enabled: Bool) {
        if enabled {
            enableSetNeedsDisplay = false
            isPaused = false
        } else {
            isPaused = true
            enableSetNeedsDisplay = true
        }
    }

    public func notifyCameraChanged() {
        lastCameraRevision = camera.revision
        if camera.isAnimating {
            setContinuousRendering(true)
        } else {
            setContinuousRendering(false)
            setNeedsDisplay(bounds)
        }
    }

    public func requestRedraw() {
        if camera.isAnimating {
            setContinuousRendering(true)
        } else {
            setContinuousRendering(false)
            setNeedsDisplay(bounds)
        }
    }

    // MARK: - Snapshot PNG Capture

    public func capturePNG(scale: CGFloat? = nil) -> Data? {
        guard let device = self.device, let queue = commandQueue else { return nil }
        let backingScale = scale ?? window?.backingScaleFactor ?? 2.0
        let w = bounds.width > 16 ? Int(round(bounds.width * backingScale)) : 1600
        let h = bounds.height > 16 ? Int(round(bounds.height * backingScale)) : 1000

        return MetalShaders.captureOffscreenPNG(
            device: device,
            commandQueue: queue,
            width: w,
            height: h,
            sampleCount: sampleCount
        ) { [weak self] encoder, pixelW, pixelH in
            self?.encodeScene(into: encoder, width: pixelW, height: pixelH)
        }
    }

    // MARK: - MTKViewDelegate

    public func mtkView(_ view: MTKView, drawableSizeWillChange size: CGSize) {
        guard size.width > 0 && size.height > 0 else { return }
        camera.aspect = Float(size.width / size.height)
        requestRedraw()
    }

    public func draw(in view: MTKView) {
        if camera.isAnimating {
            let stillAnimating = camera.stepAnimation()
            if !stillAnimating {
                setContinuousRendering(false)
            }
        } else if lastCameraRevision != camera.revision {
            lastCameraRevision = camera.revision
        }

        guard let commandQueue,
              let renderPassDesc = currentRenderPassDescriptor,
              let drawable = currentDrawable,
              let cmdBuf = commandQueue.makeCommandBuffer(),
              let encoder = cmdBuf.makeRenderCommandEncoder(descriptor: renderPassDesc) else {
            return
        }

        let w = Int(drawableSize.width)
        let h = Int(drawableSize.height)
        guard w > 0 && h > 0 else {
            encoder.endEncoding()
            return
        }

        camera.aspect = Float(w) / Float(h)
        encodeScene(into: encoder, width: w, height: h)
        encoder.endEncoding()
        cmdBuf.present(drawable)
        cmdBuf.commit()
    }

    // MARK: - Core Multi-Pass Metal Encoder

    private func encodeScene(into encoder: MTLRenderCommandEncoder, width: Int, height: Int) {
        let aspect = Float(width) / Float(max(height, 1))
        let viewProj = camera.viewProjectionMatrix(aspect: aspect)
        let slot = frameIndex % Self.ringCount
        frameIndex &+= 1

        // 1. Studio Radial Slate Backdrop Pass
        if let backdropPSO, let depthDisabledState {
            encoder.setRenderPipelineState(backdropPSO)
            encoder.setDepthStencilState(depthDisabledState)
            encoder.setCullMode(.none)
            var bUniforms = BackdropUniforms(aspect: aspect)
            encoder.setFragmentBytes(&bUniforms, length: MemoryLayout<BackdropUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        }

        let sectionNormal = state.sectionFlipped ? -state.sectionAxis.unitVector : state.sectionAxis.unitVector
        let sectionDist = state.sectionFlipped ? -state.sectionOffset : state.sectionOffset
        var frameUniforms = CADFrameUniforms(
            viewProj: viewProj,
            cameraPos: camera.eye,
            sectionPlane: SIMD4<Float>(sectionNormal.x, sectionNormal.y, sectionNormal.z, sectionDist),
            sectionEnabled: state.sectionEnabled,
            xrayMode: state.blueprintXRay,
            time: Float(CACurrentMediaTime() - renderStartTime)
        )

        if let scene = uploadedScene, !scene.meshes.isEmpty {
            let frustum = MetalFrustum(viewProj: viewProj)
            let count = scene.meshes.count
            ensureUniformRingCapacity(meshCount: count)

            guard slot < meshUniformRing.count, slot < edgeUniformRing.count else { return }
            let meshUniformBuf = meshUniformRing[slot]
            let edgeUniformBuf = edgeUniformRing[slot]
            let meshBasePtr = meshUniformBuf.contents()
            let edgeBasePtr = edgeUniformBuf.contents()

            var opaqueIndices: [Int] = []
            var translucentIndices: [Int] = []
            opaqueIndices.reserveCapacity(count)

            let pullOffset = state.fitMode && state.fitApart != 0
                ? state.fitPullVector * state.fitApart
                : SIMD3<Float>.zero

            for i in 0..<count {
                let mesh = scene.meshes[i]
                if state.hiddenSolidIds.contains(mesh.id) { continue }

                let isIsolatedOut = state.isolatedSolidId != nil && state.isolatedSolidId != mesh.id
                if isIsolatedOut && !state.blueprintXRay { continue }

                let isMate = state.fitMode && state.fitMateSolid == mesh.id
                let isHost = state.fitMode && state.fitHostSolid == mesh.id

                let worldMin = isMate ? (mesh.boundsMin + pullOffset) : mesh.boundsMin
                let worldMax = isMate ? (mesh.boundsMax + pullOffset) : mesh.boundsMax
                if !frustum.intersectsAABB(min: worldMin, max: worldMax) { continue }

                var flags: CADMeshFlags = [.doubleSided]
                if mesh.isMirrored { flags.insert(.mirrored) }
                if state.selectedSolidId == mesh.id { flags.insert(.selected) }
                if state.hoveredSolidId == mesh.id { flags.insert(.hovered) }
                if isHost { flags.insert(.fitHost) }
                if isMate { flags.insert(.fitMate) }

                let renderAsXRay: Bool
                if state.blueprintXRay {
                    // Keep active isolated / fit hero solids crisp while ghosting surrounding parts
                    let isHero = (state.isolatedSolidId == mesh.id) || isHost || isMate
                    renderAsXRay = !isHero || (state.isolatedSolidId == nil && !state.fitMode)
                } else if state.fitMode && !isHost && !isMate {
                    // In Fit mode, ghost surrounding assembly solids so Host + Mate + Caliper read clearly
                    renderAsXRay = true
                } else {
                    renderAsXRay = false
                }

                if renderAsXRay {
                    flags.insert(.xray)
                } else if state.fitMode && !isHost && !isMate {
                    flags.insert(.dimmed)
                }

                let finalModel: simd_float4x4
                if isMate && simd_length_squared(pullOffset) > 1e-8 {
                    finalModel = Self.translationMatrix(pullOffset) * mesh.modelMatrix
                } else {
                    finalModel = mesh.modelMatrix
                }

                var meshU = CADMeshUniforms(
                    modelMatrix: finalModel,
                    normalMatrix: mesh.normalMatrix,
                    baseColorRGBA: mesh.colorRGBA,
                    roughness: mesh.roughness,
                    metalness: mesh.metalness,
                    flags: flags,
                    opacity: renderAsXRay ? 0.16 : 1.0
                )
                memcpy(meshBasePtr.advanced(by: i * Self.uniformSlotStride), &meshU, MemoryLayout<CADMeshUniforms>.stride)

                let edgeColor: SIMD4<Float>
                if flags.contains(.selected) {
                    edgeColor = SIMD4<Float>(1.00, 0.72, 0.30, 0.90)
                } else if flags.contains(.fitHost) {
                    edgeColor = SIMD4<Float>(0.98, 0.45, 0.82, 0.88)
                } else if flags.contains(.fitMate) {
                    edgeColor = SIMD4<Float>(0.42, 0.90, 0.84, 0.88)
                } else if renderAsXRay {
                    edgeColor = SIMD4<Float>(0.76, 0.88, 0.96, 0.36)
                } else {
                    edgeColor = SIMD4<Float>(0.07, 0.09, 0.11, 0.42)
                }
                var edgeU = EdgeUniforms(modelMatrix: finalModel, edgeColor: edgeColor)
                memcpy(edgeBasePtr.advanced(by: i * Self.uniformSlotStride), &edgeU, MemoryLayout<EdgeUniforms>.stride)

                if renderAsXRay || mesh.colorRGBA.w < 0.98 {
                    translucentIndices.append(i)
                } else {
                    opaqueIndices.append(i)
                }
            }

            encoder.setFrontFacing(.counterClockwise)
            encoder.setCullMode(.none)

            // 2. Opaque Studio PBR Solid Pass (hardware depth bias lets coplanar feature edges win without bleeding through walls)
            if !opaqueIndices.isEmpty, let opaqueSolidPSO, let depthReadWriteState {
                encoder.setRenderPipelineState(opaqueSolidPSO)
                encoder.setDepthStencilState(depthReadWriteState)
                encoder.setDepthBias(1.5, slopeScale: 1.5, clamp: 0.0)
                encoder.setVertexBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setFragmentBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setVertexBuffer(meshUniformBuf, offset: 0, index: 2)
                encoder.setFragmentBuffer(meshUniformBuf, offset: 0, index: 2)

                var boundVertBuf = -1
                for i in opaqueIndices {
                    let mesh = scene.meshes[i]
                    let uOffset = i * Self.uniformSlotStride
                    encoder.setVertexBufferOffset(uOffset, index: 2)
                    encoder.setFragmentBufferOffset(uOffset, index: 2)

                    if boundVertBuf != mesh.vertexSlice.bufferIndex {
                        encoder.setVertexBuffer(scene.vertexBuffers[mesh.vertexSlice.bufferIndex], offset: mesh.vertexSlice.byteOffset, index: 0)
                        boundVertBuf = mesh.vertexSlice.bufferIndex
                    } else {
                        encoder.setVertexBufferOffset(mesh.vertexSlice.byteOffset, index: 0)
                    }

                    encoder.drawIndexedPrimitives(
                        type: .triangle,
                        indexCount: mesh.indexSlice.count,
                        indexType: .uint32,
                        indexBuffer: scene.indexBuffers[mesh.indexSlice.bufferIndex],
                        indexBufferOffset: mesh.indexSlice.byteOffset
                    )
                }
            }

            // 3. Crisp CAD Edge Pass (for opaque solids, plus X-ray outline lines)
            encoder.setDepthBias(0.0, slopeScale: 0.0, clamp: 0.0)
            if (state.showEdges || state.blueprintXRay), let edgePSO, let depthReadOnlyState {
                encoder.setRenderPipelineState(edgePSO)
                encoder.setDepthStencilState(depthReadOnlyState)
                encoder.setVertexBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setFragmentBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setVertexBuffer(edgeUniformBuf, offset: 0, index: 2)
                encoder.setFragmentBuffer(edgeUniformBuf, offset: 0, index: 2)

                var boundEdgeBuf = -1
                let drawEdgesFor: ([Int]) -> Void = { list in
                    for i in list {
                        let mesh = scene.meshes[i]
                        guard let eSlice = mesh.edgeSlice, eSlice.count >= 2 else { continue }
                        let uOffset = i * Self.uniformSlotStride
                        encoder.setVertexBufferOffset(uOffset, index: 2)
                        encoder.setFragmentBufferOffset(uOffset, index: 2)

                        if boundEdgeBuf != eSlice.bufferIndex {
                            encoder.setVertexBuffer(scene.edgeBuffers[eSlice.bufferIndex], offset: eSlice.byteOffset, index: 0)
                            boundEdgeBuf = eSlice.bufferIndex
                        } else {
                            encoder.setVertexBufferOffset(eSlice.byteOffset, index: 0)
                        }
                        encoder.drawPrimitives(type: .line, vertexStart: 0, vertexCount: eSlice.count)
                    }
                }
                if state.showEdges {
                    drawEdgesFor(opaqueIndices)
                }
                drawEdgesFor(translucentIndices)
            }

            // 4. Translucent / Blueprint X-Ray Ghost Pass (depthWrite = false)
            if !translucentIndices.isEmpty, let translucentSolidPSO, let depthReadOnlyState {
                encoder.setRenderPipelineState(translucentSolidPSO)
                encoder.setDepthStencilState(depthReadOnlyState)
                encoder.setVertexBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setFragmentBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
                encoder.setVertexBuffer(meshUniformBuf, offset: 0, index: 2)
                encoder.setFragmentBuffer(meshUniformBuf, offset: 0, index: 2)

                var boundVertBuf = -1
                for i in translucentIndices {
                    let mesh = scene.meshes[i]
                    let uOffset = i * Self.uniformSlotStride
                    encoder.setVertexBufferOffset(uOffset, index: 2)
                    encoder.setFragmentBufferOffset(uOffset, index: 2)

                    if boundVertBuf != mesh.vertexSlice.bufferIndex {
                        encoder.setVertexBuffer(scene.vertexBuffers[mesh.vertexSlice.bufferIndex], offset: mesh.vertexSlice.byteOffset, index: 0)
                        boundVertBuf = mesh.vertexSlice.bufferIndex
                    } else {
                        encoder.setVertexBufferOffset(mesh.vertexSlice.byteOffset, index: 0)
                    }

                    encoder.drawIndexedPrimitives(
                        type: .triangle,
                        indexCount: mesh.indexSlice.count,
                        indexType: .uint32,
                        indexBuffer: scene.indexBuffers[mesh.indexSlice.bufferIndex],
                        indexBufferOffset: mesh.indexSlice.byteOffset
                    )
                }
            }
        }

        // 5. World XYZ Rulers + Fit Orange Caliper Measurement Line
        encodeOverlayLines(into: encoder, frameUniforms: &frameUniforms, slot: slot)
    }

    private func encodeOverlayLines(
        into encoder: MTLRenderCommandEncoder,
        frameUniforms: inout CADFrameUniforms,
        slot: Int
    ) {
        var depthLines: [ColoredLineVertex] = []
        var overlayLines: [ColoredLineVertex] = []

        if state.showRulers {
            appendWorldRulers(into: &depthLines)
        }

        if state.fitMode, let a = state.fitCaliperA, let bRaw = state.fitCaliperB {
            let b = state.fitApart != 0 ? (bRaw + state.fitPullVector * state.fitApart) : bRaw
            appendFitCaliper(from: a, to: b, into: &depthLines, overlay: &overlayLines)
        }

        let totalVerts = depthLines.count + overlayLines.count
        guard totalVerts > 0, let coloredLinePSO else { return }

        ensureLineRingCapacity(vertexCount: totalVerts)
        guard slot < lineVertexRing.count else { return }
        let lineBuf = lineVertexRing[slot]
        let dst = lineBuf.contents().assumingMemoryBound(to: ColoredLineVertex.self)

        if !depthLines.isEmpty {
            depthLines.withUnsafeBufferPointer { src in
                if let base = src.baseAddress {
                    dst.update(from: base, count: depthLines.count)
                }
            }
        }
        if !overlayLines.isEmpty {
            overlayLines.withUnsafeBufferPointer { src in
                if let base = src.baseAddress {
                    dst.advanced(by: depthLines.count).update(from: base, count: overlayLines.count)
                }
            }
        }

        encoder.setRenderPipelineState(coloredLinePSO)
        encoder.setVertexBuffer(lineBuf, offset: 0, index: 0)
        encoder.setVertexBytes(&frameUniforms, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)

        if !depthLines.isEmpty, let depthReadOnlyState {
            encoder.setDepthStencilState(depthReadOnlyState)
            encoder.drawPrimitives(type: .line, vertexStart: 0, vertexCount: depthLines.count)
        }

        if !overlayLines.isEmpty, let depthDisabledState {
            encoder.setDepthStencilState(depthDisabledState)
            encoder.drawPrimitives(type: .line, vertexStart: depthLines.count, vertexCount: overlayLines.count)
        }
    }

    private func appendWorldRulers(into lines: inout [ColoredLineVertex]) {
        let center = camera.target
        let halfSpan = max(min(camera.distance * 0.65, max(camera.sceneRadius * 2.4, 250.0)), 25.0)
        let tickStep: Float = halfSpan > 220 ? 50.0 : (halfSpan > 60 ? 10.0 : 5.0)
        let majorTickSize = tickStep * 0.16
        let minorTickSize = tickStep * 0.08

        let colX = SIMD4<Float>(0.910, 0.365, 0.365, 0.85) // #e85d5d
        let colY = SIMD4<Float>(0.322, 0.769, 0.486, 0.85) // #52c47c
        let colZ = SIMD4<Float>(0.329, 0.608, 0.961, 0.85) // #549bf5

        // Main X, Y, Z axes crossing camera target
        lines.append(ColoredLineVertex(position: center - SIMD3<Float>(halfSpan, 0, 0), color: colX))
        lines.append(ColoredLineVertex(position: center + SIMD3<Float>(halfSpan, 0, 0), color: colX))

        lines.append(ColoredLineVertex(position: center - SIMD3<Float>(0, halfSpan, 0), color: colY))
        lines.append(ColoredLineVertex(position: center + SIMD3<Float>(0, halfSpan, 0), color: colY))

        lines.append(ColoredLineVertex(position: center - SIMD3<Float>(0, 0, halfSpan), color: colZ))
        lines.append(ColoredLineVertex(position: center + SIMD3<Float>(0, 0, halfSpan), color: colZ))

        let tickCount = min(Int(halfSpan / tickStep), 24)
        for k in -tickCount...tickCount where k != 0 {
            let offset = Float(k) * tickStep
            let isMajor = (k % 5 == 0)
            let sz = isMajor ? majorTickSize : minorTickSize
            let alpha: Float = isMajor ? 0.78 : 0.44

            let cX = SIMD4<Float>(colX.x, colX.y, colX.z, alpha)
            let pX = center + SIMD3<Float>(offset, 0, 0)
            lines.append(ColoredLineVertex(position: pX - SIMD3<Float>(0, 0, sz), color: cX))
            lines.append(ColoredLineVertex(position: pX + SIMD3<Float>(0, 0, sz), color: cX))

            let cY = SIMD4<Float>(colY.x, colY.y, colY.z, alpha)
            let pY = center + SIMD3<Float>(0, offset, 0)
            lines.append(ColoredLineVertex(position: pY - SIMD3<Float>(0, 0, sz), color: cY))
            lines.append(ColoredLineVertex(position: pY + SIMD3<Float>(0, 0, sz), color: cY))

            let cZ = SIMD4<Float>(colZ.x, colZ.y, colZ.z, alpha)
            let pZ = center + SIMD3<Float>(0, 0, offset)
            lines.append(ColoredLineVertex(position: pZ - SIMD3<Float>(sz, 0, 0), color: cZ))
            lines.append(ColoredLineVertex(position: pZ + SIMD3<Float>(sz, 0, 0), color: cZ))
        }
    }

    private func appendFitCaliper(
        from a: SIMD3<Float>,
        to b: SIMD3<Float>,
        into depthLines: inout [ColoredLineVertex],
        overlay overlayLines: inout [ColoredLineVertex]
    ) {
        // Warm engineering orange #ff7a3c
        let brightOrange = SIMD4<Float>(1.000, 0.478, 0.235, 1.00)
        let ghostOrange  = SIMD4<Float>(1.000, 0.478, 0.235, 0.42)

        let delta = b - a
        let len = simd_length(delta)
        let dir = len > 1e-5 ? (delta / len) : camera.up
        var perp1 = simd_cross(dir, camera.forward)
        if simd_length_squared(perp1) < 1e-5 {
            perp1 = simd_cross(dir, camera.up)
        }
        perp1 = simd_normalize(perp1)
        let perp2 = simd_normalize(simd_cross(dir, perp1))

        let capHalf = max(camera.distance * 0.016, min(len * 0.18, 4.0))

        let emit: (inout [ColoredLineVertex], SIMD4<Float>) -> Void = { dst, col in
            // Main measurement stem
            dst.append(ColoredLineVertex(position: a, color: col))
            dst.append(ColoredLineVertex(position: b, color: col))

            // Caliper jaws & crosshairs at both endpoints
            for endPt in [a, b] {
                dst.append(ColoredLineVertex(position: endPt - perp1 * capHalf, color: col))
                dst.append(ColoredLineVertex(position: endPt + perp1 * capHalf, color: col))
                dst.append(ColoredLineVertex(position: endPt - perp2 * (capHalf * 0.65), color: col))
                dst.append(ColoredLineVertex(position: endPt + perp2 * (capHalf * 0.65), color: col))
            }
        }

        emit(&depthLines, brightOrange)
        emit(&overlayLines, ghostOrange)
    }

    // MARK: - Ring Buffer Allocation Helpers

    private func ensureUniformRingCapacity(meshCount: Int) {
        guard let device = self.device else { return }
        let needed = max(meshCount, 16)
        if needed <= meshUniformCapacity && meshUniformRing.count == Self.ringCount {
            return
        }
        let capacity = max(needed, meshUniformCapacity * 2)
        let bytes = capacity * Self.uniformSlotStride
        meshUniformRing = (0..<Self.ringCount).compactMap { _ in
            device.makeBuffer(length: bytes, options: .storageModeShared)
        }
        edgeUniformRing = (0..<Self.ringCount).compactMap { _ in
            device.makeBuffer(length: bytes, options: .storageModeShared)
        }
        meshUniformCapacity = capacity
        edgeUniformCapacity = capacity
    }

    private func ensureLineRingCapacity(vertexCount: Int) {
        guard let device = self.device else { return }
        let needed = max(vertexCount, 256)
        if needed <= lineVertexCapacity && lineVertexRing.count == Self.ringCount {
            return
        }
        let capacity = max(needed, lineVertexCapacity * 2)
        let bytes = capacity * MemoryLayout<ColoredLineVertex>.stride
        lineVertexRing = (0..<Self.ringCount).compactMap { _ in
            device.makeBuffer(length: bytes, options: .storageModeShared)
        }
        lineVertexCapacity = capacity
    }

    private static func translationMatrix(_ t: SIMD3<Float>) -> simd_float4x4 {
        simd_float4x4(
            SIMD4<Float>(1, 0, 0, 0),
            SIMD4<Float>(0, 1, 0, 0),
            SIMD4<Float>(0, 0, 1, 0),
            SIMD4<Float>(t.x, t.y, t.z, 1)
        )
    }

    // MARK: - AppKit Mouse, Trackpad & Gesture Interaction

    private func normalizedPoint(for event: NSEvent) -> SIMD2<Float> {
        let local = convert(event.locationInWindow, from: nil)
        let w = max(Float(bounds.width), 1.0)
        let h = max(Float(bounds.height), 1.0)
        return SIMD2<Float>(Float(local.x) / w, Float(local.y) / h)
    }

    public override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        let loc = convert(event.locationInWindow, from: nil)
        mouseDownPoint = loc
        lastDragPoint = loc
        totalDragDistance = 0
        dragMode = event.modifierFlags.contains(.shift) ? .pan : .orbit
    }

    public override func mouseDragged(with event: NSEvent) {
        let loc = convert(event.locationInWindow, from: nil)
        let dx = Float(loc.x - lastDragPoint.x)
        // AppKit view coordinates have +Y upward; OrbitCamera expects +deltaY downward (screen convention).
        let dy = Float(lastDragPoint.y - loc.y)
        lastDragPoint = loc
        totalDragDistance += hypot(CGFloat(dx), CGFloat(dy))

        if event.modifierFlags.contains(.shift) || dragMode == .pan {
            camera.pan(deltaX: dx, deltaY: dy, viewportHeight: Float(bounds.height))
        } else {
            camera.orbit(deltaX: dx, deltaY: dy)
        }
        notifyCameraChanged()
    }

    public override func mouseUp(with event: NSEvent) {
        defer { dragMode = .none }

        if totalDragDistance < 4.5 {
            if event.clickCount == 2 {
                // Double-click: focus selected solid if any, otherwise reset & frame entire assembly
                if let selId = state.selectedSolidId, let b = boundsForSolid(id: selId) {
                    camera.frameBounds(min: b.min, max: b.max, animated: true)
                    notifyCameraChanged()
                } else if let scene = uploadedScene {
                    camera.frameBounds(min: scene.sceneMin, max: scene.sceneMax, animated: true)
                    notifyCameraChanged()
                }
            } else if event.clickCount == 1 {
                let norm = normalizedPoint(for: event)
                let ray = camera.ray(atNormalizedPoint: norm, aspect: Float(bounds.width / max(bounds.height, 1)))
                onPickRay?(ray.origin, ray.direction)
            }
        }
    }

    public override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        lastDragPoint = convert(event.locationInWindow, from: nil)
        dragMode = .pan
    }

    public override func rightMouseDragged(with event: NSEvent) {
        let loc = convert(event.locationInWindow, from: nil)
        let dx = Float(loc.x - lastDragPoint.x)
        let dy = Float(lastDragPoint.y - loc.y)
        lastDragPoint = loc
        camera.pan(deltaX: dx, deltaY: dy, viewportHeight: Float(bounds.height))
        notifyCameraChanged()
    }

    public override func rightMouseUp(with event: NSEvent) {
        dragMode = .none
    }

    public override func otherMouseDown(with event: NSEvent) {
        lastDragPoint = convert(event.locationInWindow, from: nil)
        dragMode = .pan
    }

    public override func otherMouseDragged(with event: NSEvent) {
        let loc = convert(event.locationInWindow, from: nil)
        let dx = Float(loc.x - lastDragPoint.x)
        let dy = Float(lastDragPoint.y - loc.y)
        lastDragPoint = loc
        camera.pan(deltaX: dx, deltaY: dy, viewportHeight: Float(bounds.height))
        notifyCameraChanged()
    }

    public override func otherMouseUp(with event: NSEvent) {
        dragMode = .none
    }

    public override func scrollWheel(with event: NSEvent) {
        let norm = normalizedPoint(for: event)
        let wantsZoom = !event.hasPreciseScrollingDeltas
            || event.modifierFlags.contains(.command)
            || event.modifierFlags.contains(.option)

        if wantsZoom {
            let delta = event.hasPreciseScrollingDeltas
                ? Float(event.scrollingDeltaY) * 0.008
                : Float(event.scrollingDeltaY) * 0.06
            guard abs(delta) > 1e-5 else { return }
            let factor = exp(-delta)
            camera.zoom(scaleFactor: factor, anchorNormalizedPoint: norm)
            notifyCameraChanged()
        } else {
            // Two-finger trackpad pan
            let dx = Float(event.scrollingDeltaX) * 0.85
            let dy = Float(event.scrollingDeltaY) * 0.85
            camera.pan(deltaX: dx, deltaY: dy, viewportHeight: Float(bounds.height))
            notifyCameraChanged()
        }
    }

    public override func magnify(with event: NSEvent) {
        let mag = Float(event.magnification)
        guard abs(mag) > 1e-5 else { return }
        let factor = max(0.5, min(2.0, 1.0 / (1.0 + mag)))
        let norm = normalizedPoint(for: event)
        camera.zoom(scaleFactor: factor, anchorNormalizedPoint: norm)
        notifyCameraChanged()
    }

    public override func mouseMoved(with event: NSEvent) {
        guard dragMode == .none, let onHoverRay else { return }
        let now = CACurrentMediaTime()
        if now - lastHoverTimestamp < 0.045 { return }
        lastHoverTimestamp = now
        let norm = normalizedPoint(for: event)
        let ray = camera.ray(atNormalizedPoint: norm, aspect: Float(bounds.width / max(bounds.height, 1)))
        onHoverRay(ray.origin, ray.direction)
    }
}

// MARK: - SwiftUI NSViewRepresentable Wrapper

public struct CADMetalView: NSViewRepresentable {
    public var sceneBuffers: UnsafePointer<BomcadSceneBuffers>?
    public var sceneRevision: Int
    public var controller: CADViewportController?
    public var camera: OrbitCamera?

    public var blueprintXRay: Bool
    public var showRulers: Bool
    public var showEdges: Bool
    public var sectionEnabled: Bool
    public var sectionAxis: SectionAxis
    public var sectionOffset: Float
    public var sectionFlipped: Bool
    public var selectedSolidId: String?
    public var hoveredSolidId: String?
    public var hiddenSolidIds: Set<String>
    public var isolatedSolidId: String?

    public var fitMode: Bool
    public var fitHostSolid: String?
    public var fitMateSolid: String?
    public var fitApart: Float
    public var fitPullVector: SIMD3<Float>
    public var fitCaliperA: SIMD3<Float>?
    public var fitCaliperB: SIMD3<Float>?

    public var cameraPreset: CameraPresetRequest?
    public var isOrthographic: Bool

    public var onPickRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)?
    public var onHoverRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)?

    public init(
        sceneBuffers: UnsafePointer<BomcadSceneBuffers>?,
        sceneRevision: Int = 0,
        controller: CADViewportController? = nil,
        camera: OrbitCamera? = nil,
        blueprintXRay: Bool = false,
        showRulers: Bool = false,
        showEdges: Bool = true,
        sectionEnabled: Bool = false,
        sectionAxis: SectionAxis = .z,
        sectionOffset: Float = 0,
        sectionFlipped: Bool = false,
        selectedSolidId: String? = nil,
        hoveredSolidId: String? = nil,
        hiddenSolidIds: Set<String> = [],
        isolatedSolidId: String? = nil,
        fitMode: Bool = false,
        fitHostSolid: String? = nil,
        fitMateSolid: String? = nil,
        fitApart: Float = 0,
        fitPullVector: SIMD3<Float> = SIMD3<Float>(0, 0, 1),
        fitCaliperA: SIMD3<Float>? = nil,
        fitCaliperB: SIMD3<Float>? = nil,
        cameraPreset: CameraPresetRequest? = nil,
        isOrthographic: Bool = false,
        onPickRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)? = nil,
        onHoverRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)? = nil
    ) {
        self.sceneBuffers = sceneBuffers
        self.sceneRevision = sceneRevision
        self.controller = controller
        self.camera = camera
        self.blueprintXRay = blueprintXRay
        self.showRulers = showRulers
        self.showEdges = showEdges
        self.sectionEnabled = sectionEnabled
        self.sectionAxis = sectionAxis
        self.sectionOffset = sectionOffset
        self.sectionFlipped = sectionFlipped
        self.selectedSolidId = selectedSolidId
        self.hoveredSolidId = hoveredSolidId
        self.hiddenSolidIds = hiddenSolidIds
        self.isolatedSolidId = isolatedSolidId
        self.fitMode = fitMode
        self.fitHostSolid = fitHostSolid
        self.fitMateSolid = fitMateSolid
        self.fitApart = fitApart
        self.fitPullVector = fitPullVector
        self.fitCaliperA = fitCaliperA
        self.fitCaliperB = fitCaliperB
        self.cameraPreset = cameraPreset
        self.isOrthographic = isOrthographic
        self.onPickRay = onPickRay
        self.onHoverRay = onHoverRay
    }

    /// Convenience initializer accepting `UnsafeMutablePointer<BomcadSceneBuffers>?` directly from `bomcad_load_scene`.
    public init(
        sceneBuffers: UnsafeMutablePointer<BomcadSceneBuffers>?,
        sceneRevision: Int = 0,
        controller: CADViewportController? = nil,
        camera: OrbitCamera? = nil,
        blueprintXRay: Bool = false,
        showRulers: Bool = false,
        showEdges: Bool = true,
        sectionEnabled: Bool = false,
        sectionAxis: SectionAxis = .z,
        sectionOffset: Float = 0,
        sectionFlipped: Bool = false,
        selectedSolidId: String? = nil,
        hoveredSolidId: String? = nil,
        hiddenSolidIds: Set<String> = [],
        isolatedSolidId: String? = nil,
        fitMode: Bool = false,
        fitHostSolid: String? = nil,
        fitMateSolid: String? = nil,
        fitApart: Float = 0,
        fitPullVector: SIMD3<Float> = SIMD3<Float>(0, 0, 1),
        fitCaliperA: SIMD3<Float>? = nil,
        fitCaliperB: SIMD3<Float>? = nil,
        cameraPreset: CameraPresetRequest? = nil,
        isOrthographic: Bool = false,
        onPickRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)? = nil,
        onHoverRay: ((SIMD3<Float>, SIMD3<Float>) -> Void)? = nil
    ) {
        self.init(
            sceneBuffers: sceneBuffers.map { UnsafePointer($0) },
            sceneRevision: sceneRevision,
            controller: controller,
            camera: camera,
            blueprintXRay: blueprintXRay,
            showRulers: showRulers,
            showEdges: showEdges,
            sectionEnabled: sectionEnabled,
            sectionAxis: sectionAxis,
            sectionOffset: sectionOffset,
            sectionFlipped: sectionFlipped,
            selectedSolidId: selectedSolidId,
            hoveredSolidId: hoveredSolidId,
            hiddenSolidIds: hiddenSolidIds,
            isolatedSolidId: isolatedSolidId,
            fitMode: fitMode,
            fitHostSolid: fitHostSolid,
            fitMateSolid: fitMateSolid,
            fitApart: fitApart,
            fitPullVector: fitPullVector,
            fitCaliperA: fitCaliperA,
            fitCaliperB: fitCaliperB,
            cameraPreset: cameraPreset,
            isOrthographic: isOrthographic,
            onPickRay: onPickRay,
            onHoverRay: onHoverRay
        )
    }

    @MainActor
    public final class Coordinator {
        var lastPresetRequestId: UUID?
        var lastOrtho: Bool?
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> CADMetalMTKView {
        let resolvedCamera = controller?.camera ?? camera ?? OrbitCamera()
        let view = CADMetalMTKView(
            frame: NSRect(x: 0, y: 0, width: 800, height: 600),
            device: MTLCreateSystemDefaultDevice(),
            camera: resolvedCamera
        )
        view.controller = controller
        controller?.mtkView = view
        applyState(to: view, coordinator: context.coordinator)
        return view
    }

    public func updateNSView(_ nsView: CADMetalMTKView, context: Context) {
        nsView.controller = controller
        controller?.mtkView = nsView
        applyState(to: nsView, coordinator: context.coordinator)
    }

    private func applyState(to view: CADMetalMTKView, coordinator: Coordinator) {
        view.onPickRay = onPickRay
        view.onHoverRay = onHoverRay

        var nextState = CADViewportState()
        nextState.blueprintXRay = blueprintXRay
        nextState.showRulers = showRulers
        nextState.showEdges = showEdges
        nextState.sectionEnabled = sectionEnabled
        nextState.sectionAxis = sectionAxis
        nextState.sectionOffset = sectionOffset
        nextState.sectionFlipped = sectionFlipped
        nextState.selectedSolidId = selectedSolidId
        nextState.hoveredSolidId = hoveredSolidId
        nextState.hiddenSolidIds = hiddenSolidIds
        nextState.isolatedSolidId = isolatedSolidId
        nextState.fitMode = fitMode
        nextState.fitHostSolid = fitHostSolid
        nextState.fitMateSolid = fitMateSolid
        nextState.fitApart = fitApart
        nextState.fitPullVector = fitPullVector
        nextState.fitCaliperA = fitCaliperA
        nextState.fitCaliperB = fitCaliperB
        view.state = nextState

        if coordinator.lastOrtho != isOrthographic {
            coordinator.lastOrtho = isOrthographic
            if view.camera.isOrthographic != isOrthographic {
                view.camera.isOrthographic = isOrthographic
                view.notifyCameraChanged()
            }
        }

        view.loadSceneIfNeeded(sceneBuffers, revision: sceneRevision)

        if let req = cameraPreset, coordinator.lastPresetRequestId != req.id {
            coordinator.lastPresetRequestId = req.id
            view.camera.snap(to: req.preset, animated: req.animated)
            view.notifyCameraChanged()
        }
    }
}
