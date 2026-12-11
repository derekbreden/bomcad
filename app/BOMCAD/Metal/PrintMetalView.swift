import AppKit
import BomcadFFI
import Foundation
import Metal
import MetalKit
import QuartzCore
import SwiftUI
import simd

// MARK: - Print Viewport Enums, Telemetry & Controller

public enum PrintColorMode: UInt32, CaseIterable, Identifiable, Sendable {
    case type = 0
    case height = 1
    case filament = 2

    public var id: UInt32 { rawValue }

    public var displayName: String {
        switch self {
        case .type: "Type"
        case .height: "Height"
        case .filament: "Filament"
        }
    }
}

public enum PrintCameraMode: String, CaseIterable, Identifiable, Sendable {
    case print
    case followNozzle
    case wholePrinter

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .print: "Print"
        case .followNozzle: "Follow nozzle"
        case .wholePrinter: "Whole printer"
        }
    }
}

public struct PrintRoadKindMask: OptionSet, Sendable {
    public let rawValue: UInt32
    public init(rawValue: UInt32) { self.rawValue = rawValue }

    public static let model     = PrintRoadKindMask(rawValue: 1 << 0)
    public static let support   = PrintRoadKindMask(rawValue: 1 << 1)
    public static let interface = PrintRoadKindMask(rawValue: 1 << 2)
    public static let bridge    = PrintRoadKindMask(rawValue: 1 << 3)
    public static let all: PrintRoadKindMask = [.model, .support, .interface, .bridge]
}

public struct PrintTelemetry: Equatable, Sendable {
    public var nozzlePosition: SIMD3<Float> = .zero
    public var speed: Float = 0
    public var layer: UInt32 = 1
    public var featureId: UInt32 = 0
    public var depositedCount: UInt32 = 0
    public var totalRoadCount: UInt32 = 0
    public var currentTime: Float = 0
    public var totalSeconds: Float = 0

    public init() {}
}

/// Reference controller for driving the 3D Print toolpath viewport and exporting PNG snapshots.
@Observable
@MainActor
public final class PrintViewportController {
    public let camera: OrbitCamera
    public private(set) var telemetry: PrintTelemetry = PrintTelemetry()
    public private(set) var bedWidth: Float = 256
    public private(set) var bedDepth: Float = 256
    public private(set) var firstLayer: UInt32 = 1
    public private(set) var lastLayer: UInt32 = 1
    public private(set) var totalSeconds: Float = 0
    public private(set) var roadCount: UInt32 = 0

    @ObservationIgnored internal weak var mtkView: PrintMetalMTKView?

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

    public func framePrint(animated: Bool = true) {
        mtkView?.framePrint(animated: animated)
    }

    public func frameWholePrinter(animated: Bool = true) {
        mtkView?.frameWholePrinter(animated: animated)
    }

    public func requestRedraw() {
        mtkView?.requestRedraw()
    }

    internal func updateMetadata(
        bedWidth: Float,
        bedDepth: Float,
        firstLayer: UInt32,
        lastLayer: UInt32,
        totalSeconds: Float,
        roadCount: UInt32
    ) {
        self.bedWidth = bedWidth
        self.bedDepth = bedDepth
        self.firstLayer = firstLayer
        self.lastLayer = lastLayer
        self.totalSeconds = totalSeconds
        self.roadCount = roadCount
    }

    internal func updateTelemetry(_ next: PrintTelemetry) {
        telemetry = next
    }
}

// MARK: - Uploaded GPU Print Data

private struct TrackSampleCopy {
    let x: Float
    let y: Float
    let z: Float
    let speed: Float
    let layer: UInt32
    let featureId: UInt32
    let deposited: UInt32
}

private final class UploadedPrintData {
    let bedWidth: Float
    let bedDepth: Float
    let bedOriginX: Float
    let bedOriginY: Float
    let totalSeconds: Float
    let defaultSpeed: Float
    let sampleInterval: Float
    let firstLayer: UInt32
    let lastLayer: UInt32
    let boundsMin: SIMD3<Float>
    let boundsMax: SIMD3<Float>
    let roadBuffer: MTLBuffer?
    let roadCount: Int
    let track: [TrackSampleCopy]
    let layerToLastSampleIndex: [UInt32: Int]
    let estimatedLayerHeight: Float

    init(device: MTLDevice, buf: BomcadPrintBuffers) {
        let bw = max(buf.bed_width, 50.0)
        let bd = max(buf.bed_depth, 50.0)
        self.bedWidth = bw
        self.bedDepth = bd
        self.totalSeconds = max(buf.total_seconds, 0.0)
        self.defaultSpeed = buf.default_speed > 0 ? buf.default_speed : 60.0
        self.sampleInterval = buf.sample_interval > 0 ? buf.sample_interval : 0.25
        self.firstLayer = buf.first_layer
        self.lastLayer = max(buf.last_layer, buf.first_layer)

        let bMin = SIMD3<Float>(buf.bounds_min.0, buf.bounds_min.1, buf.bounds_min.2)
        let bMax = SIMD3<Float>(buf.bounds_max.0, buf.bounds_max.1, buf.bounds_max.2)
        self.boundsMin = bMin
        self.boundsMax = bMax

        // Auto-align PEI bed with either [0, bed] slicer space or centered [-bed/2, +bed/2] space
        if bMin.x >= -2.0 && bMin.y >= -2.0 && bMax.x <= bw + 4.0 && bMax.y <= bd + 4.0 {
            self.bedOriginX = 0.0
            self.bedOriginY = 0.0
        } else if bMin.x >= -bw * 0.5 - 4.0 && bMax.x <= bw * 0.5 + 4.0 &&
                  bMin.y >= -bd * 0.5 - 4.0 && bMax.y <= bd * 0.5 + 4.0 {
            self.bedOriginX = -bw * 0.5
            self.bedOriginY = -bd * 0.5
        } else {
            self.bedOriginX = 0.5 * (bMin.x + bMax.x) - bw * 0.5
            self.bedOriginY = 0.5 * (bMin.y + bMax.y) - bd * 0.5
        }

        // Single-pass memcpy upload of all BomcadRoadInstance records (40 bytes each -> 23.2 MB for 581k beads)
        let rCount = Int(buf.road_count)
        self.roadCount = rCount
        if rCount > 0, let roadsPtr = buf.roads {
            let byteLen = rCount * MemoryLayout<BomcadRoadInstance>.stride
            if let gpuBuf = device.makeBuffer(
                length: byteLen,
                options: [.storageModeShared, .cpuCacheModeWriteCombined]
            ) {
                memcpy(gpuBuf.contents(), UnsafeRawPointer(roadsPtr), byteLen)
                self.roadBuffer = gpuBuf
            } else {
                self.roadBuffer = nil
            }
        } else {
            self.roadBuffer = nil
        }

        // Copy lightweight TrackSample array to Swift for instant CPU interpolation & layer scrubbing
        let tCount = Int(buf.track_count)
        var samples: [TrackSampleCopy] = []
        var layerMap: [UInt32: Int] = [:]
        if tCount > 0, let trackPtr = buf.track {
            samples.reserveCapacity(tCount)
            for i in 0..<tCount {
                let s = trackPtr[i]
                let item = TrackSampleCopy(
                    x: s.x,
                    y: s.y,
                    z: s.z,
                    speed: s.speed,
                    layer: s.layer,
                    featureId: s.feature_id,
                    deposited: min(s.deposited, buf.road_count)
                )
                samples.append(item)
                layerMap[s.layer] = i
            }
        }
        self.track = samples
        self.layerToLastSampleIndex = layerMap

        let layerSpan = max(Int(self.lastLayer) - Int(self.firstLayer), 1)
        let zSpan = max(bMax.z - max(bMin.z, 0.0), 0.2)
        self.estimatedLayerHeight = max(0.08, min(0.60, zSpan / Float(layerSpan)))
    }

    /// Evaluates interpolated nozzle pose, layer, and exact deposited bead count at `time` seconds.
    func sample(at time: Float) -> PrintTelemetry {
        var out = PrintTelemetry()
        out.totalRoadCount = UInt32(roadCount)
        out.totalSeconds = totalSeconds
        out.currentTime = max(0.0, min(time, totalSeconds))

        guard !track.isEmpty else {
            out.nozzlePosition = SIMD3<Float>(
                0.5 * (boundsMin.x + boundsMax.x),
                0.5 * (boundsMin.y + boundsMax.y),
                boundsMax.z
            )
            out.layer = lastLayer
            out.depositedCount = UInt32(roadCount)
            return out
        }

        if track.count == 1 || totalSeconds <= 1e-5 {
            let s = track[0]
            out.nozzlePosition = SIMD3<Float>(s.x, s.y, s.z)
            out.speed = s.speed
            out.layer = s.layer
            out.featureId = s.featureId
            out.depositedCount = s.deposited
            return out
        }

        let frac = max(0.0, min(1.0, out.currentTime / totalSeconds))
        let fIdx = frac * Float(track.count - 1)
        let i0 = max(0, min(track.count - 1, Int(floor(fIdx))))
        let i1 = min(track.count - 1, i0 + 1)
        let t = fIdx - Float(i0)

        let s0 = track[i0]
        let s1 = track[i1]

        let p0 = SIMD3<Float>(s0.x, s0.y, s0.z)
        let p1 = SIMD3<Float>(s1.x, s1.y, s1.z)
        out.nozzlePosition = simd_mix(p0, p1, SIMD3<Float>(repeating: t))
        out.speed = s0.speed + (s1.speed - s0.speed) * t
        out.layer = t < 0.5 ? s0.layer : s1.layer
        out.featureId = t < 0.5 ? s0.featureId : s1.featureId

        let dep0 = Float(s0.deposited)
        let dep1 = Float(s1.deposited)
        let dep = UInt32(max(0, min(Float(roadCount), round(dep0 + (dep1 - dep0) * t))))
        out.depositedCount = dep
        return out
    }

    /// Maps a requested layer number to the playback timestamp at the end of that layer.
    func timeForLayer(_ targetLayer: UInt32) -> Float {
        guard !track.isEmpty, totalSeconds > 0 else { return 0 }
        let clamped = max(firstLayer, min(lastLayer, targetLayer))
        if let idx = layerToLastSampleIndex[clamped] {
            return (Float(idx) / Float(max(track.count - 1, 1))) * totalSeconds
        }
        // Fallback: binary/linear search for nearest layer <= clamped
        var bestIdx = 0
        for (i, s) in track.enumerated() {
            if s.layer <= clamped {
                bestIdx = i
            } else {
                break
            }
        }
        return (Float(bestIdx) / Float(max(track.count - 1, 1))) * totalSeconds
    }
}

// MARK: - Procedural Nozzle Mesh Builder

private struct ProceduralNozzleGPU {
    let tipVertexBuffer: MTLBuffer
    let tipIndexBuffer: MTLBuffer
    let tipIndexCount: Int
    let blockVertexBuffer: MTLBuffer
    let blockIndexBuffer: MTLBuffer
    let blockIndexCount: Int

    init?(device: MTLDevice) {
        // Brass/hardened-steel tapered nozzle tip + hex collar (apex at Z = 0)
        let tipProfile: [(r: Float, z: Float)] = [
            (0.05, 0.00),
            (0.32, 0.05),
            (1.95, 2.75),
            (2.45, 3.05),
            (3.25, 3.35),
            (3.25, 6.00),
            (2.60, 6.20),
            (0.05, 6.20)
        ]
        // Dark anodized heater block / thermal sleeve above nozzle
        let blockProfile: [(r: Float, z: Float)] = [
            (2.20, 6.15),
            (4.50, 6.45),
            (4.50, 11.40),
            (3.90, 11.80),
            (0.05, 11.80)
        ]

        guard let tip = Self.buildLathe(device: device, profile: tipProfile, segments: 24),
              let block = Self.buildLathe(device: device, profile: blockProfile, segments: 24) else {
            return nil
        }

        tipVertexBuffer = tip.vb
        tipIndexBuffer = tip.ib
        tipIndexCount = tip.count
        blockVertexBuffer = block.vb
        blockIndexBuffer = block.ib
        blockIndexCount = block.count
    }

    private static func buildLathe(
        device: MTLDevice,
        profile: [(r: Float, z: Float)],
        segments: Int
    ) -> (vb: MTLBuffer, ib: MTLBuffer, count: Int)? {
        var verts: [Float] = [] // interleaved [px, py, pz, nx, ny, nz]
        var indices: [UInt32] = []

        for ringIdx in 0..<(profile.count - 1) {
            let p0 = profile[ringIdx]
            let p1 = profile[ringIdx + 1]
            let dr = p1.r - p0.r
            let dz = p1.z - p0.z
            let segLen = max(hypot(dr, dz), 1e-5)
            // Outward profile normal in (r, z) plane: (dz, -dr)
            let nr = dz / segLen
            let nz = -dr / segLen

            let baseVert = UInt32(verts.count / 6)
            for s in 0...segments {
                let theta = (Float(s) / Float(segments)) * 2.0 * .pi
                let c = cos(theta)
                let sn = sin(theta)

                // Lower ring vertex
                verts.append(contentsOf: [p0.r * c, p0.r * sn, p0.z, nr * c, nr * sn, nz])
                // Upper ring vertex
                verts.append(contentsOf: [p1.r * c, p1.r * sn, p1.z, nr * c, nr * sn, nz])
            }

            for s in 0..<segments {
                let v0 = baseVert + UInt32(s * 2)
                let v1 = v0 + 1
                let v2 = v0 + 2
                let v3 = v0 + 3
                indices.append(contentsOf: [v0, v2, v3, v0, v3, v1])
            }
        }

        guard let vb = device.makeBuffer(
            bytes: verts,
            length: verts.count * MemoryLayout<Float>.stride,
            options: .storageModeShared
        ),
        let ib = device.makeBuffer(
            bytes: indices,
            length: indices.count * MemoryLayout<UInt32>.stride,
            options: .storageModeShared
        ) else {
            return nil
        }
        return (vb, ib, indices.count)
    }
}

// MARK: - Interactive Metal Print Toolpath MTKView

@MainActor
public final class PrintMetalMTKView: MTKView, MTKViewDelegate {
    public let camera: OrbitCamera
    public weak var controller: PrintViewportController?

    // Playback & visualization configuration
    public var isPlaying: Bool = false {
        didSet {
            if isPlaying != oldValue {
                lastFrameTimestamp = CACurrentMediaTime()
                updateRunLoopState()
            }
        }
    }
    public var playbackSpeed: Float = 24.0
    public var colorMode: PrintColorMode = .type { didSet { if colorMode != oldValue { requestRedraw() } } }
    public var cameraMode: PrintCameraMode = .print {
        didSet {
            if cameraMode != oldValue {
                applyCameraMode(cameraMode, animated: true)
            }
        }
    }
    public var sliceFocus: Bool = false { didSet { if sliceFocus != oldValue { requestRedraw() } } }
    public var kindFilterMask: UInt32 = PrintRoadKindMask.all.rawValue {
        didSet { if kindFilterMask != oldValue { requestRedraw() } }
    }

    // Callbacks back to SwiftUI bindings
    public var onTimeChanged: ((Float, UInt32) -> Void)?
    public var onPlayingChanged: ((Bool) -> Void)?
    public var onTelemetryUpdate: ((PrintTelemetry) -> Void)?

    // Metal pipeline objects
    private var commandQueue: MTLCommandQueue?
    private var backdropPSO: MTLRenderPipelineState?
    private var buildPlatePSO: MTLRenderPipelineState?
    private var beadOpaquePSO: MTLRenderPipelineState?
    private var beadDepthOnlyPSO: MTLRenderPipelineState?
    private var beadTranslucentPSO: MTLRenderPipelineState?
    private var nozzlePSO: MTLRenderPipelineState?
    private var coloredLinePSO: MTLRenderPipelineState?

    private var depthDisabledState: MTLDepthStencilState?
    private var depthReadWriteState: MTLDepthStencilState?
    private var depthEqualReadOnlyState: MTLDepthStencilState?
    private var depthLessReadOnlyState: MTLDepthStencilState?

    // Static geometry templates
    private var beadTemplateVertexBuffer: MTLBuffer?
    private var beadTemplateIndexBuffer: MTLBuffer?
    private var beadTemplateIndexCount: Int = 0
    private var nozzleMesh: ProceduralNozzleGPU?
    private var printerCageBuffer: MTLBuffer?
    private var printerCageVertexCount: Int = 0

    // Uploaded print buffers
    private var uploadedPrint: UploadedPrintData?
    private var loadedPrintPointer: UInt = 0
    private var loadedPrintRevision: Int = -1

    // Live playback state
    private var currentPlaybackTime: Float = 0
    private var currentLayerValue: UInt32 = 1
    private var lastFrameTimestamp: CFTimeInterval = CACurrentMediaTime()
    private var lastReportedTime: Float = -1
    private var lastReportedLayer: UInt32 = 0
    private var lastUIReportTimestamp: CFTimeInterval = 0
    private let renderStartTime: CFTimeInterval = CACurrentMediaTime()

    // Interaction state
    private enum DragMode { case none, orbit, pan }
    private var dragMode: DragMode = .none
    private var lastDragPoint: NSPoint = .zero
    private var totalDragDistance: CGFloat = 0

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
        buildBeadTemplate(device: device)
        nozzleMesh = ProceduralNozzleGPU(device: device)
    }

    private func buildPipelines(device: MTLDevice) {
        guard let library = try? MetalShaders.makeLibrary(device: device) else {
            assertionFailure("Failed to compile BOMCAD MSL 2.4 shaders at runtime")
            return
        }

        let msaa = sampleCount

        // 1. Studio Backdrop
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.Backdrop"
            desc.vertexFunction = library.makeFunction(name: "backdropVertex")
            desc.fragmentFunction = library.makeFunction(name: "backdropFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            backdropPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 2. Textured Charcoal PEI Build Plate
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.BuildPlate"
            desc.vertexFunction = library.makeFunction(name: "buildPlateVertex")
            desc.fragmentFunction = library.makeFunction(name: "buildPlateFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            buildPlatePSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 3. Instanced Print Beads (Opaque)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.BeadsOpaque"
            desc.vertexFunction = library.makeFunction(name: "beadVertex")
            desc.fragmentFunction = library.makeFunction(name: "beadFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            beadOpaquePSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 4. Instanced Print Beads (Depth-Only Prepass for Slice Focus Lower Layers)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.BeadsDepthOnly"
            desc.vertexFunction = library.makeFunction(name: "beadVertex")
            desc.fragmentFunction = library.makeFunction(name: "beadDepthOnlyFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.colorAttachments[0].writeMask = []
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            beadDepthOnlyPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 5. Instanced Print Beads (Translucent Slate-Navy Lower Layers)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.BeadsTranslucent"
            desc.vertexFunction = library.makeFunction(name: "beadVertex")
            desc.fragmentFunction = library.makeFunction(name: "beadFragment")
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.colorAttachments[0].isBlendingEnabled = true
            desc.colorAttachments[0].sourceRGBBlendFactor = .sourceAlpha
            desc.colorAttachments[0].destinationRGBBlendFactor = .oneMinusSourceAlpha
            desc.colorAttachments[0].sourceAlphaBlendFactor = .one
            desc.colorAttachments[0].destinationAlphaBlendFactor = .oneMinusSourceAlpha
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            beadTranslucentPSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 6. Metallic Nozzle PBR Pass (reuses Studio CAD PBR shader)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.Nozzle"
            desc.vertexFunction = library.makeFunction(name: "cadVertex")
            desc.fragmentFunction = library.makeFunction(name: "cadFragment")
            desc.vertexDescriptor = MetalShaders.makeCADVertexDescriptor()
            desc.rasterSampleCount = msaa
            desc.colorAttachments[0].pixelFormat = colorPixelFormat
            desc.depthAttachmentPixelFormat = depthStencilPixelFormat
            nozzlePSO = try? device.makeRenderPipelineState(descriptor: desc)
        }

        // 7. Build Volume Cage Lines (Whole Printer Mode)
        do {
            let desc = MTLRenderPipelineDescriptor()
            desc.label = "BOMCAD.Print.CageLines"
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

        let dEq = MTLDepthStencilDescriptor()
        dEq.depthCompareFunction = .equal
        dEq.isDepthWriteEnabled = false
        depthEqualReadOnlyState = device.makeDepthStencilState(descriptor: dEq)

        let dLessRO = MTLDepthStencilDescriptor()
        dLessRO.depthCompareFunction = .less
        dLessRO.isDepthWriteEnabled = false
        depthLessReadOnlyState = device.makeDepthStencilState(descriptor: dLessRO)
    }

    /// Builds the static 6-vertex rounded-stadium cross-section prism (24 vertices, 60 indices).
    private func buildBeadTemplate(device: MTLDevice) {
        // 6-vertex flattened stadium profile mimicking real FDM extruded filament
        let profile: [(s: Float, u: Float, ns: Float, nu: Float)] = [
            ( 1.00,  0.00,  1.00,  0.00), // 0: right apex
            ( 0.62,  0.96,  0.45,  0.89), // 1: top-right shoulder
            (-0.62,  0.96, -0.45,  0.89), // 2: top-left shoulder
            (-1.00,  0.00, -1.00,  0.00), // 3: left apex
            (-0.62, -0.96, -0.45, -0.89), // 4: bottom-left shoulder
            ( 0.62, -0.96,  0.45, -0.89)  // 5: bottom-right shoulder
        ]

        var verts: [BeadTemplateVertex] = []
        verts.reserveCapacity(24)

        // 0..5: start side ring (alongT = 0)
        for p in profile {
            verts.append(BeadTemplateVertex(side: p.s, up: p.u, alongT: 0, capSign: 0, nSide: p.ns, nUp: p.nu))
        }
        // 6..11: end side ring (alongT = 1)
        for p in profile {
            verts.append(BeadTemplateVertex(side: p.s, up: p.u, alongT: 1, capSign: 0, nSide: p.ns, nUp: p.nu))
        }
        // 12..17: start cap ring (flat normal -T)
        for p in profile {
            verts.append(BeadTemplateVertex(side: p.s, up: p.u, alongT: 0, capSign: -1, nSide: 0, nUp: 0))
        }
        // 18..23: end cap ring (flat normal +T)
        for p in profile {
            verts.append(BeadTemplateVertex(side: p.s, up: p.u, alongT: 1, capSign: 1, nSide: 0, nUp: 0))
        }

        var indices: [UInt16] = []
        indices.reserveCapacity(60)

        // 6 side quads (CCW outward in right-handed (side, up, T) basis)
        for i in 0..<6 {
            let j = (i + 1) % 6
            let a0 = UInt16(i)
            let a1 = UInt16(j)
            let b0 = UInt16(i + 6)
            let b1 = UInt16(j + 6)
            indices.append(contentsOf: [a0, a1, b1, a0, b1, b0])
        }

        // Start cap (normal -T)
        indices.append(contentsOf: [12, 14, 13, 12, 15, 14, 12, 16, 15, 12, 17, 16])
        // End cap (normal +T)
        indices.append(contentsOf: [18, 19, 20, 18, 20, 21, 18, 21, 22, 18, 22, 23])

        beadTemplateVertexBuffer = device.makeBuffer(
            bytes: verts,
            length: verts.count * MemoryLayout<BeadTemplateVertex>.stride,
            options: .storageModeShared
        )
        beadTemplateIndexBuffer = device.makeBuffer(
            bytes: indices,
            length: indices.count * MemoryLayout<UInt16>.stride,
            options: .storageModeShared
        )
        beadTemplateIndexCount = indices.count
    }

    private func rebuildPrinterCage(device: MTLDevice, printData: UploadedPrintData) {
        let x0 = printData.bedOriginX
        let y0 = printData.bedOriginY
        let x1 = x0 + printData.bedWidth
        let y1 = y0 + printData.bedDepth
        let z1 = max(250.0, printData.boundsMax.z + 24.0)

        let col = SIMD4<Float>(0.54, 0.62, 0.68, 0.32)
        let p: [SIMD3<Float>] = [
            SIMD3<Float>(x0, y0, 0), SIMD3<Float>(x1, y0, 0),
            SIMD3<Float>(x1, y1, 0), SIMD3<Float>(x0, y1, 0),
            SIMD3<Float>(x0, y0, z1), SIMD3<Float>(x1, y0, z1),
            SIMD3<Float>(x1, y1, z1), SIMD3<Float>(x0, y1, z1)
        ]

        // 4 vertical posts + 4 top perimeter bars
        let edges: [(Int, Int)] = [
            (0, 4), (1, 5), (2, 6), (3, 7),
            (4, 5), (5, 6), (6, 7), (7, 4)
        ]
        var verts: [ColoredLineVertex] = []
        verts.reserveCapacity(edges.count * 2)
        for (a, b) in edges {
            verts.append(ColoredLineVertex(position: p[a], color: col))
            verts.append(ColoredLineVertex(position: p[b], color: col))
        }

        printerCageBuffer = device.makeBuffer(
            bytes: verts,
            length: verts.count * MemoryLayout<ColoredLineVertex>.stride,
            options: .storageModeShared
        )
        printerCageVertexCount = verts.count
    }

    // MARK: - Print Buffer Upload & Scrubbing

    public func loadPrintIfNeeded(
        _ printPtr: UnsafePointer<BomcadPrintBuffers>?,
        revision: Int = 0
    ) {
        let addr = printPtr.map { UInt(bitPattern: $0) } ?? 0
        if addr == loadedPrintPointer && revision == loadedPrintRevision {
            return
        }
        loadedPrintPointer = addr
        loadedPrintRevision = revision

        // Free old GPU buffer first to keep RAM footprint flat on 8 GB Apple M3
        uploadedPrint = nil
        printerCageBuffer = nil
        printerCageVertexCount = 0

        guard let ptr = printPtr, let device = self.device else {
            requestRedraw()
            return
        }

        let data = UploadedPrintData(device: device, buf: ptr.pointee)
        uploadedPrint = data
        rebuildPrinterCage(device: device, printData: data)

        controller?.updateMetadata(
            bedWidth: data.bedWidth,
            bedDepth: data.bedDepth,
            firstLayer: data.firstLayer,
            lastLayer: data.lastLayer,
            totalSeconds: data.totalSeconds,
            roadCount: UInt32(data.roadCount)
        )

        // Reset newly loaded plate to completed view so the full print is immediately visible
        currentPlaybackTime = data.totalSeconds
        let sample = data.sample(at: currentPlaybackTime)
        currentLayerValue = sample.layer
        controller?.updateTelemetry(sample)
        onTimeChanged?(sample.currentTime, sample.layer)

        applyCameraMode(cameraMode, animated: false)
        requestRedraw()
    }

    public func setScrubTime(_ time: Float) {
        let clamped = uploadedPrint.map { max(0.0, min(time, $0.totalSeconds)) } ?? max(0.0, time)
        if abs(clamped - currentPlaybackTime) > 1e-3 {
            currentPlaybackTime = clamped
            if let data = uploadedPrint {
                let s = data.sample(at: clamped)
                currentLayerValue = s.layer
                controller?.updateTelemetry(s)
            }
            requestRedraw()
        }
    }

    public func setScrubLayer(_ layer: UInt32) {
        guard let data = uploadedPrint else { return }
        if layer != currentLayerValue {
            currentLayerValue = layer
            let targetTime = data.timeForLayer(layer)
            currentPlaybackTime = targetTime
            let s = data.sample(at: targetTime)
            controller?.updateTelemetry(s)
            onTimeChanged?(targetTime, s.layer)
            requestRedraw()
        }
    }

    // MARK: - Camera Presets & Modes

    public func framePrint(animated: Bool = true) {
        guard let data = uploadedPrint else { return }
        let bMin = SIMD3<Float>(data.boundsMin.x, data.boundsMin.y, min(data.boundsMin.z, 0.0))
        let bMax = SIMD3<Float>(data.boundsMax.x, data.boundsMax.y, max(data.boundsMax.z, 4.0))
        camera.frameBounds(min: bMin, max: bMax, preset: .iso, padding: 1.28, animated: animated)
        notifyCameraChanged()
    }

    public func frameWholePrinter(animated: Bool = true) {
        let x0 = uploadedPrint?.bedOriginX ?? 0
        let y0 = uploadedPrint?.bedOriginY ?? 0
        let bw = uploadedPrint?.bedWidth ?? 256
        let bd = uploadedPrint?.bedDepth ?? 256
        let zMax = max(250.0, (uploadedPrint?.boundsMax.z ?? 120.0) + 24.0)
        camera.frameBounds(
            min: SIMD3<Float>(x0, y0, 0),
            max: SIMD3<Float>(x0 + bw, y0 + bd, zMax),
            preset: .iso,
            padding: 1.18,
            animated: animated
        )
        notifyCameraChanged()
    }

    private func applyCameraMode(_ mode: PrintCameraMode, animated: Bool) {
        switch mode {
        case .print:
            framePrint(animated: animated)
        case .followNozzle:
            if let data = uploadedPrint {
                let sample = data.sample(at: currentPlaybackTime)
                camera.focus(on: sample.nozzlePosition, distance: 65.0, animated: animated)
                notifyCameraChanged()
            }
        case .wholePrinter:
            frameWholePrinter(animated: animated)
        }
    }

    public func notifyCameraChanged() {
        updateRunLoopState()
        if !isPlaying && !camera.isAnimating {
            setNeedsDisplay(bounds)
        }
    }

    public func requestRedraw() {
        updateRunLoopState()
        if !isPlaying && !camera.isAnimating {
            setNeedsDisplay(bounds)
        }
    }

    private func updateRunLoopState() {
        let shouldRunContinuously = isPlaying || camera.isAnimating
        if shouldRunContinuously {
            enableSetNeedsDisplay = false
            isPaused = false
        } else {
            isPaused = true
            enableSetNeedsDisplay = true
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
            self?.encodePrintScene(into: encoder, width: pixelW, height: pixelH, advancePlayback: false)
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
            _ = camera.stepAnimation()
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
        encodePrintScene(into: encoder, width: w, height: h, advancePlayback: true)
        encoder.endEncoding()
        cmdBuf.present(drawable)
        cmdBuf.commit()
        updateRunLoopState()
    }

    // MARK: - Core Print Toolpath Metal Encoder

    private func encodePrintScene(
        into encoder: MTLRenderCommandEncoder,
        width: Int,
        height: Int,
        advancePlayback: Bool
    ) {
        let now = CACurrentMediaTime()
        let dt = Float(min(max(now - lastFrameTimestamp, 0.0), 0.1))
        lastFrameTimestamp = now

        var telemetry = PrintTelemetry()
        if let data = uploadedPrint {
            if advancePlayback && isPlaying && data.totalSeconds > 0 {
                // If user hits Play while parked at the very end, restart smoothly from 0
                if currentPlaybackTime >= data.totalSeconds - 0.001 {
                    currentPlaybackTime = 0
                }
                currentPlaybackTime += dt * max(playbackSpeed, 0.25)
                if currentPlaybackTime >= data.totalSeconds {
                    currentPlaybackTime = data.totalSeconds
                    isPlaying = false
                    onPlayingChanged?(false)
                }
            }

            telemetry = data.sample(at: currentPlaybackTime)
            currentLayerValue = telemetry.layer

            if advancePlayback && cameraMode == .followNozzle && dragMode == .none {
                camera.followTarget(telemetry.nozzlePosition, smoothing: 0.22)
            }

            if advancePlayback && (now - lastUIReportTimestamp > 0.033 || !isPlaying) {
                let timeDelta = abs(telemetry.currentTime - lastReportedTime)
                if timeDelta > 0.01 || telemetry.layer != lastReportedLayer {
                    lastReportedTime = telemetry.currentTime
                    lastReportedLayer = telemetry.layer
                    lastUIReportTimestamp = now
                    let snapshot = telemetry
                    if let controller = self.controller {
                        Task { @MainActor in
                            controller.updateTelemetry(snapshot)
                        }
                    }
                    onTelemetryUpdate?(snapshot)
                    if isPlaying {
                        onTimeChanged?(snapshot.currentTime, snapshot.layer)
                    }
                }
            }
        }

        let aspect = Float(width) / Float(max(height, 1))
        let viewProj = camera.viewProjectionMatrix(aspect: aspect)

        // 1. Studio Radial Slate Backdrop
        if let backdropPSO, let depthDisabledState {
            encoder.setRenderPipelineState(backdropPSO)
            encoder.setDepthStencilState(depthDisabledState)
            encoder.setCullMode(.none)
            var bU = BackdropUniforms(aspect: aspect)
            encoder.setFragmentBytes(&bU, length: MemoryLayout<BackdropUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 3)
        }

        encoder.setFrontFacing(.counterClockwise)

        // 2. Textured Charcoal PEI Build Plate (10mm minor / 50mm major metric grid)
        if let buildPlatePSO, let depthReadWriteState {
            let ox = uploadedPrint?.bedOriginX ?? 0
            let oy = uploadedPrint?.bedOriginY ?? 0
            let bw = uploadedPrint?.bedWidth ?? 256
            let bd = uploadedPrint?.bedDepth ?? 256

            var plateU = BuildPlateUniforms(
                viewProj: viewProj,
                cameraPos: camera.eye,
                originX: ox,
                originY: oy,
                width: bw,
                depth: bd,
                plateZ: -0.02,
                minorStep: 10.0,
                majorStep: 50.0
            )
            encoder.setRenderPipelineState(buildPlatePSO)
            encoder.setDepthStencilState(depthReadWriteState)
            encoder.setCullMode(.none)
            encoder.setVertexBytes(&plateU, length: MemoryLayout<BuildPlateUniforms>.stride, index: 0)
            encoder.setFragmentBytes(&plateU, length: MemoryLayout<BuildPlateUniforms>.stride, index: 0)
            encoder.drawPrimitives(type: .triangle, vertexStart: 0, vertexCount: 6)
        }

        // 3. GPU-Instanced 3D Print Toolpath Beads (O(1) scrub via instanceCount: depositedCount)
        if let data = uploadedPrint,
           let roadBuffer = data.roadBuffer,
           let tplVB = beadTemplateVertexBuffer,
           let tplIB = beadTemplateIndexBuffer,
           telemetry.depositedCount > 0 {
            let depositedCount = Int(min(telemetry.depositedCount, UInt32(data.roadCount)))
            let zMin = max(data.boundsMin.z, 0.0)
            let zMax = max(data.boundsMax.z, zMin + 0.5)
            let focusZ = telemetry.nozzlePosition.z
            let focusBand = max(data.estimatedLayerHeight * 2.4, 0.55)

            encoder.setCullMode(.back)
            encoder.setVertexBuffer(tplVB, offset: 0, index: 0)
            encoder.setVertexBuffer(roadBuffer, offset: 0, index: 1)

            if sliceFocus {
                // Pass A: Active layer band (opaque, crisp full color)
                if let beadOpaquePSO, let depthReadWriteState {
                    var uActive = PrintFrameUniforms(
                        viewProj: viewProj,
                        cameraPos: camera.eye,
                        zMin: zMin,
                        zMax: zMax,
                        colorMode: colorMode.rawValue,
                        kindFilterMask: kindFilterMask,
                        sliceFocusEnabled: true,
                        sliceFocusZ: focusZ,
                        sliceFocusBand: focusBand,
                        slicePassMode: 1
                    )
                    encoder.setRenderPipelineState(beadOpaquePSO)
                    encoder.setDepthStencilState(depthReadWriteState)
                    encoder.setVertexBytes(&uActive, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                    encoder.setFragmentBytes(&uActive, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                    encoder.drawIndexedPrimitives(
                        type: .triangle,
                        indexCount: beadTemplateIndexCount,
                        indexType: .uint16,
                        indexBuffer: tplIB,
                        indexBufferOffset: 0,
                        instanceCount: depositedCount
                    )
                }

                // Pass B: Lower layers depth-only prepass (eliminates translucent overdraw buildup!)
                var uLower = PrintFrameUniforms(
                    viewProj: viewProj,
                    cameraPos: camera.eye,
                    zMin: zMin,
                    zMax: zMax,
                    colorMode: colorMode.rawValue,
                    kindFilterMask: kindFilterMask,
                    sliceFocusEnabled: true,
                    sliceFocusZ: focusZ,
                    sliceFocusBand: focusBand,
                    slicePassMode: 2,
                    beadDimAlpha: 0.44
                )
                if let beadDepthOnlyPSO, let depthReadWriteState {
                    encoder.setRenderPipelineState(beadDepthOnlyPSO)
                    encoder.setDepthStencilState(depthReadWriteState)
                    encoder.setVertexBytes(&uLower, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                    encoder.drawIndexedPrimitives(
                        type: .triangle,
                        indexCount: beadTemplateIndexCount,
                        indexType: .uint16,
                        indexBuffer: tplIB,
                        indexBufferOffset: 0,
                        instanceCount: depositedCount
                    )
                }

                // Pass C: Lower layers translucent slate-navy shade (depthCompare == .equal -> single frontmost shell)
                if let beadTranslucentPSO, let depthEqualReadOnlyState {
                    encoder.setRenderPipelineState(beadTranslucentPSO)
                    encoder.setDepthStencilState(depthEqualReadOnlyState)
                    encoder.setVertexBytes(&uLower, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                    encoder.setFragmentBytes(&uLower, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                    encoder.drawIndexedPrimitives(
                        type: .triangle,
                        indexCount: beadTemplateIndexCount,
                        indexType: .uint16,
                        indexBuffer: tplIB,
                        indexBufferOffset: 0,
                        instanceCount: depositedCount
                    )
                }
            } else if let beadOpaquePSO, let depthReadWriteState {
                // Single O(1) GPU-instanced opaque draw call for all deposited beads
                var uAll = PrintFrameUniforms(
                    viewProj: viewProj,
                    cameraPos: camera.eye,
                    zMin: zMin,
                    zMax: zMax,
                    colorMode: colorMode.rawValue,
                    kindFilterMask: kindFilterMask,
                    sliceFocusEnabled: false,
                    sliceFocusZ: focusZ,
                    sliceFocusBand: focusBand,
                    slicePassMode: 0
                )
                encoder.setRenderPipelineState(beadOpaquePSO)
                encoder.setDepthStencilState(depthReadWriteState)
                encoder.setVertexBytes(&uAll, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                encoder.setFragmentBytes(&uAll, length: MemoryLayout<PrintFrameUniforms>.stride, index: 2)
                encoder.drawIndexedPrimitives(
                    type: .triangle,
                    indexCount: beadTemplateIndexCount,
                    indexType: .uint16,
                    indexBuffer: tplIB,
                    indexBufferOffset: 0,
                    instanceCount: depositedCount
                )
            }
        }

        // 4. Metallic Extruder Nozzle Cone at interpolated TrackSample (x, y, z)
        if let nozzleMesh, let nozzlePSO, let depthReadWriteState, uploadedPrint != nil {
            let p = telemetry.nozzlePosition
            let model = simd_float4x4(
                SIMD4<Float>(1, 0, 0, 0),
                SIMD4<Float>(0, 1, 0, 0),
                SIMD4<Float>(0, 0, 1, 0),
                SIMD4<Float>(p.x, p.y, p.z, 1)
            )
            var frameU = CADFrameUniforms(
                viewProj: viewProj,
                cameraPos: camera.eye,
                time: Float(now - renderStartTime)
            )
            encoder.setRenderPipelineState(nozzlePSO)
            encoder.setDepthStencilState(depthReadWriteState)
            encoder.setCullMode(.none)
            encoder.setVertexBytes(&frameU, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
            encoder.setFragmentBytes(&frameU, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)

            // Brass / hardened steel nozzle tip
            var tipU = CADMeshUniforms(
                modelMatrix: model,
                normalMatrix: matrix_identity_float4x4,
                baseColorRGBA: SIMD4<Float>(0.62, 0.42, 0.16, 1.0),
                roughness: 0.24,
                metalness: 0.90,
                flags: [.doubleSided]
            )
            encoder.setVertexBuffer(nozzleMesh.tipVertexBuffer, offset: 0, index: 0)
            encoder.setVertexBytes(&tipU, length: MemoryLayout<CADMeshUniforms>.stride, index: 2)
            encoder.setFragmentBytes(&tipU, length: MemoryLayout<CADMeshUniforms>.stride, index: 2)
            encoder.drawIndexedPrimitives(
                type: .triangle,
                indexCount: nozzleMesh.tipIndexCount,
                indexType: .uint32,
                indexBuffer: nozzleMesh.tipIndexBuffer,
                indexBufferOffset: 0
            )

            // Dark anodized heatblock collar
            var blockU = CADMeshUniforms(
                modelMatrix: model,
                normalMatrix: matrix_identity_float4x4,
                baseColorRGBA: SIMD4<Float>(0.09, 0.11, 0.13, 1.0),
                roughness: 0.34,
                metalness: 0.72,
                flags: [.doubleSided]
            )
            encoder.setVertexBuffer(nozzleMesh.blockVertexBuffer, offset: 0, index: 0)
            encoder.setVertexBytes(&blockU, length: MemoryLayout<CADMeshUniforms>.stride, index: 2)
            encoder.setFragmentBytes(&blockU, length: MemoryLayout<CADMeshUniforms>.stride, index: 2)
            encoder.drawIndexedPrimitives(
                type: .triangle,
                indexCount: nozzleMesh.blockIndexCount,
                indexType: .uint32,
                indexBuffer: nozzleMesh.blockIndexBuffer,
                indexBufferOffset: 0
            )
        }

        // 5. Printer Build Envelope Cage (Whole Printer camera mode)
        if cameraMode == .wholePrinter,
           let cageBuf = printerCageBuffer,
           printerCageVertexCount > 0,
           let coloredLinePSO,
           let depthLessReadOnlyState {
            var frameU = CADFrameUniforms(viewProj: viewProj, cameraPos: camera.eye)
            encoder.setRenderPipelineState(coloredLinePSO)
            encoder.setDepthStencilState(depthLessReadOnlyState)
            encoder.setVertexBuffer(cageBuf, offset: 0, index: 0)
            encoder.setVertexBytes(&frameU, length: MemoryLayout<CADFrameUniforms>.stride, index: 1)
            encoder.drawPrimitives(type: .line, vertexStart: 0, vertexCount: printerCageVertexCount)
        }
    }

    // MARK: - AppKit Mouse & Trackpad Interaction

    private func normalizedPoint(for event: NSEvent) -> SIMD2<Float> {
        let local = convert(event.locationInWindow, from: nil)
        let w = max(Float(bounds.width), 1.0)
        let h = max(Float(bounds.height), 1.0)
        return SIMD2<Float>(Float(local.x) / w, Float(local.y) / h)
    }

    public override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        lastDragPoint = convert(event.locationInWindow, from: nil)
        totalDragDistance = 0
        dragMode = event.modifierFlags.contains(.shift) ? .pan : .orbit
    }

    public override func mouseDragged(with event: NSEvent) {
        let loc = convert(event.locationInWindow, from: nil)
        let dx = Float(loc.x - lastDragPoint.x)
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
        if totalDragDistance < 4.5 && event.clickCount == 2 {
            applyCameraMode(cameraMode, animated: true)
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
            camera.zoom(scaleFactor: exp(-delta), anchorNormalizedPoint: norm)
            notifyCameraChanged()
        } else {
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
        camera.zoom(scaleFactor: factor, anchorNormalizedPoint: normalizedPoint(for: event))
        notifyCameraChanged()
    }
}

// MARK: - SwiftUI NSViewRepresentable Wrapper

public struct PrintMetalView: NSViewRepresentable {
    public var printBuffers: UnsafePointer<BomcadPrintBuffers>?
    public var printRevision: Int
    public var controller: PrintViewportController?
    public var camera: OrbitCamera?

    @Binding public var isPlaying: Bool
    @Binding public var currentTime: Float
    @Binding public var currentLayer: UInt32

    public var playbackSpeed: Float
    public var cameraMode: PrintCameraMode
    public var colorMode: PrintColorMode
    public var sliceFocus: Bool
    public var kindFilterMask: UInt32
    public var cameraPreset: CameraPresetRequest?
    public var onTelemetryUpdate: ((PrintTelemetry) -> Void)?

    public init(
        printBuffers: UnsafePointer<BomcadPrintBuffers>?,
        printRevision: Int = 0,
        controller: PrintViewportController? = nil,
        camera: OrbitCamera? = nil,
        isPlaying: Binding<Bool>,
        currentTime: Binding<Float>,
        currentLayer: Binding<UInt32>,
        playbackSpeed: Float = 24.0,
        cameraMode: PrintCameraMode = .print,
        colorMode: PrintColorMode = .type,
        sliceFocus: Bool = false,
        kindFilterMask: UInt32 = PrintRoadKindMask.all.rawValue,
        cameraPreset: CameraPresetRequest? = nil,
        onTelemetryUpdate: ((PrintTelemetry) -> Void)? = nil
    ) {
        self.printBuffers = printBuffers
        self.printRevision = printRevision
        self.controller = controller
        self.camera = camera
        self._isPlaying = isPlaying
        self._currentTime = currentTime
        self._currentLayer = currentLayer
        self.playbackSpeed = playbackSpeed
        self.cameraMode = cameraMode
        self.colorMode = colorMode
        self.sliceFocus = sliceFocus
        self.kindFilterMask = kindFilterMask
        self.cameraPreset = cameraPreset
        self.onTelemetryUpdate = onTelemetryUpdate
    }

    /// Convenience initializer accepting `UnsafeMutablePointer<BomcadPrintBuffers>?` from `bomcad_load_print_playback`.
    public init(
        printBuffers: UnsafeMutablePointer<BomcadPrintBuffers>?,
        printRevision: Int = 0,
        controller: PrintViewportController? = nil,
        camera: OrbitCamera? = nil,
        isPlaying: Binding<Bool>,
        currentTime: Binding<Float>,
        currentLayer: Binding<UInt32>,
        playbackSpeed: Float = 24.0,
        cameraMode: PrintCameraMode = .print,
        colorMode: PrintColorMode = .type,
        sliceFocus: Bool = false,
        kindFilterMask: UInt32 = PrintRoadKindMask.all.rawValue,
        cameraPreset: CameraPresetRequest? = nil,
        onTelemetryUpdate: ((PrintTelemetry) -> Void)? = nil
    ) {
        self.init(
            printBuffers: printBuffers.map { UnsafePointer($0) },
            printRevision: printRevision,
            controller: controller,
            camera: camera,
            isPlaying: isPlaying,
            currentTime: currentTime,
            currentLayer: currentLayer,
            playbackSpeed: playbackSpeed,
            cameraMode: cameraMode,
            colorMode: colorMode,
            sliceFocus: sliceFocus,
            kindFilterMask: kindFilterMask,
            cameraPreset: cameraPreset,
            onTelemetryUpdate: onTelemetryUpdate
        )
    }

    @MainActor
    public final class Coordinator {
        var lastSyncedTime: Float = -1
        var lastSyncedLayer: UInt32 = 0
        var lastPresetRequestId: UUID?
        var isUpdatingFromMetal: Bool = false
    }

    public func makeCoordinator() -> Coordinator {
        Coordinator()
    }

    public func makeNSView(context: Context) -> PrintMetalMTKView {
        let resolvedCamera = controller?.camera ?? camera ?? OrbitCamera()
        let view = PrintMetalMTKView(
            frame: NSRect(x: 0, y: 0, width: 800, height: 600),
            device: MTLCreateSystemDefaultDevice(),
            camera: resolvedCamera
        )
        view.controller = controller
        controller?.mtkView = view
        wireCallbacks(on: view, coordinator: context.coordinator)
        applyState(to: view, coordinator: context.coordinator)
        return view
    }

    public func updateNSView(_ nsView: PrintMetalMTKView, context: Context) {
        nsView.controller = controller
        controller?.mtkView = nsView
        wireCallbacks(on: nsView, coordinator: context.coordinator)
        applyState(to: nsView, coordinator: context.coordinator)
    }

    private func wireCallbacks(on view: PrintMetalMTKView, coordinator: Coordinator) {
        let timeBinding = _currentTime
        let layerBinding = _currentLayer
        let playingBinding = _isPlaying
        let telemetryCallback = onTelemetryUpdate

        view.onTelemetryUpdate = { sample in
            guard let telemetryCallback else { return }
            Task { @MainActor in
                telemetryCallback(sample)
            }
        }
        view.onTimeChanged = { newTime, newLayer in
            Task { @MainActor in
                coordinator.isUpdatingFromMetal = true
                coordinator.lastSyncedTime = newTime
                coordinator.lastSyncedLayer = newLayer
                timeBinding.wrappedValue = newTime
                layerBinding.wrappedValue = newLayer
                coordinator.isUpdatingFromMetal = false
            }
        }
        view.onPlayingChanged = { playing in
            Task { @MainActor in
                playingBinding.wrappedValue = playing
            }
        }
    }

    private func applyState(to view: PrintMetalMTKView, coordinator: Coordinator) {
        view.playbackSpeed = playbackSpeed
        view.colorMode = colorMode
        view.sliceFocus = sliceFocus
        view.kindFilterMask = kindFilterMask
        view.cameraMode = cameraMode
        view.loadPrintIfNeeded(printBuffers, revision: printRevision)
        view.isPlaying = isPlaying

        if !coordinator.isUpdatingFromMetal {
            // Distinguish whether user dragged the time slider vs the layer slider
            if abs(currentTime - coordinator.lastSyncedTime) > 0.005 {
                coordinator.lastSyncedTime = currentTime
                view.setScrubTime(currentTime)
                if let liveLayer = view.controller?.telemetry.layer {
                    coordinator.lastSyncedLayer = liveLayer
                }
            } else if currentLayer != coordinator.lastSyncedLayer && currentLayer > 0 {
                coordinator.lastSyncedLayer = currentLayer
                view.setScrubLayer(currentLayer)
                if let liveTime = view.controller?.telemetry.currentTime {
                    coordinator.lastSyncedTime = liveTime
                }
            }
        }

        if let req = cameraPreset, coordinator.lastPresetRequestId != req.id {
            coordinator.lastPresetRequestId = req.id
            view.camera.snap(to: req.preset, animated: req.animated)
            view.notifyCameraChanged()
        }
    }
}
