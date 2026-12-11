import Foundation
import Observation
import QuartzCore
import simd

/// Canonical CAD camera views in BOMCAD's right-handed +Z up, -Y front coordinate system.
public enum CameraPreset: String, CaseIterable, Identifiable, Sendable {
    case iso
    case front
    case back
    case right
    case left
    case top
    case bottom

    public var id: String { rawValue }

    public var displayName: String {
        switch self {
        case .iso: "Iso"
        case .front: "Front"
        case .back: "Back"
        case .right: "Right"
        case .left: "Left"
        case .top: "Top"
        case .bottom: "Bottom"
        }
    }

    public var shortLabel: String {
        switch self {
        case .iso: "ISO"
        case .front: "FRT"
        case .back: "BCK"
        case .right: "RGT"
        case .left: "LFT"
        case .top: "TOP"
        case .bottom: "BTM"
        }
    }

    /// Unit quaternion defining the camera-to-world rotation for this cardinal view.
    /// Local +X = screen right, +Y = screen up, +Z = vector from target toward eye.
    public var orientation: simd_quatf {
        switch self {
        case .front:
            // Eye on -Y looking toward +Y, +X right, +Z up
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(0, -1, 0), worldUp: SIMD3<Float>(0, 0, 1))
        case .back:
            // Eye on +Y looking toward -Y, -X right, +Z up
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(0, 1, 0), worldUp: SIMD3<Float>(0, 0, 1))
        case .right:
            // Eye on +X looking toward -X, +Y right, +Z up
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(1, 0, 0), worldUp: SIMD3<Float>(0, 0, 1))
        case .left:
            // Eye on -X looking toward +X, -Y right, +Z up
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(-1, 0, 0), worldUp: SIMD3<Float>(0, 0, 1))
        case .top:
            // Eye on +Z looking down -Z, +X right, +Y up (-Y front at bottom)
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(0, 0, 1), worldUp: SIMD3<Float>(0, 1, 0))
        case .bottom:
            // Eye on -Z looking up +Z, +X right, -Y up
            return OrbitCamera.orientationFrom(eyeDirection: SIMD3<Float>(0, 0, -1), worldUp: SIMD3<Float>(0, -1, 0))
        case .iso:
            // Spherical az = -45 deg, el = 35.2643897 deg -> normalize(+1, -1, +1)
            let az: Float = -.pi / 4.0
            let el: Float = 35.2643897 * (.pi / 180.0)
            let dir = SIMD3<Float>(
                cos(el) * cos(az),
                cos(el) * sin(az),
                sin(el)
            )
            return OrbitCamera.orientationFrom(eyeDirection: dir, worldUp: SIMD3<Float>(0, 0, 1))
        }
    }
}

/// Unique request wrapper so SwiftUI views can trigger the same preset repeatedly.
public struct CameraPresetRequest: Equatable, Sendable {
    public let id: UUID
    public let preset: CameraPreset
    public let animated: Bool

    public init(preset: CameraPreset, animated: Bool = true, id: UUID = UUID()) {
        self.id = id
        self.preset = preset
        self.animated = animated
    }
}

/// World-space pick ray returned by `OrbitCamera.ray(atNormalizedPoint:)`.
public struct WorldRay: Equatable, Sendable {
    public var origin: SIMD3<Float>
    public var direction: SIMD3<Float>

    public init(origin: SIMD3<Float>, direction: SIMD3<Float>) {
        self.origin = origin
        self.direction = direction
    }
}

/// Right-handed +Z up, -Y front CAD camera with quaternion trackball orbit (zero gimbal lock),
/// surface-aware zoom, smooth ease-out animations, Metal [0, 1] NDC Z projections, and ray unprojection.
@Observable
@MainActor
public final class OrbitCamera {
    /// Look-at pivot in world millimeters.
    public var target: SIMD3<Float> = .zero

    /// Distance from `target` to `eye` in world millimeters.
    public var distance: Float = 260.0

    /// Camera-to-world orientation quaternion (local +X right, +Y up, +Z toward eye).
    public var orientation: simd_quatf = CameraPreset.iso.orientation

    /// Vertical field of view in radians for perspective projection.
    public var fovY: Float = 34.0 * (.pi / 180.0)

    /// Toggles orthographic vs. perspective projection while preserving apparent scale at `target`.
    public var isOrthographic: Bool = false

    /// Reference scene bounding radius in mm used to tune dynamic near/far clipping planes & zoom limits.
    public var sceneRadius: Float = 150.0

    /// Last known viewport aspect ratio (`width / height`), updated automatically by Metal views.
    public var aspect: Float = 16.0 / 10.0

    /// Incremented whenever the camera pose changes so views can trigger redraws cleanly.
    public private(set) var revision: UInt64 = 0

    // MARK: - Animation state (ignored by SwiftUI observation for smooth 60/120Hz stepping)

    private struct WeakRedrawHandler {
        weak var owner: AnyObject?
        let handler: @MainActor () -> Void
    }

    @ObservationIgnored private var redrawHandlers: [ObjectIdentifier: WeakRedrawHandler] = [:]
    @ObservationIgnored private var animActive: Bool = false
    @ObservationIgnored private var animStartTime: CFTimeInterval = 0
    @ObservationIgnored private var animDuration: CFTimeInterval = 0.30
    @ObservationIgnored private var animFromTarget: SIMD3<Float> = .zero
    @ObservationIgnored private var animToTarget: SIMD3<Float> = .zero
    @ObservationIgnored private var animFromDistance: Float = 260.0
    @ObservationIgnored private var animToDistance: Float = 260.0
    @ObservationIgnored private var animFromOrientation: simd_quatf = CameraPreset.iso.orientation
    @ObservationIgnored private var animToOrientation: simd_quatf = CameraPreset.iso.orientation

    public var isAnimating: Bool { animActive }

    public init(
        target: SIMD3<Float> = .zero,
        distance: Float = 260.0,
        preset: CameraPreset = .iso,
        isOrthographic: Bool = false
    ) {
        self.target = target
        self.distance = max(distance, 1.0)
        self.orientation = preset.orientation
        self.isOrthographic = isOrthographic
    }

    // MARK: - Derived Basis & Angles

    /// Camera screen-right axis in world space.
    public var right: SIMD3<Float> {
        simd_normalize(orientation.act(SIMD3<Float>(1, 0, 0)))
    }

    /// Camera screen-up axis in world space.
    public var up: SIMD3<Float> {
        simd_normalize(orientation.act(SIMD3<Float>(0, 1, 0)))
    }

    /// Outward vector from `target` toward `eye` in world space.
    public var outward: SIMD3<Float> {
        simd_normalize(orientation.act(SIMD3<Float>(0, 0, 1)))
    }

    /// Forward viewing direction from `eye` toward `target` in world space.
    public var forward: SIMD3<Float> {
        -outward
    }

    /// Camera eye position in world millimeters.
    public var eye: SIMD3<Float> {
        target + outward * distance
    }

    /// Azimuth angle in radians in the XY plane (`atan2(outward.y, outward.x)`).
    public var yaw: Float {
        atan2(outward.y, outward.x)
    }

    /// Elevation angle in radians above the XY plane (`asin(clamp(outward.z, -1, 1))`).
    public var pitch: Float {
        asin(max(-1.0, min(1.0, outward.z)))
    }

    // MARK: - Matrices (Metal [0, 1] NDC Z)

    /// Dynamic near & far clipping planes sized to the current distance and scene radius.
    public var clipPlanes: (near: Float, far: Float) {
        let span = max(sceneRadius, distance * 0.5, 10.0)
        if isOrthographic {
            let depth = max(span * 8.0, distance * 6.0, 2000.0)
            return (-depth, depth)
        } else {
            let near = max(distance - span * 1.6, distance * 0.02, 0.25)
            let far = max(distance + span * 3.0, near * 20.0)
            return (near, far)
        }
    }

    /// Right-handed world-to-view matrix (`target` lies at `(0, 0, -distance)` in view space).
    public var viewMatrix: simd_float4x4 {
        let r = right
        let u = up
        let b = outward
        let e = eye
        return simd_float4x4(
            SIMD4<Float>(r.x, u.x, b.x, 0),
            SIMD4<Float>(r.y, u.y, b.y, 0),
            SIMD4<Float>(r.z, u.z, b.z, 0),
            SIMD4<Float>(-simd_dot(r, e), -simd_dot(u, e), -simd_dot(b, e), 1)
        )
    }

    /// Right-handed Metal `[0, 1]` NDC Z projection matrix for the given aspect ratio (`width / height`).
    public func projectionMatrix(aspect: Float) -> simd_float4x4 {
        let safeAspect = max(aspect, 0.01)
        let (near, far) = clipPlanes

        if isOrthographic {
            let halfHeight = max(distance * tan(fovY * 0.5), 0.1)
            let halfWidth = halfHeight * safeAspect
            return Self.makeOrthoRH_ZO(
                left: -halfWidth,
                right: halfWidth,
                bottom: -halfHeight,
                top: halfHeight,
                near: near,
                far: far
            )
        } else {
            return Self.makePerspectiveRH_ZO(
                fovY: fovY,
                aspect: safeAspect,
                near: near,
                far: far
            )
        }
    }

    /// Combined `projectionMatrix(aspect:) * viewMatrix`.
    public func viewProjectionMatrix(aspect: Float) -> simd_float4x4 {
        projectionMatrix(aspect: aspect) * viewMatrix
    }

    /// Builds a right-handed perspective matrix mapping view Z in `[-far, -near]` to Metal NDC Z `[0, 1]`.
    nonisolated public static func makePerspectiveRH_ZO(
        fovY: Float,
        aspect: Float,
        near: Float,
        far: Float
    ) -> simd_float4x4 {
        let ys = 1.0 / tan(fovY * 0.5)
        let xs = ys / max(aspect, 0.01)
        let zs = far / (near - far)
        let wz = (near * far) / (near - far)
        return simd_float4x4(
            SIMD4<Float>(xs, 0, 0, 0),
            SIMD4<Float>(0, ys, 0, 0),
            SIMD4<Float>(0, 0, zs, -1),
            SIMD4<Float>(0, 0, wz, 0)
        )
    }

    /// Builds a right-handed orthographic matrix mapping view Z in `[-far, -near]` to Metal NDC Z `[0, 1]`.
    nonisolated public static func makeOrthoRH_ZO(
        left: Float,
        right: Float,
        bottom: Float,
        top: Float,
        near: Float,
        far: Float
    ) -> simd_float4x4 {
        let invW = 1.0 / (right - left)
        let invH = 1.0 / (top - bottom)
        let invD = 1.0 / (near - far)
        return simd_float4x4(
            SIMD4<Float>(2.0 * invW, 0, 0, 0),
            SIMD4<Float>(0, 2.0 * invH, 0, 0),
            SIMD4<Float>(0, 0, invD, 0),
            SIMD4<Float>(-(right + left) * invW, -(top + bottom) * invH, near * invD, 1)
        )
    }

    // MARK: - Free Trackball Orbit, Pan, Surface-Aware Zoom

    /// Free quaternion trackball orbit (zero gimbal lock over +Z / -Z poles).
    /// - Parameters:
    ///   - deltaX: Pointer horizontal delta in points (positive = moving right).
    ///   - deltaY: Pointer vertical delta in points (positive = moving down, matching `NSEvent.deltaY`).
    ///   - sensitivity: Radians per point (defaults to ~0.0068 rad/pt).
    public func orbit(deltaX: Float, deltaY: Float, sensitivity: Float = 0.0068) {
        cancelAnimation()
        let angleX = -deltaX * sensitivity
        let angleY = -deltaY * sensitivity
        guard abs(angleX) > 1e-6 || abs(angleY) > 1e-6 else { return }

        // Combine local-up (horizontal drag) and local-right (vertical drag) into one shortest-arc trackball twist.
        let axis = up * angleX + right * angleY
        let mag = simd_length(axis)
        guard mag > 1e-6 else { return }

        let dq = simd_quatf(angle: mag, axis: axis / mag)
        orientation = simd_normalize(dq * orientation)
        bumpRevision()
    }

    /// Pans `target` parallel to the camera image plane.
    /// - Parameters:
    ///   - deltaX: Pointer horizontal delta in points (positive = moving right).
    ///   - deltaY: Pointer vertical delta in points (positive = moving down, matching `NSEvent.deltaY`).
    ///   - viewportHeight: Viewport height in points so 1 pt drag shifts the target plane by 1 pt on screen.
    public func pan(deltaX: Float, deltaY: Float, viewportHeight: Float) {
        cancelAnimation()
        let h = max(viewportHeight, 1.0)
        let worldHeight = 2.0 * distance * tan(fovY * 0.5)
        let mmPerPoint = worldHeight / h
        // Dragging right pulls the model right -> camera target shifts left (-right).
        // Dragging down pulls the model down -> camera target shifts up (+up).
        let shift = (-right * deltaX + up * deltaY) * mmPerPoint
        target += shift
        bumpRevision()
    }

    /// Surface-aware zoom toward either a known 3D surface anchor or the ray intersection on the target plane.
    /// - Parameters:
    ///   - scaleFactor: `< 1` zooms in, `> 1` zooms out (e.g. `0.90` zooms in 10%).
    ///   - anchorNormalizedPoint: Cursor position in `[0, 1] x [0, 1]` with origin at bottom-left (`NSView` convention).
    ///   - surfacePoint: Optional world-space hit point under the cursor for exact surface-locked zooming.
    public func zoom(
        scaleFactor: Float,
        anchorNormalizedPoint: SIMD2<Float>? = nil,
        surfacePoint: SIMD3<Float>? = nil
    ) {
        cancelAnimation()
        let minDist = max(0.5, sceneRadius * 0.005)
        let maxDist = max(sceneRadius * 40.0, 20_000.0)
        let oldDist = distance
        let newDist = max(minDist, min(maxDist, oldDist * scaleFactor))
        let ratio = newDist / max(oldDist, 1e-5)

        if let surface = surfacePoint {
            // Pull target proportionally toward the hovered surface point so it remains steady under the cursor.
            target = surface + (target - surface) * ratio
        } else if let anchor = anchorNormalizedPoint {
            let pickRay = ray(atNormalizedPoint: anchor, aspect: aspect)
            // Intersect cursor ray with the plane passing through `target` perpendicular to `forward`.
            let denom = simd_dot(pickRay.direction, forward)
            if abs(denom) > 1e-5 {
                let t = simd_dot(target - pickRay.origin, forward) / denom
                if t.isFinite && t > 0 {
                    let planePoint = pickRay.origin + pickRay.direction * t
                    target = planePoint + (target - planePoint) * ratio
                }
            }
        }

        distance = newDist
        bumpRevision()
    }

    /// Smoothly focuses the camera on a 3D world point (e.g. double-click focus).
    public func focus(on point: SIMD3<Float>, distance newDistance: Float? = nil, animated: Bool = true) {
        let destDist = newDistance ?? max(sceneRadius * 0.45, distance * 0.55)
        animateTo(
            target: point,
            distance: max(1.0, destDist),
            orientation: orientation,
            animated: animated
        )
    }

    /// Snaps smoothly (ease-out) to a cardinal CAD preset (`Iso`, `Front`, `Back`, `Right`, `Left`, `Top`, `Bottom`).
    public func snap(to preset: CameraPreset, animated: Bool = true, duration: CFTimeInterval = 0.32) {
        animateTo(
            target: target,
            distance: distance,
            orientation: preset.orientation,
            animated: animated,
            duration: duration
        )
    }

    /// Frames an axis-aligned bounding box in world millimeters with comfortable CAD margin.
    public func frameBounds(
        min bMin: SIMD3<Float>,
        max bMax: SIMD3<Float>,
        preset: CameraPreset? = nil,
        padding: Float = 1.24,
        animated: Bool = true
    ) {
        guard bMin.x.isFinite && bMin.y.isFinite && bMin.z.isFinite &&
              bMax.x.isFinite && bMax.y.isFinite && bMax.z.isFinite else {
            return
        }

        let center = (bMin + bMax) * 0.5
        let extents = simd_max(bMax - bMin, SIMD3<Float>(repeating: 0.5))
        let radius = max(simd_length(extents) * 0.5, 1.0)
        sceneRadius = radius

        let halfFovV = fovY * 0.5
        let halfFovH = atan(tan(halfFovV) * max(aspect, 0.25))
        let limitingSin = max(min(sin(halfFovV), sin(halfFovH)), 0.15)
        let fitDist = (radius / limitingSin) * padding

        let targetOrientation = preset?.orientation ?? orientation
        animateTo(
            target: center,
            distance: max(fitDist, 2.0),
            orientation: targetOrientation,
            animated: animated
        )
    }

    /// Smoothly moves only the target (e.g. "Follow nozzle" mode in Print playback) without fighting user orbit/zoom.
    public func followTarget(_ desiredTarget: SIMD3<Float>, smoothing: Float = 0.18) {
        guard !animActive else { return }
        let alpha = max(0.01, min(1.0, smoothing))
        let next = simd_mix(target, desiredTarget, SIMD3<Float>(repeating: alpha))
        if simd_distance_squared(next, target) > 1e-6 {
            target = next
            bumpRevision()
        }
    }

    public func toggleProjection() {
        isOrthographic.toggle()
        bumpRevision()
    }

    // MARK: - Ray Unprojection for Rust BVH Picking

    /// Converts a normalized viewport point (`x in [0, 1]` left-to-right, `y in [0, 1]` bottom-to-top,
    /// matching `NSView.convert(event.locationInWindow, from: nil) / bounds.size`) into a world-space ray
    /// for `bomcad_pick_ray_json`.
    public func ray(atNormalizedPoint pt: SIMD2<Float>, aspect overrideAspect: Float? = nil) -> WorldRay {
        let a = max(overrideAspect ?? aspect, 0.01)
        let ndcX = pt.x * 2.0 - 1.0
        let ndcY = pt.y * 2.0 - 1.0

        let invVP = viewProjectionMatrix(aspect: a).inverse
        let nearH = invVP * SIMD4<Float>(ndcX, ndcY, 0.0, 1.0)
        let farH = invVP * SIMD4<Float>(ndcX, ndcY, 1.0, 1.0)

        let nearW = abs(nearH.w) > 1e-6 ? nearH.w : 1.0
        let farW = abs(farH.w) > 1e-6 ? farH.w : 1.0
        let nearWorld = SIMD3<Float>(nearH.x, nearH.y, nearH.z) / nearW
        let farWorld = SIMD3<Float>(farH.x, farH.y, farH.z) / farW

        if isOrthographic {
            let dir = simd_normalize(farWorld - nearWorld)
            return WorldRay(origin: nearWorld, direction: dir)
        } else {
            let origin = eye
            let dir = simd_normalize(farWorld - origin)
            return WorldRay(origin: origin, direction: dir)
        }
    }

    // MARK: - Smooth Ease-Out Animation Stepping

    /// Advances any active camera snap/frame animation. Returns `true` while still animating.
    @discardableResult
    public func stepAnimation(currentTime: CFTimeInterval = CACurrentMediaTime()) -> Bool {
        guard animActive else { return false }

        let elapsed = max(0.0, currentTime - animStartTime)
        let rawT = animDuration > 0 ? min(1.0, elapsed / animDuration) : 1.0
        // Cubic ease-out: 1 - (1 - t)^3
        let inv = 1.0 - rawT
        let eased = Float(1.0 - inv * inv * inv)

        target = simd_mix(animFromTarget, animToTarget, SIMD3<Float>(repeating: eased))
        distance = animFromDistance + (animToDistance - animFromDistance) * eased
        orientation = simd_normalize(simd_slerp(animFromOrientation, animToOrientation, eased))
        bumpRevision(notify: false)

        if rawT >= 1.0 {
            animActive = false
            target = animToTarget
            distance = animToDistance
            orientation = animToOrientation
            bumpRevision(notify: false)
            return false
        }
        return true
    }

    public func cancelAnimation() {
        animActive = false
    }

    // MARK: - Orientation Math Helpers

    /// Builds a right-handed camera-to-world orientation quaternion whose +Z points along `eyeDirection`
    /// (from target toward eye) and whose +Y aligns with `worldUp`.
    nonisolated public static func orientationFrom(
        eyeDirection: SIMD3<Float>,
        worldUp: SIMD3<Float>
    ) -> simd_quatf {
        let b = simd_normalize(eyeDirection)
        var uHint = simd_normalize(worldUp)
        if abs(simd_dot(b, uHint)) > 0.999 {
            uHint = abs(b.y) < 0.9 ? SIMD3<Float>(0, 1, 0) : SIMD3<Float>(1, 0, 0)
        }
        let r = simd_normalize(simd_cross(uHint, b))
        let u = simd_normalize(simd_cross(b, r))
        let rot = simd_float3x3(columns: (r, u, b))
        return simd_normalize(simd_quatf(rot))
    }

    private func animateTo(
        target newTarget: SIMD3<Float>,
        distance newDistance: Float,
        orientation newOrientation: simd_quatf,
        animated: Bool,
        duration: CFTimeInterval = 0.30
    ) {
        var destQ = simd_normalize(newOrientation)
        // Ensure shortest-arc quaternion SLERP
        if simd_dot(orientation.vector, destQ.vector) < 0 {
            destQ = simd_quatf(vector: -destQ.vector)
        }

        if !animated {
            animActive = false
            target = newTarget
            distance = newDistance
            orientation = destQ
            bumpRevision()
            return
        }

        animFromTarget = target
        animToTarget = newTarget
        animFromDistance = distance
        animToDistance = newDistance
        animFromOrientation = orientation
        animToOrientation = destQ
        animStartTime = CACurrentMediaTime()
        animDuration = max(0.05, duration)
        animActive = true
        bumpRevision()
    }

    /// Registers a lightweight weak-owned callback invoked whenever the camera pose or animation state changes
    /// (so paused `MTKView`s wake up immediately when `ViewCubeView` or buttons animate the camera).
    public func registerRedrawHandler(owner: AnyObject, handler: @escaping @MainActor () -> Void) {
        redrawHandlers[ObjectIdentifier(owner)] = WeakRedrawHandler(owner: owner, handler: handler)
    }

    public func unregisterRedrawHandler(owner: AnyObject) {
        redrawHandlers.removeValue(forKey: ObjectIdentifier(owner))
    }

    private func bumpRevision(notify: Bool = true) {
        revision &+= 1
        if notify {
            var staleKeys: [ObjectIdentifier] = []
            for (key, entry) in redrawHandlers {
                if entry.owner == nil {
                    staleKeys.append(key)
                } else {
                    entry.handler()
                }
            }
            for key in staleKeys {
                redrawHandlers.removeValue(forKey: key)
            }
        }
    }
}
