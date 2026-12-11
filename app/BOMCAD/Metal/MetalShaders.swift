import AppKit
import CoreGraphics
import Foundation
import ImageIO
import Metal
import UniformTypeIdentifiers
import simd

// MARK: - Shared GPU Uniform Structs (Byte-for-Byte Aligned with MSL 2.4)

public struct CADMeshFlags: OptionSet, Sendable {
    public let rawValue: UInt32
    public init(rawValue: UInt32) { self.rawValue = rawValue }

    public static let doubleSided = CADMeshFlags(rawValue: 1 << 0)
    public static let selected    = CADMeshFlags(rawValue: 1 << 1)
    public static let hovered     = CADMeshFlags(rawValue: 1 << 2)
    public static let xray        = CADMeshFlags(rawValue: 1 << 3)
    public static let fitHost     = CADMeshFlags(rawValue: 1 << 4)
    public static let fitMate     = CADMeshFlags(rawValue: 1 << 5)
    public static let dimmed      = CADMeshFlags(rawValue: 1 << 6)
    public static let mirrored    = CADMeshFlags(rawValue: 1 << 7)
}

public struct BackdropUniforms: Sendable {
    public var aspect: Float
    public var pad0: Float = 0
    public var pad1: Float = 0
    public var pad2: Float = 0

    public init(aspect: Float) {
        self.aspect = aspect
    }
}

public struct CADFrameUniforms: Sendable {
    public var viewProj: simd_float4x4
    public var cameraPos: SIMD4<Float>
    public var sectionPlane: SIMD4<Float>
    public var sectionEnabled: UInt32
    public var xrayMode: UInt32
    public var time: Float
    public var pad: UInt32 = 0

    public init(
        viewProj: simd_float4x4,
        cameraPos: SIMD3<Float>,
        sectionPlane: SIMD4<Float> = SIMD4<Float>(0, 0, 1, 0),
        sectionEnabled: Bool = false,
        xrayMode: Bool = false,
        time: Float = 0
    ) {
        self.viewProj = viewProj
        self.cameraPos = SIMD4<Float>(cameraPos.x, cameraPos.y, cameraPos.z, 1.0)
        self.sectionPlane = sectionPlane
        self.sectionEnabled = sectionEnabled ? 1 : 0
        self.xrayMode = xrayMode ? 1 : 0
        self.time = time
    }
}

public struct CADMeshUniforms: Sendable {
    public var modelMatrix: simd_float4x4
    public var normalMatrix: simd_float4x4
    public var baseColorRGBA: SIMD4<Float>
    public var roughness: Float
    public var metalness: Float
    public var flags: UInt32
    public var opacity: Float

    public init(
        modelMatrix: simd_float4x4,
        normalMatrix: simd_float4x4,
        baseColorRGBA: SIMD4<Float>,
        roughness: Float,
        metalness: Float,
        flags: CADMeshFlags,
        opacity: Float = 1.0
    ) {
        self.modelMatrix = modelMatrix
        self.normalMatrix = normalMatrix
        self.baseColorRGBA = baseColorRGBA
        self.roughness = roughness
        self.metalness = metalness
        self.flags = flags.rawValue
        self.opacity = opacity
    }
}

public struct EdgeUniforms: Sendable {
    public var modelMatrix: simd_float4x4
    public var edgeColor: SIMD4<Float>
    public var depthBias: Float
    public var pad0: Float = 0
    public var pad1: Float = 0
    public var pad2: Float = 0

    public init(
        modelMatrix: simd_float4x4,
        edgeColor: SIMD4<Float>,
        depthBias: Float = 0.0
    ) {
        self.modelMatrix = modelMatrix
        self.edgeColor = edgeColor
        self.depthBias = depthBias
    }
}

public struct ColoredLineVertex: Sendable {
    public var position: SIMD4<Float>
    public var color: SIMD4<Float>

    public init(position: SIMD3<Float>, color: SIMD4<Float>) {
        self.position = SIMD4<Float>(position.x, position.y, position.z, 1.0)
        self.color = color
    }
}

public struct BeadTemplateVertex: Sendable {
    /// x = sideFactor [-1, 1], y = upFactor [-1, 1], z = alongT (0 or 1), w = capNormalSign (-1 start, 0 side, +1 end)
    public var profile: SIMD4<Float>
    /// x = radial normal along side, y = radial normal along up
    public var normalXY: SIMD4<Float>

    public init(side: Float, up: Float, alongT: Float, capSign: Float, nSide: Float, nUp: Float) {
        self.profile = SIMD4<Float>(side, up, alongT, capSign)
        self.normalXY = SIMD4<Float>(nSide, nUp, 0, 0)
    }
}

public struct PrintFrameUniforms: Sendable {
    public var viewProj: simd_float4x4
    public var cameraPos: SIMD4<Float>
    public var zMin: Float
    public var zMax: Float
    public var colorMode: UInt32
    public var kindFilterMask: UInt32
    public var sliceFocusEnabled: UInt32
    public var sliceFocusZ: Float
    public var sliceFocusBand: Float
    public var slicePassMode: UInt32
    public var beadDimAlpha: Float
    public var pad0: Float = 0
    public var pad1: Float = 0
    public var pad2: Float = 0

    public init(
        viewProj: simd_float4x4,
        cameraPos: SIMD3<Float>,
        zMin: Float,
        zMax: Float,
        colorMode: UInt32,
        kindFilterMask: UInt32,
        sliceFocusEnabled: Bool,
        sliceFocusZ: Float,
        sliceFocusBand: Float,
        slicePassMode: UInt32,
        beadDimAlpha: Float = 0.44
    ) {
        self.viewProj = viewProj
        self.cameraPos = SIMD4<Float>(cameraPos.x, cameraPos.y, cameraPos.z, 1.0)
        self.zMin = zMin
        self.zMax = zMax
        self.colorMode = colorMode
        self.kindFilterMask = kindFilterMask
        self.sliceFocusEnabled = sliceFocusEnabled ? 1 : 0
        self.sliceFocusZ = sliceFocusZ
        self.sliceFocusBand = sliceFocusBand
        self.slicePassMode = slicePassMode
        self.beadDimAlpha = beadDimAlpha
    }
}

public struct BuildPlateUniforms: Sendable {
    public var viewProj: simd_float4x4
    public var cameraPos: SIMD4<Float>
    public var bedRect: SIMD4<Float>
    public var plateZ: Float
    public var minorStep: Float
    public var majorStep: Float
    public var pad: Float = 0

    public init(
        viewProj: simd_float4x4,
        cameraPos: SIMD3<Float>,
        originX: Float,
        originY: Float,
        width: Float,
        depth: Float,
        plateZ: Float = 0.0,
        minorStep: Float = 10.0,
        majorStep: Float = 50.0
    ) {
        self.viewProj = viewProj
        self.cameraPos = SIMD4<Float>(cameraPos.x, cameraPos.y, cameraPos.z, 1.0)
        self.bedRect = SIMD4<Float>(originX, originY, width, depth)
        self.plateZ = plateZ
        self.minorStep = minorStep
        self.majorStep = majorStep
    }
}

// MARK: - Runtime-Compiled MSL 2.4 Shader Library

public enum MetalShaders {
    /// Compiles all BOMCAD Metal shaders at runtime via `device.makeLibrary(source:options:)`.
    /// Never relies on `.metal` build-phase files or `xcrun metal`.
    public static func makeLibrary(device: MTLDevice) throws -> MTLLibrary {
        let options = MTLCompileOptions()
        options.languageVersion = .version2_4
        options.mathMode = .fast
        return try device.makeLibrary(source: mslSource, options: options)
    }

    /// Standard vertex descriptor matching `BomcadMeshBuffer.vertices` (`[px, py, pz, nx, ny, nz]`, 24B stride).
    public static func makeCADVertexDescriptor() -> MTLVertexDescriptor {
        let vd = MTLVertexDescriptor()
        vd.attributes[0].format = .float3
        vd.attributes[0].offset = 0
        vd.attributes[0].bufferIndex = 0
        vd.attributes[1].format = .float3
        vd.attributes[1].offset = 12
        vd.attributes[1].bufferIndex = 0
        vd.layouts[0].stride = 24
        vd.layouts[0].stepFunction = .perVertex
        vd.layouts[0].stepRate = 1
        return vd
    }

    /// Standard vertex descriptor matching `BomcadMeshBuffer.edge_vertices` (`[x, y, z]`, 12B stride).
    public static func makeEdgeVertexDescriptor() -> MTLVertexDescriptor {
        let vd = MTLVertexDescriptor()
        vd.attributes[0].format = .float3
        vd.attributes[0].offset = 0
        vd.attributes[0].bufferIndex = 0
        vd.layouts[0].stride = 12
        vd.layouts[0].stepFunction = .perVertex
        vd.layouts[0].stepRate = 1
        return vd
    }

    /// Creates a crisp, anti-aliased offscreen PNG from a Metal render callback (4x MSAA on Apple Silicon).
    @MainActor
    public static func captureOffscreenPNG(
        device: MTLDevice,
        commandQueue: MTLCommandQueue,
        width: Int,
        height: Int,
        sampleCount: Int,
        render: (MTLRenderCommandEncoder, Int, Int) -> Void
    ) -> Data? {
        let w = max(width, 64)
        let h = max(height, 64)
        let msaa = (sampleCount > 1 && device.supportsTextureSampleCount(sampleCount)) ? sampleCount : 1

        let resolveDesc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .bgra8Unorm,
            width: w,
            height: h,
            mipmapped: false
        )
        resolveDesc.usage = [.renderTarget, .shaderRead]
        resolveDesc.storageMode = .shared
        guard let resolveTexture = device.makeTexture(descriptor: resolveDesc) else { return nil }

        let depthDesc = MTLTextureDescriptor.texture2DDescriptor(
            pixelFormat: .depth32Float,
            width: w,
            height: h,
            mipmapped: false
        )
        depthDesc.textureType = msaa > 1 ? .type2DMultisample : .type2D
        depthDesc.sampleCount = msaa
        depthDesc.usage = .renderTarget
        depthDesc.storageMode = .private
        guard let depthTexture = device.makeTexture(descriptor: depthDesc) else { return nil }

        let passDesc = MTLRenderPassDescriptor()
        if msaa > 1 {
            let msaaDesc = MTLTextureDescriptor.texture2DDescriptor(
                pixelFormat: .bgra8Unorm,
                width: w,
                height: h,
                mipmapped: false
            )
            msaaDesc.textureType = .type2DMultisample
            msaaDesc.sampleCount = msaa
            msaaDesc.usage = .renderTarget
            msaaDesc.storageMode = .private
            guard let msaaTexture = device.makeTexture(descriptor: msaaDesc) else { return nil }
            passDesc.colorAttachments[0].texture = msaaTexture
            passDesc.colorAttachments[0].resolveTexture = resolveTexture
            passDesc.colorAttachments[0].storeAction = .multisampleResolve
        } else {
            passDesc.colorAttachments[0].texture = resolveTexture
            passDesc.colorAttachments[0].storeAction = .store
        }
        passDesc.colorAttachments[0].loadAction = .clear
        passDesc.colorAttachments[0].clearColor = MTLClearColor(red: 0.31, green: 0.36, blue: 0.38, alpha: 1.0)

        passDesc.depthAttachment.texture = depthTexture
        passDesc.depthAttachment.loadAction = .clear
        passDesc.depthAttachment.storeAction = .dontCare
        passDesc.depthAttachment.clearDepth = 1.0

        guard let cmdBuf = commandQueue.makeCommandBuffer(),
              let encoder = cmdBuf.makeRenderCommandEncoder(descriptor: passDesc) else {
            return nil
        }

        encoder.setViewport(MTLViewport(
            originX: 0, originY: 0,
            width: Double(w), height: Double(h),
            znear: 0.0, zfar: 1.0
        ))
        render(encoder, w, h)
        encoder.endEncoding()
        cmdBuf.commit()
        cmdBuf.waitUntilCompleted()

        let bytesPerRow = w * 4
        var rawBytes = Data(count: bytesPerRow * h)
        rawBytes.withUnsafeMutableBytes { ptr in
            guard let base = ptr.baseAddress else { return }
            resolveTexture.getBytes(
                base,
                bytesPerRow: bytesPerRow,
                from: MTLRegionMake2D(0, 0, w, h),
                mipmapLevel: 0
            )
        }

        guard let colorSpace = CGColorSpace(name: CGColorSpace.sRGB),
              let provider = CGDataProvider(data: rawBytes as CFData) else {
            return nil
        }

        let bitmapInfo = CGBitmapInfo(
            rawValue: CGImageAlphaInfo.noneSkipFirst.rawValue | CGBitmapInfo.byteOrder32Little.rawValue
        )
        guard let cgImage = CGImage(
            width: w,
            height: h,
            bitsPerComponent: 8,
            bitsPerPixel: 32,
            bytesPerRow: bytesPerRow,
            space: colorSpace,
            bitmapInfo: bitmapInfo,
            provider: provider,
            decode: nil,
            shouldInterpolate: false,
            intent: .defaultIntent
        ) else {
            return nil
        }

        let pngData = NSMutableData()
        guard let dest = CGImageDestinationCreateWithData(
            pngData as CFMutableData,
            UTType.png.identifier as CFString,
            1,
            nil
        ) else {
            return nil
        }
        CGImageDestinationAddImage(dest, cgImage, nil)
        guard CGImageDestinationFinalize(dest) else { return nil }
        return pngData as Data
    }

    // MARK: - Complete MSL 2.4 Source String

    public static let mslSource: String = #"""
#include <metal_stdlib>
using namespace metal;

// ============================================================================
// Shared Color Space, Filmic Tone Mapping & Studio Lighting Helpers
// ============================================================================

constant float kPi = 3.14159265359f;

inline float3 srgbToLinear(float3 c) {
    float3 x = saturate(c);
    float3 low = x / 12.92f;
    float3 high = pow((x + 0.055f) / 1.055f, float3(2.4f));
    return select(high, low, x <= 0.04045f);
}

inline float3 linearToSRGB(float3 c) {
    float3 x = max(c, float3(0.0f));
    float3 low = x * 12.92f;
    float3 high = 1.055f * pow(x, float3(1.0f / 2.4f)) - 0.055f;
    return saturate(select(high, low, x <= 0.0031308f));
}

inline float3 acesFilm(float3 x) {
    float3 v = max(x, float3(0.0f));
    return saturate((v * (2.51f * v + 0.03f)) / (v * (2.43f * v + 0.59f) + 0.14f));
}

inline float ggxDistribution(float NdotH, float roughness) {
    float a = max(roughness * roughness, 0.002f);
    float a2 = a * a;
    float denom = NdotH * NdotH * (a2 - 1.0f) + 1.0f;
    return a2 / max(kPi * denom * denom, 1e-6f);
}

inline float schlickGGX(float NdotX, float k) {
    return NdotX / max(NdotX * (1.0f - k) + k, 1e-6f);
}

inline float geometrySmith(float NdotV, float NdotL, float roughness) {
    float r = roughness + 1.0f;
    float k = (r * r) * 0.125f;
    return schlickGGX(NdotV, k) * schlickGGX(NdotL, k);
}

inline float3 fresnelSchlick(float cosTheta, float3 F0) {
    float t = pow(saturate(1.0f - cosTheta), 5.0f);
    return F0 + (1.0f - F0) * t;
}

inline float3 fresnelSchlickRoughness(float cosTheta, float3 F0, float roughness) {
    float t = pow(saturate(1.0f - cosTheta), 5.0f);
    return F0 + (max(float3(1.0f - roughness), F0) - F0) * t;
}

// Procedural industrial-design studio environment reflection (+Z up, -Y front)
inline float3 sampleStudioEnvironment(float3 R, float roughness) {
    float up = R.z;
    // Neutral studio cyclorama sky/horizon/floor
    float3 floorCol = float3(0.14f, 0.16f, 0.18f);
    float3 horizonCol = float3(0.42f, 0.47f, 0.51f);
    float3 ceilingCol = float3(0.68f, 0.72f, 0.76f);

    float3 env = up >= 0.0f
        ? mix(horizonCol, ceilingCol, pow(saturate(up), 0.7f))
        : mix(horizonCol, floorCol, pow(saturate(-up), 0.65f));

    // Softness controls studio softbox lobe width as roughness increases
    float sharpness = mix(18.0f, 2.2f, roughness);

    // Overhead studio softbox strip
    float overhead = pow(saturate(dot(R, normalize(float3(0.15f, -0.25f, 0.95f)))), sharpness);
    env += float3(1.35f, 1.33f, 1.30f) * overhead * (1.0f - 0.55f * roughness);

    // Front-right key softbox
    float keyBox = pow(saturate(dot(R, normalize(float3(0.65f, -0.60f, 0.45f)))), sharpness * 0.85f);
    env += float3(1.10f, 1.07f, 1.02f) * keyBox * (1.0f - 0.50f * roughness);

    // Cool left fill panel
    float fillBox = pow(saturate(dot(R, normalize(float3(-0.78f, 0.35f, 0.48f)))), sharpness * 0.65f);
    env += float3(0.55f, 0.64f, 0.76f) * fillBox * (1.0f - 0.45f * roughness);

    // Crisp rear rim strip for edge definition on dark polymers & stainless
    float rimStrip = pow(saturate(dot(R, normalize(float3(-0.25f, 0.85f, 0.45f)))), sharpness * 1.1f);
    env += float3(0.85f, 0.90f, 0.98f) * rimStrip * (1.0f - 0.55f * roughness);

    return env;
}

inline float3 evaluateStudioPBR(
    float3 albedo,
    float roughness,
    float metalness,
    float3 N,
    float3 V,
    float diffuseScale
) {
    float r = clamp(roughness, 0.06f, 0.96f);
    float m = saturate(metalness);
    float NdotV = max(dot(N, V), 0.001f);
    float3 F0 = mix(float3(0.04f), albedo, m);

    // Multi-light +Z up studio rig
    const float3 lightDirs[3] = {
        normalize(float3(1.0f, -1.2f, 2.0f)),   // Warm studio key
        normalize(float3(-1.2f, 0.8f, 0.4f)),   // Cool studio fill
        normalize(float3(-0.4f, 1.0f, 0.8f))    // Crisp rear rim
    };
    const float3 lightCols[3] = {
        float3(1.00f, 0.985f, 0.96f) * 2.15f,
        float3(0.84f, 0.90f, 0.98f) * 0.92f,
        float3(0.95f, 0.97f, 1.00f) * 0.88f
    };

    float3 Lo = float3(0.0f);
    for (int i = 0; i < 3; ++i) {
        float3 L = lightDirs[i];
        float NdotL = max(dot(N, L), 0.0f);
        if (NdotL <= 0.0f) continue;

        float3 H = normalize(V + L);
        float NdotH = max(dot(N, H), 0.0f);
        float HdotV = max(dot(H, V), 0.0f);

        float D = ggxDistribution(NdotH, r);
        float G = geometrySmith(NdotV, NdotL, r);
        float3 F = fresnelSchlick(HdotV, F0);

        float3 spec = (D * G * F) / max(4.0f * NdotV * NdotL, 0.001f);
        float3 kD = (float3(1.0f) - F) * (1.0f - m);
        float3 diffuse = (kD * albedo / kPi) * diffuseScale;

        Lo += (diffuse + spec) * lightCols[i] * NdotL;
    }

    // Hemisphere studio sky / ground ambient (+Z up)
    float hemiT = N.z * 0.5f + 0.5f;
    float3 skyAmb = float3(0.54f, 0.59f, 0.64f);
    float3 gndAmb = float3(0.22f, 0.25f, 0.28f);
    float3 hemiIrradiance = mix(gndAmb, skyAmb, hemiT);

    float3 F_ibl = fresnelSchlickRoughness(NdotV, F0, r);
    float3 kD_ibl = (float3(1.0f) - F_ibl) * (1.0f - m);
    float3 ambientDiffuse = kD_ibl * albedo * hemiIrradiance * 0.58f * diffuseScale;

    float3 R = reflect(-V, N);
    float3 envSpec = sampleStudioEnvironment(R, r);
    float specAtten = mix(1.0f, 0.34f, r * r);
    float3 ambientSpec = envSpec * F_ibl * specAtten * 0.85f;

    return ambientDiffuse + ambientSpec + Lo;
}

// ============================================================================
// Pass 1: Studio Neutral Radial Slate Backdrop (Fullscreen Triangle)
// ============================================================================

struct BackdropUniforms {
    float aspect;
    float pad0;
    float pad1;
    float pad2;
};

struct BackdropOut {
    float4 position [[position]];
    float2 uv;
};

vertex BackdropOut backdropVertex(uint vid [[vertex_id]]) {
    const float2 positions[3] = {
        float2(-1.0f, -1.0f),
        float2( 3.0f, -1.0f),
        float2(-1.0f,  3.0f)
    };
    float2 p = positions[vid];
    BackdropOut out;
    out.position = float4(p, 0.9999f, 1.0f);
    // uv (0,0) top-left -> (1,1) bottom-right
    out.uv = float2(p.x * 0.5f + 0.5f, 0.5f - p.y * 0.5f);
    return out;
}

fragment float4 backdropFragment(
    BackdropOut in [[stage_in]],
    constant BackdropUniforms& u [[buffer(0)]]
) {
    // Center at (0.50, 0.40) matching industrial CAD studio cyclorama
    float2 delta = in.uv - float2(0.50f, 0.40f);
    delta.x *= max(u.aspect, 0.5f) * 0.78f;
    float dist = saturate(length(delta) * 1.18f);

    // #75838b center -> #66737a mid -> #4f5b62 outer edge
    float3 innerCol = float3(0.45882f, 0.51373f, 0.54510f);
    float3 midCol   = float3(0.40000f, 0.45098f, 0.47843f);
    float3 outerCol = float3(0.30980f, 0.35686f, 0.38431f);

    float3 col = dist < 0.52f
        ? mix(innerCol, midCol, smoothstep(0.0f, 0.52f, dist))
        : mix(midCol, outerCol, smoothstep(0.52f, 1.0f, dist));

    // Subtle 8-bit dither to prevent gradient banding
    float2 px = in.position.xy;
    float dither = fract(sin(dot(px, float2(12.9898f, 78.233f))) * 43758.5453f) - 0.5f;
    col = saturate(col + dither * (1.0f / 255.0f));
    return float4(col, 1.0f);
}

// ============================================================================
// Pass 2: Studio CAD PBR Solid Pass (Opaque + Blueprint X-Ray Ghost)
// ============================================================================

struct CADVertexIn {
    float3 position [[attribute(0)]];
    float3 normal   [[attribute(1)]];
};

struct CADFrameUniforms {
    float4x4 viewProj;
    float4 cameraPos;
    float4 sectionPlane;
    uint sectionEnabled;
    uint xrayMode;
    float time;
    uint pad;
};

struct CADMeshUniforms {
    float4x4 modelMatrix;
    float4x4 normalMatrix;
    float4 baseColorRGBA;
    float roughness;
    float metalness;
    uint flags;
    float opacity;
};

struct CADVertexOut {
    float4 position [[position]];
    float3 worldPos;
    float3 worldNormal;
};

vertex CADVertexOut cadVertex(
    CADVertexIn in [[stage_in]],
    constant CADFrameUniforms& frame [[buffer(1)]],
    constant CADMeshUniforms& mesh [[buffer(2)]]
) {
    CADVertexOut out;
    float4 wp = mesh.modelMatrix * float4(in.position, 1.0f);
    out.worldPos = wp.xyz;
    float3 wn = (mesh.normalMatrix * float4(in.normal, 0.0f)).xyz;
    out.worldNormal = wn;
    out.position = frame.viewProj * wp;
    return out;
}

fragment float4 cadFragment(
    CADVertexOut in [[stage_in]],
    bool isFrontFacing [[front_facing]],
    constant CADFrameUniforms& frame [[buffer(1)]],
    constant CADMeshUniforms& mesh [[buffer(2)]]
) {
    // Hardware section-plane cut
    if (frame.sectionEnabled != 0u) {
        if (dot(in.worldPos, frame.sectionPlane.xyz) > frame.sectionPlane.w) {
            discard_fragment();
        }
    }

    // Safe normal recovery for any degenerate triangle normals
    float3 N = in.worldNormal;
    if (length_squared(N) < 1e-6f) {
        float3 gx = dfdx(in.worldPos);
        float3 gy = dfdy(in.worldPos);
        float3 g = cross(gx, -gy);
        N = length_squared(g) > 1e-10f ? normalize(g) : float3(0.0f, 0.0f, 1.0f);
    } else {
        N = normalize(N);
    }

    uint flags = mesh.flags;
    bool isMirrored = (flags & (1u << 7u)) != 0u;
    bool effectiveFront = isMirrored ? !isFrontFacing : isFrontFacing;
    float diffuseScale = 1.0f;

    if (!effectiveFront) {
        N = -N;
        diffuseScale = 0.75f;
    }

    float3 V = normalize(frame.cameraPos.xyz - in.worldPos);
    float NdotV = max(dot(N, V), 0.0f);

    bool isSelected = (flags & (1u << 1u)) != 0u;
    bool isHovered  = (flags & (1u << 2u)) != 0u;
    bool isXRay     = (flags & (1u << 3u)) != 0u;
    bool isFitHost  = (flags & (1u << 4u)) != 0u;
    bool isFitMate  = (flags & (1u << 5u)) != 0u;
    bool isDimmed   = (flags & (1u << 6u)) != 0u;

    // Blueprint X-Ray translucent ghost pass
    if (isXRay) {
        float fresnel = pow(1.0f - NdotV, 2.2f);
        float3 ghostBase = mix(float3(0.55f, 0.72f, 0.86f), mesh.baseColorRGBA.rgb, 0.25f);
        float3 ghostEdge = float3(0.82f, 0.92f, 1.00f);

        if (isSelected) {
            ghostEdge = srgbToLinear(float3(1.0f, 0.655f, 0.200f));
        } else if (isFitHost) {
            ghostEdge = srgbToLinear(float3(0.980f, 0.392f, 0.800f));
        } else if (isFitMate) {
            ghostEdge = srgbToLinear(float3(0.396f, 0.871f, 0.812f));
        } else if (isHovered) {
            ghostEdge = srgbToLinear(float3(0.624f, 0.847f, 1.000f));
        }

        float3 col = mix(ghostBase * 0.55f, ghostEdge * 1.15f, fresnel);
        float alpha = clamp(0.11f + 0.24f * fresnel, 0.11f, 0.36f);
        return float4(linearToSRGB(acesFilm(col)), alpha);
    }

    float3 albedo = max(mesh.baseColorRGBA.rgb, float3(0.015f));
    float roughness = mesh.roughness;
    float metalness = mesh.metalness;

    if (isDimmed) {
        float luma = dot(albedo, float3(0.2126f, 0.7152f, 0.0722f));
        albedo = mix(albedo, float3(luma), 0.55f) * 0.82f;
    }

    // Semantic highlights (linearized accents)
    float3 rimColor = float3(0.0f);
    float rimStrength = 0.0f;

    if (isFitHost) {
        // #fa64cc magenta accent
        float3 hostCol = srgbToLinear(float3(0.9804f, 0.3922f, 0.8000f));
        albedo = mix(albedo, hostCol, 0.30f);
        rimColor = hostCol;
        rimStrength = 0.55f;
    } else if (isFitMate) {
        // #65decf teal accent
        float3 mateCol = srgbToLinear(float3(0.3961f, 0.8706f, 0.8118f));
        albedo = mix(albedo, mateCol, 0.30f);
        rimColor = mateCol;
        rimStrength = 0.55f;
    }

    if (isSelected) {
        // #ffa733 warm amber rim/tint
        float3 selCol = srgbToLinear(float3(1.0000f, 0.6549f, 0.2000f));
        albedo = mix(albedo, selCol, 0.20f);
        rimColor = selCol;
        rimStrength = max(rimStrength, 0.65f);
    } else if (isHovered) {
        // #9fd8ff sky hover highlight
        float3 hovCol = srgbToLinear(float3(0.6235f, 0.8471f, 1.0000f));
        albedo = mix(albedo, hovCol, 0.15f);
        rimColor = mix(rimColor, hovCol, rimStrength > 0.0f ? 0.5f : 1.0f);
        rimStrength = max(rimStrength, 0.42f);
    }

    float3 lit = evaluateStudioPBR(albedo, roughness, metalness, N, V, diffuseScale);

    if (rimStrength > 0.0f) {
        float rim = pow(1.0f - NdotV, 2.2f);
        lit += rimColor * (rim * rimStrength + 0.05f * rimStrength);
    }

    float3 mapped = linearToSRGB(acesFilm(lit));
    float alpha = saturate(mesh.baseColorRGBA.a * mesh.opacity);
    return float4(mapped, alpha);
}

// ============================================================================
// Pass 3: Crisp CAD Edges + World Rulers + Fit Caliper Lines
// ============================================================================

struct EdgeVertexIn {
    float3 position [[attribute(0)]];
};

struct EdgeUniforms {
    float4x4 modelMatrix;
    float4 edgeColor;
    float depthBias;
    float pad0;
    float pad1;
    float pad2;
};

struct EdgeVertexOut {
    float4 position [[position]];
    float3 worldPos;
};

vertex EdgeVertexOut edgeVertex(
    EdgeVertexIn in [[stage_in]],
    constant CADFrameUniforms& frame [[buffer(1)]],
    constant EdgeUniforms& edge [[buffer(2)]]
) {
    EdgeVertexOut out;
    float4 wp = edge.modelMatrix * float4(in.position, 1.0f);
    out.worldPos = wp.xyz;
    float4 clip = frame.viewProj * wp;
    // Slight forward depth bias to eliminate Z-fighting with coplanar solid faces
    clip.z -= edge.depthBias * clip.w;
    out.position = clip;
    return out;
}

fragment float4 edgeFragment(
    EdgeVertexOut in [[stage_in]],
    constant CADFrameUniforms& frame [[buffer(1)]],
    constant EdgeUniforms& edge [[buffer(2)]]
) {
    if (frame.sectionEnabled != 0u) {
        if (dot(in.worldPos, frame.sectionPlane.xyz) > frame.sectionPlane.w) {
            discard_fragment();
        }
    }
    return edge.edgeColor;
}

struct ColoredLineVertex {
    float4 position;
    float4 color;
};

struct ColoredLineOut {
    float4 position [[position]];
    float4 color;
};

vertex ColoredLineOut coloredLineVertex(
    uint vid [[vertex_id]],
    const device ColoredLineVertex* verts [[buffer(0)]],
    constant CADFrameUniforms& frame [[buffer(1)]]
) {
    ColoredLineVertex v = verts[vid];
    ColoredLineOut out;
    float4 clip = frame.viewProj * float4(v.position.xyz, 1.0f);
    clip.z -= 0.00025f * clip.w;
    out.position = clip;
    out.color = v.color;
    return out;
}

fragment float4 coloredLineFragment(ColoredLineOut in [[stage_in]]) {
    return in.color;
}

// ============================================================================
// Pass 4: GPU-Instanced 3D Print Toolpath Bead Pass (581k+ beads @ 60 FPS)
// ============================================================================

struct BeadTemplateVertex {
    float4 profile;   // (side, up, alongT, capSign)
    float4 normalXY;  // (nSide, nUp, 0, 0)
};

// Exact 40-byte C ABI match to BomcadRoadInstance
struct RoadInstance {
    float ax;
    float ay;
    float az;
    float bx;
    float by;
    float bz;
    float width;
    float height;
    uint kind;
    uint layer;
};

struct PrintFrameUniforms {
    float4x4 viewProj;
    float4 cameraPos;
    float zMin;
    float zMax;
    uint colorMode;
    uint kindFilterMask;
    uint sliceFocusEnabled;
    float sliceFocusZ;
    float sliceFocusBand;
    uint slicePassMode;
    float beadDimAlpha;
    float pad0;
    float pad1;
    float pad2;
};

struct BeadVertexOut {
    float4 position [[position]];
    float3 worldPos;
    float3 worldNormal;
    float3 baseColorSRGB;
    float roughness;
    float isActiveBand;
};

inline float3 heightTurboRamp(float t) {
    float x = saturate(t);
    // 5-stop Turbo cobalt -> cyan -> emerald -> amber -> coral
    const float3 c0 = float3(0.1686f, 0.3608f, 0.9059f); // Cobalt #2b5ce7
    const float3 c1 = float3(0.1176f, 0.7843f, 0.9098f); // Cyan   #1ec8e8
    const float3 c2 = float3(0.1961f, 0.8314f, 0.5098f); // Emerald #32d482
    const float3 c3 = float3(0.9608f, 0.6510f, 0.1373f); // Amber  #f5a623
    const float3 c4 = float3(0.9412f, 0.3373f, 0.2902f); // Coral  #f0564a

    if (x < 0.25f) return mix(c0, c1, x * 4.0f);
    if (x < 0.50f) return mix(c1, c2, (x - 0.25f) * 4.0f);
    if (x < 0.75f) return mix(c2, c3, (x - 0.50f) * 4.0f);
    return mix(c3, c4, (x - 0.75f) * 4.0f);
}

inline float3 beadColorForKind(uint kind, uint colorMode, float heightT) {
    if (colorMode == 1u) {
        return heightTurboRamp(heightT);
    }

    // Type palette: #ee6c26 Model, #4b94f5 Support, #2fd096 Interface, #ec5ec0 Bridge
    if (kind == 1u) return float3(0.2941f, 0.5804f, 0.9608f);
    if (kind == 2u) return float3(0.1843f, 0.8157f, 0.5882f);
    if (kind == 3u) return float3(0.9255f, 0.3686f, 0.7529f);

    if (colorMode == 2u) {
        // Filament mode: satin graphite charcoal for model roads
        return float3(0.195f, 0.220f, 0.248f);
    }
    return float3(0.9333f, 0.4235f, 0.1490f);
}

vertex BeadVertexOut beadVertex(
    uint vid [[vertex_id]],
    uint iid [[instance_id]],
    const device BeadTemplateVertex* tpl [[buffer(0)]],
    const device RoadInstance* roads [[buffer(1)]],
    constant PrintFrameUniforms& u [[buffer(2)]]
) {
    BeadVertexOut out;
    RoadInstance road = roads[iid];

    // Live kind-filter bitmask culling in vertex stage (zero buffer rebuild!)
    uint kindBit = 1u << min(road.kind, 3u);
    if ((u.kindFilterMask & kindBit) == 0u) {
        out.position = float4(0.0f, 0.0f, 2.0f, 1.0f);
        out.worldPos = float3(0.0f);
        out.worldNormal = float3(0.0f, 0.0f, 1.0f);
        out.baseColorSRGB = float3(0.0f);
        out.roughness = 0.5f;
        out.isActiveBand = 0.0f;
        return out;
    }

    float3 a = float3(road.ax, road.ay, road.az);
    float3 b = float3(road.bx, road.by, road.bz);
    float3 delta = b - a;
    float segLen = length(delta);

    float avgZ = 0.5f * (a.z + b.z);
    bool inActiveBand = abs(avgZ - u.sliceFocusZ) <= u.sliceFocusBand;
    bool isAboveBand = avgZ > (u.sliceFocusZ + u.sliceFocusBand);

    // Slice focus pass culling:
    // slicePassMode == 1 -> draw ONLY active layer band (opaque)
    // slicePassMode == 2 -> draw ONLY lower layers below active band (depth prepass + translucent navy)
    if (u.sliceFocusEnabled != 0u) {
        if (u.slicePassMode == 1u && !inActiveBand) {
            out.position = float4(0.0f, 0.0f, 2.0f, 1.0f);
            out.worldPos = float3(0.0f);
            out.worldNormal = float3(0.0f, 0.0f, 1.0f);
            out.baseColorSRGB = float3(0.0f);
            out.roughness = 0.5f;
            out.isActiveBand = 0.0f;
            return out;
        }
        if (u.slicePassMode == 2u && (inActiveBand || isAboveBand)) {
            out.position = float4(0.0f, 0.0f, 2.0f, 1.0f);
            out.worldPos = float3(0.0f);
            out.worldNormal = float3(0.0f, 0.0f, 1.0f);
            out.baseColorSRGB = float3(0.0f);
            out.roughness = 0.5f;
            out.isActiveBand = 0.0f;
            return out;
        }
    }

    if (segLen < 1e-5f) {
        out.position = float4(0.0f, 0.0f, 2.0f, 1.0f);
        out.worldPos = float3(0.0f);
        out.worldNormal = float3(0.0f, 0.0f, 1.0f);
        out.baseColorSRGB = float3(0.0f);
        out.roughness = 0.5f;
        out.isActiveBand = 0.0f;
        return out;
    }

    float3 T = delta / segLen;
    float3 sideRaw = cross(float3(0.0f, 0.0f, 1.0f), T);
    float3 side = length_squared(sideRaw) > 1e-6f ? normalize(sideRaw) : float3(1.0f, 0.0f, 0.0f);
    float3 up = normalize(cross(T, side));

    BeadTemplateVertex tv = tpl[vid];
    float halfW = max(road.width, 0.12f) * 0.5f;
    float halfH = max(road.height, 0.06f) * 0.5f;

    // Slight endpoint extension (12% of half-width) seals miter corners between adjacent extrusion segments
    float ext = min(halfW * 0.14f, 0.06f);
    float3 pStart = a - T * ext;
    float3 pEnd = b + T * ext;
    float3 spine = mix(pStart, pEnd, tv.profile.z);

    // Center bead half-height below toolpath Z so layer 1 rests cleanly on Z=0 PEI sheet
    float3 center = spine - up * (halfH * 0.96f);
    float3 worldPos = center + side * (tv.profile.x * halfW) + up * (tv.profile.y * halfH);

    float3 worldNormal;
    if (abs(tv.profile.w) > 0.5f) {
        worldNormal = T * tv.profile.w;
    } else {
        worldNormal = normalize(side * tv.normalXY.x + up * tv.normalXY.y);
    }

    float zSpan = max(u.zMax - u.zMin, 0.001f);
    float heightT = (avgZ - u.zMin) / zSpan;

    out.position = u.viewProj * float4(worldPos, 1.0f);
    out.worldPos = worldPos;
    out.worldNormal = worldNormal;
    out.baseColorSRGB = beadColorForKind(road.kind, u.colorMode, heightT);
    out.roughness = (u.colorMode == 2u && road.kind == 0u) ? 0.34f : 0.44f;
    out.isActiveBand = inActiveBand ? 1.0f : 0.0f;
    return out;
}

fragment float4 beadFragment(
    BeadVertexOut in [[stage_in]],
    constant PrintFrameUniforms& u [[buffer(2)]]
) {
    float3 N = normalize(in.worldNormal);
    float3 V = normalize(u.cameraPos.xyz - in.worldPos);

    // Dimmed lower layers in Slice Focus mode -> translucent slate-navy
    if (u.sliceFocusEnabled != 0u && u.slicePassMode == 2u) {
        float3 navyAlbedo = srgbToLinear(float3(0.175f, 0.245f, 0.335f));
        float3 litNavy = evaluateStudioPBR(navyAlbedo, 0.58f, 0.05f, N, V, 1.0f);
        float rim = pow(1.0f - max(dot(N, V), 0.0f), 2.4f);
        litNavy += float3(0.10f, 0.16f, 0.24f) * rim;
        return float4(linearToSRGB(acesFilm(litNavy)), u.beadDimAlpha);
    }

    float3 albedo = srgbToLinear(in.baseColorSRGB);
    float3 lit = evaluateStudioPBR(albedo, in.roughness, 0.04f, N, V, 1.0f);

    // Subtle crisp emphasis on active slice band when Slice Focus is enabled
    if (u.sliceFocusEnabled != 0u && in.isActiveBand > 0.5f) {
        lit *= 1.12f;
    }

    return float4(linearToSRGB(acesFilm(lit)), 1.0f);
}

// Depth-only pass for lower layers in Slice Focus mode (eliminates translucent overdraw)
fragment void beadDepthOnlyFragment() {
}

// ============================================================================
// Pass 5: Textured Charcoal PEI Build Plate with 10mm / 50mm Metric Grid
// ============================================================================

struct BuildPlateUniforms {
    float4x4 viewProj;
    float4 cameraPos;
    float4 bedRect;    // (originX, originY, width, depth)
    float plateZ;
    float minorStep;
    float majorStep;
    float pad;
};

struct BuildPlateOut {
    float4 position [[position]];
    float3 worldPos;
    float2 localMM;
};

vertex BuildPlateOut buildPlateVertex(
    uint vid [[vertex_id]],
    constant BuildPlateUniforms& u [[buffer(0)]]
) {
    // 2 triangles forming the build plate quad in XY at z = plateZ
    const float2 corners[6] = {
        float2(0.0f, 0.0f),
        float2(1.0f, 0.0f),
        float2(1.0f, 1.0f),
        float2(0.0f, 0.0f),
        float2(1.0f, 1.0f),
        float2(0.0f, 1.0f)
    };
    float2 c = corners[vid];
    float2 local = c * u.bedRect.zw;
    float3 wp = float3(u.bedRect.x + local.x, u.bedRect.y + local.y, u.plateZ);

    BuildPlateOut out;
    out.position = u.viewProj * float4(wp, 1.0f);
    out.worldPos = wp;
    out.localMM = local;
    return out;
}

inline float peiGrainHash(float2 p) {
    float3 p3 = fract(float3(p.xyx) * 0.1031f);
    p3 += dot(p3, p3.yzx + 33.33f);
    return fract((p3.x + p3.y) * p3.z);
}

inline float gridLineAlpha(float2 coordMM, float stepMM, float lineWidthPx) {
    float2 scaled = coordMM / max(stepMM, 0.001f);
    float2 distToGrid = abs(fract(scaled - 0.5f) - 0.5f);
    float2 fw = max(fwidth(scaled), float2(1e-5f));
    float2 line = distToGrid / (fw * lineWidthPx);
    float m = min(line.x, line.y);
    return 1.0f - saturate(m);
}

fragment float4 buildPlateFragment(
    BuildPlateOut in [[stage_in]],
    bool isFrontFacing [[front_facing]],
    constant BuildPlateUniforms& u [[buffer(0)]]
) {
    float2 bedSize = u.bedRect.zw;
    float2 p = in.localMM;

    // Textured powder-coated charcoal PEI grain
    float grain1 = peiGrainHash(floor(p * 3.8f));
    float grain2 = peiGrainHash(floor(p * 9.5f));
    float sparkle = (grain1 * 0.65f + grain2 * 0.35f) - 0.5f;

    float3 basePEI = float3(0.036f, 0.043f, 0.050f) * (1.0f + sparkle * 0.22f);

    float3 N = isFrontFacing ? float3(0.0f, 0.0f, 1.0f) : float3(0.0f, 0.0f, -1.0f);
    float3 V = normalize(u.cameraPos.xyz - in.worldPos);
    float3 litPEI = evaluateStudioPBR(basePEI, 0.52f + sparkle * 0.08f, 0.14f, N, V, isFrontFacing ? 1.0f : 0.65f);
    float3 col = linearToSRGB(acesFilm(litPEI));

    // Anti-aliased 10mm minor & 50mm major metric grid on top surface
    if (isFrontFacing) {
        float minorA = gridLineAlpha(p, u.minorStep, 1.05f);
        float majorA = gridLineAlpha(p, u.majorStep, 1.35f);

        float3 minorCol = float3(0.22f, 0.27f, 0.31f);
        float3 majorCol = float3(0.34f, 0.41f, 0.46f);

        col = mix(col, minorCol, minorA * 0.42f);
        col = mix(col, majorCol, majorA * 0.72f);

        // Crisp perimeter border + warm orange front (-Y) orientation bar
        float edgeDist = min(min(p.x, bedSize.x - p.x), min(p.y, bedSize.y - p.y));
        float fwEdge = max(fwidth(p.x), fwidth(p.y));
        float borderA = 1.0f - smoothstep(0.6f, max(1.4f, fwEdge * 2.2f), edgeDist);
        col = mix(col, float3(0.45f, 0.52f, 0.57f), borderA * 0.80f);

        if (p.y < 1.8f && p.x > 6.0f && p.x < bedSize.x - 6.0f) {
            float frontBar = 1.0f - smoothstep(0.9f, 1.8f, p.y);
            col = mix(col, float3(1.0f, 0.478f, 0.235f), frontBar * 0.85f);
        }
    }

    return float4(col, 1.0f);
}
"""#
}
