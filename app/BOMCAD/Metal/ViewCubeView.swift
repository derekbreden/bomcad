import Foundation
import SwiftUI
import simd

/// Interactive 78×78 frosted-glass 3D ViewCube overlay synced live to `OrbitCamera`.
/// Displays depth-sorted clickable cardinal faces (`TOP`, `FRT`, `RGT`, `LFT`, `BCK`, `BTM`),
/// a quick `Iso` snap button, and 3D-projected `X` / `Y` / `Z` axis indicators.
public struct ViewCubeView: View {
    public let camera: OrbitCamera
    public var size: CGFloat
    public var onSelectPreset: ((CameraPreset) -> Void)?

    @State private var hoveredFace: CameraPreset? = nil
    @State private var isHoveringIso: Bool = false
    @State private var lastDragLocation: CGPoint? = nil
    @State private var totalDragDistance: CGFloat = 0

    public init(
        camera: OrbitCamera,
        size: CGFloat = 78,
        onSelectPreset: ((CameraPreset) -> Void)? = nil
    ) {
        self.camera = camera
        self.size = size
        self.onSelectPreset = onSelectPreset
    }

    public var body: some View {
        // Observe live quaternion & revision from OrbitCamera
        let orientation = camera.orientation
        let _ = camera.revision

        ZStack(alignment: .topTrailing) {
            // Frosted charcoal glass backing matching BOMCAD dark design system
            RoundedRectangle(cornerRadius: 12, style: .continuous)
                .fill(Color(red: 0.102, green: 0.129, blue: 0.149).opacity(0.76))
                .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12, style: .continuous))
                .overlay(
                    RoundedRectangle(cornerRadius: 12, style: .continuous)
                        .strokeBorder(Color.white.opacity(0.10), lineWidth: 1)
                )
                .shadow(color: Color.black.opacity(0.32), radius: 10, x: 0, y: 4)

            // 3D-projected cube & XYZ axis triad
            Canvas { context, canvasSize in
                drawViewCube(
                    context: &context,
                    canvasSize: canvasSize,
                    orientation: orientation,
                    hoveredFace: hoveredFace
                )
            }
            .frame(width: size, height: size)
            .contentShape(Rectangle())
            .onContinuousHover { phase in
                switch phase {
                case .active(let pt):
                    hoveredFace = hitTestFace(
                        at: pt,
                        canvasSize: CGSize(width: size, height: size),
                        orientation: orientation
                    )
                case .ended:
                    hoveredFace = nil
                }
            }
            .gesture(
                DragGesture(minimumDistance: 0)
                    .onChanged { value in
                        if let prev = lastDragLocation {
                            let dx = Float(value.location.x - prev.x)
                            let dy = Float(value.location.y - prev.y)
                            totalDragDistance += hypot(value.location.x - prev.x, value.location.y - prev.y)
                            if totalDragDistance >= 3.5 {
                                camera.orbit(deltaX: dx, deltaY: dy, sensitivity: 0.015)
                            }
                        } else {
                            totalDragDistance = 0
                        }
                        lastDragLocation = value.location
                    }
                    .onEnded { value in
                        defer {
                            lastDragLocation = nil
                            totalDragDistance = 0
                        }
                        if totalDragDistance < 4.0 {
                            if let face = hitTestFace(
                                at: value.location,
                                canvasSize: CGSize(width: size, height: size),
                                orientation: orientation
                            ) {
                                triggerPreset(face)
                            }
                        }
                    }
            )
            .simultaneousGesture(
                TapGesture(count: 2).onEnded {
                    triggerPreset(.iso)
                }
            )

            // Compact top-right Iso home button
            Button {
                triggerPreset(.iso)
            } label: {
                Image(systemName: "cube")
                    .font(.system(size: 9.5, weight: .semibold))
                    .foregroundStyle(
                        isHoveringIso
                            ? Color(red: 0.114, green: 0.055, blue: 0.020)
                            : Color(red: 0.85, green: 0.89, blue: 0.91)
                    )
                    .frame(width: 18, height: 18)
                    .background(
                        Circle()
                            .fill(
                                isHoveringIso
                                    ? Color(red: 1.0, green: 0.478, blue: 0.235)
                                    : Color.white.opacity(0.08)
                            )
                    )
            }
            .buttonStyle(.plain)
            .onHover { hovering in
                isHoveringIso = hovering
            }
            .padding(4)
            .help("Reset to Isometric View (az -45°, el 35.3°)")
            .accessibilityLabel("Isometric view")
        }
        .frame(width: size, height: size)
        .accessibilityElement(children: .contain)
        .accessibilityLabel("3D ViewCube")
    }

    private func triggerPreset(_ preset: CameraPreset) {
        camera.snap(to: preset, animated: true)
        onSelectPreset?(preset)
    }

    // MARK: - 3D Cube Geometry & Projection

    private struct CubeFaceSpec {
        let preset: CameraPreset
        let label: String
        let normal: SIMD3<Float>
        let vertices: [SIMD3<Float>]
    }

    private struct ProjectedFace {
        let spec: CubeFaceSpec
        let points: [CGPoint]
        let center2D: CGPoint
        let depth: Float
        let normalCam: SIMD3<Float>
    }

    private struct AxisSpec {
        let label: String
        let dir: SIMD3<Float>
        let color: Color
    }

    private static let cubeFaces: [CubeFaceSpec] = [
        CubeFaceSpec(
            preset: .top,
            label: "TOP",
            normal: SIMD3<Float>(0, 0, 1),
            vertices: [
                SIMD3<Float>(-1, -1, 1), SIMD3<Float>(1, -1, 1),
                SIMD3<Float>(1, 1, 1), SIMD3<Float>(-1, 1, 1)
            ]
        ),
        CubeFaceSpec(
            preset: .bottom,
            label: "BTM",
            normal: SIMD3<Float>(0, 0, -1),
            vertices: [
                SIMD3<Float>(-1, 1, -1), SIMD3<Float>(1, 1, -1),
                SIMD3<Float>(1, -1, -1), SIMD3<Float>(-1, -1, -1)
            ]
        ),
        CubeFaceSpec(
            preset: .front,
            label: "FRT",
            normal: SIMD3<Float>(0, -1, 0),
            vertices: [
                SIMD3<Float>(-1, -1, -1), SIMD3<Float>(1, -1, -1),
                SIMD3<Float>(1, -1, 1), SIMD3<Float>(-1, -1, 1)
            ]
        ),
        CubeFaceSpec(
            preset: .back,
            label: "BCK",
            normal: SIMD3<Float>(0, 1, 0),
            vertices: [
                SIMD3<Float>(1, 1, -1), SIMD3<Float>(-1, 1, -1),
                SIMD3<Float>(-1, 1, 1), SIMD3<Float>(1, 1, 1)
            ]
        ),
        CubeFaceSpec(
            preset: .right,
            label: "RGT",
            normal: SIMD3<Float>(1, 0, 0),
            vertices: [
                SIMD3<Float>(1, -1, -1), SIMD3<Float>(1, 1, -1),
                SIMD3<Float>(1, 1, 1), SIMD3<Float>(1, -1, 1)
            ]
        ),
        CubeFaceSpec(
            preset: .left,
            label: "LFT",
            normal: SIMD3<Float>(-1, 0, 0),
            vertices: [
                SIMD3<Float>(-1, 1, -1), SIMD3<Float>(-1, -1, -1),
                SIMD3<Float>(-1, -1, 1), SIMD3<Float>(-1, 1, 1)
            ]
        )
    ]

    private static let triadAxes: [AxisSpec] = [
        AxisSpec(label: "X", dir: SIMD3<Float>(1, 0, 0), color: Color(red: 0.910, green: 0.365, blue: 0.365)),
        AxisSpec(label: "Y", dir: SIMD3<Float>(0, 1, 0), color: Color(red: 0.322, green: 0.769, blue: 0.486)),
        AxisSpec(label: "Z", dir: SIMD3<Float>(0, 0, 1), color: Color(red: 0.329, green: 0.608, blue: 0.961))
    ]

    private func projectPoint(
        _ world: SIMD3<Float>,
        invOrientation: simd_quatf,
        center: CGPoint,
        radius: CGFloat
    ) -> (point: CGPoint, depth: Float) {
        let cam = invOrientation.act(world)
        let eyeDist: Float = 5.4
        let persp = eyeDist / max(eyeDist - cam.z, 1.0)
        let x = center.x + CGFloat(cam.x * persp) * radius
        let y = center.y - CGFloat(cam.y * persp) * radius
        return (CGPoint(x: x, y: y), cam.z)
    }

    private func projectedVisibleFaces(
        canvasSize: CGSize,
        orientation: simd_quatf
    ) -> [ProjectedFace] {
        let invQ = orientation.inverse
        let center = CGPoint(x: canvasSize.width * 0.50, y: canvasSize.height * 0.52)
        let radius = min(canvasSize.width, canvasSize.height) * 0.215
        let eyePos = SIMD3<Float>(0, 0, 5.4)

        var visible: [ProjectedFace] = []
        visible.reserveCapacity(6)

        for spec in Self.cubeFaces {
            let nCam = invQ.act(spec.normal)
            let cCam = invQ.act(spec.normal)
            let viewDir = simd_normalize(eyePos - cCam)
            guard simd_dot(nCam, viewDir) > 0.04 else { continue }

            let pts = spec.vertices.map { projectPoint($0, invOrientation: invQ, center: center, radius: radius).point }
            let centerProj = projectPoint(spec.normal, invOrientation: invQ, center: center, radius: radius)
            visible.append(ProjectedFace(
                spec: spec,
                points: pts,
                center2D: centerProj.point,
                depth: centerProj.depth,
                normalCam: nCam
            ))
        }

        // Painter's algorithm: back-to-front
        visible.sort { $0.depth < $1.depth }
        return visible
    }

    private func drawViewCube(
        context: inout GraphicsContext,
        canvasSize: CGSize,
        orientation: simd_quatf,
        hoveredFace: CameraPreset?
    ) {
        let invQ = orientation.inverse
        let center = CGPoint(x: canvasSize.width * 0.50, y: canvasSize.height * 0.52)
        let radius = min(canvasSize.width, canvasSize.height) * 0.215
        let faces = projectedVisibleFaces(canvasSize: canvasSize, orientation: orientation)

        // Triad anchored at (-1.18, -1.18, -1.18) along the cube's lower-left-front corner
        let triadOriginWorld = SIMD3<Float>(-1.18, -1.18, -1.18)
        let triadOrigin = projectPoint(triadOriginWorld, invOrientation: invQ, center: center, radius: radius)
        let armLen: Float = 1.65

        struct TriadArm {
            let axis: AxisSpec
            let endPoint: CGPoint
            let labelPoint: CGPoint
            let midDepth: Float
        }

        let arms: [TriadArm] = Self.triadAxes.map { axis in
            let endWorld = triadOriginWorld + axis.dir * armLen
            let lblWorld = triadOriginWorld + axis.dir * (armLen + 0.42)
            let endP = projectPoint(endWorld, invOrientation: invQ, center: center, radius: radius)
            let lblP = projectPoint(lblWorld, invOrientation: invQ, center: center, radius: radius)
            return TriadArm(
                axis: axis,
                endPoint: endP.point,
                labelPoint: lblP.point,
                midDepth: 0.5 * (triadOrigin.depth + endP.depth)
            )
        }

        // Draw arms behind the cube first
        for arm in arms.filter({ $0.midDepth < 0 }).sorted(by: { $0.midDepth < $1.midDepth }) {
            drawTriadArm(context: &context, origin: triadOrigin.point, end: arm.endPoint, labelAt: arm.labelPoint, axis: arm.axis, dimmed: true)
        }

        // Draw depth-sorted cube faces
        let keyLight = simd_normalize(SIMD3<Float>(0.35, 0.55, 0.80))
        for face in faces {
            var path = Path()
            if let first = face.points.first {
                path.move(to: first)
                for p in face.points.dropFirst() {
                    path.addLine(to: p)
                }
                path.closeSubpath()
            }

            let isHovered = (hoveredFace == face.spec.preset)
            let facing = max(0.0, simd_dot(face.normalCam, keyLight))

            let fillColor: Color
            if isHovered {
                // Warm engineering orange accent #ff7a3c
                fillColor = Color(red: 1.0, green: 0.478, blue: 0.235)
            } else {
                // Elevated charcoal-slate studio shading
                let baseR = 0.145 + Double(facing) * 0.115
                let baseG = 0.180 + Double(facing) * 0.130
                let baseB = 0.210 + Double(facing) * 0.140
                fillColor = Color(red: baseR, green: baseG, blue: baseB)
            }

            context.fill(path, with: .color(fillColor))
            context.stroke(
                path,
                with: .color(isHovered ? Color.white.opacity(0.65) : Color.white.opacity(0.18)),
                lineWidth: isHovered ? 1.15 : 0.85
            )

            // Crisp face label when not heavily foreshortened
            if face.normalCam.z > 0.22 {
                let labelColor = isHovered
                    ? Color(red: 0.114, green: 0.055, blue: 0.020) // Deep ink #1d0e05
                    : Color(red: 0.914, green: 0.933, blue: 0.941).opacity(Double(min(1.0, (face.normalCam.z - 0.18) * 2.2)))

                let fontSize = max(7.0, size * 0.105)
                let text = Text(face.spec.label)
                    .font(.system(size: fontSize, weight: .bold, design: .monospaced))
                    .foregroundStyle(labelColor)
                context.draw(text, at: face.center2D, anchor: .center)
            }
        }

        // Draw arms in front of the cube
        for arm in arms.filter({ $0.midDepth >= 0 }).sorted(by: { $0.midDepth < $1.midDepth }) {
            drawTriadArm(context: &context, origin: triadOrigin.point, end: arm.endPoint, labelAt: arm.labelPoint, axis: arm.axis, dimmed: false)
        }
    }

    private func drawTriadArm(
        context: inout GraphicsContext,
        origin: CGPoint,
        end: CGPoint,
        labelAt: CGPoint,
        axis: AxisSpec,
        dimmed: Bool
    ) {
        let opacity = dimmed ? 0.55 : 0.95
        var line = Path()
        line.move(to: origin)
        line.addLine(to: end)
        context.stroke(
            line,
            with: .color(axis.color.opacity(opacity)),
            style: StrokeStyle(lineWidth: dimmed ? 1.1 : 1.45, lineCap: .round)
        )

        let dotRect = CGRect(x: end.x - 1.5, y: end.y - 1.5, width: 3, height: 3)
        context.fill(Path(ellipseIn: dotRect), with: .color(axis.color.opacity(opacity)))

        let label = Text(axis.label)
            .font(.system(size: max(7.0, size * 0.095), weight: .bold, design: .monospaced))
            .foregroundStyle(axis.color.opacity(opacity))
        context.draw(label, at: labelAt, anchor: .center)
    }

    // MARK: - 2D Polygon Hit Testing (Front-to-Back)

    private func hitTestFace(
        at point: CGPoint,
        canvasSize: CGSize,
        orientation: simd_quatf
    ) -> CameraPreset? {
        let faces = projectedVisibleFaces(canvasSize: canvasSize, orientation: orientation)
        // Test frontmost faces first
        for face in faces.reversed() {
            if Self.pointInPolygon(point, polygon: face.points) {
                return face.spec.preset
            }
        }
        return nil
    }

    private static func pointInPolygon(_ p: CGPoint, polygon: [CGPoint]) -> Bool {
        guard polygon.count >= 3 else { return false }
        var inside = false
        var j = polygon.count - 1
        for i in 0..<polygon.count {
            let pi = polygon[i]
            let pj = polygon[j]
            let intersects = ((pi.y > p.y) != (pj.y > p.y))
                && (p.x < (pj.x - pi.x) * (p.y - pi.y) / ((pj.y - pi.y) == 0 ? 1e-6 : (pj.y - pi.y)) + pi.x)
            if intersects { inside.toggle() }
            j = i
        }
        return inside
    }
}
