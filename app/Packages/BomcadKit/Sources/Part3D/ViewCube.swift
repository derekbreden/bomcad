import AppKit
import Design
import Stage
import SwiftUI
import simd

/// Top trailing: a cube that turns with the camera. A click on a face, an edge or a corner
/// looks from there; a double-click goes home.
struct ViewCube: View {
    let model: StageModel
    @State private var hovered: SIMD3<Int>?

    private static let side: CGFloat = 76
    /// How far in from a face's rim the face itself starts, as a fraction of the side.
    private static let rim = 0.22

    private struct Face {
        let normal: SIMD3<Int>
        let title: String
    }

    private static let faces = [
        Face(normal: SIMD3(0, -1, 0), title: "Front"), Face(normal: SIMD3(0, 1, 0), title: "Back"),
        Face(normal: SIMD3(1, 0, 0), title: "Right"), Face(normal: SIMD3(-1, 0, 0), title: "Left"),
        Face(normal: SIMD3(0, 0, 1), title: "Top"), Face(normal: SIMD3(0, 0, -1), title: "Bottom"),
    ]

    /// One clickable patch of a face: its corners on the cube (each coordinate -1 to 1) and the
    /// direction a click looks from.
    private struct Patch: Identifiable {
        let id: String
        let corners: [SIMD3<Double>]
        let look: SIMD3<Int>
        let depth: Double
    }

    var body: some View {
        let camera = model.camera
        ZStack {
            if let camera {
                cube(camera)
            }
        }
        .frame(width: Self.side * 1.5, height: Self.side * 1.5)
        .accessibilityElement(children: .ignore)
        .accessibilityLabel("View cube")
        .accessibilityHint("Choose a side to look from")
        .accessibilityActions {
            ForEach(Self.faces, id: \.title) { face in
                Button("Look from \(face.title.lowercased())") { look(face.normal) }
            }
            Button("Home") { home() }
        }
    }

    @ViewBuilder
    private func cube(_ camera: StageCamera) -> some View {
        let patches = self.patches(camera)
        let center = CGPoint(x: Self.side * 0.75, y: Self.side * 0.75)
        let scale = Double(Self.side) / 2 / sqrt(3) * 1.45
        let right = camera.right, up = camera.up
        let screen = { (p: SIMD3<Double>) -> CGPoint in
            CGPoint(x: center.x + simd_dot(p, right) * scale, y: center.y - simd_dot(p, up) * scale)
        }
        let faces = Self.faces.filter { simd_dot(vector($0.normal), camera.direction) > 1e-3 }
        ZStack {
            ForEach(faces, id: \.title) { face in
                let n = vector(face.normal)
                let shape = PolygonShape(points: Self.corners(of: face.normal).map(screen))
                shape
                    .fill(Color(nsColor: .windowBackgroundColor))
                    .overlay { shape.fill(.black.opacity((1 - simd_dot(n, camera.direction)) * 0.22)) }
                    .overlay { shape.stroke(Color(nsColor: .separatorColor), lineWidth: 1) }
            }
            ForEach(patches) { patch in
                let shape = PolygonShape(points: patch.corners.map(screen))
                shape
                    .fill(hovered == patch.look ? AnyShapeStyle(.tint.opacity(0.6)) : AnyShapeStyle(.clear))
                    .contentShape(shape)
                    .onHover { inside in
                        if inside { hovered = patch.look } else if hovered == patch.look { hovered = nil }
                    }
                    .onTapGesture {
                        if (NSApp.currentEvent?.clickCount ?? 1) >= 2 { home() } else { look(patch.look) }
                    }
            }
            ForEach(faces.filter { simd_dot(vector($0.normal), camera.direction) > 0.15 }, id: \.title) { face in
                let n = vector(face.normal)
                Text(face.title)
                    .font(.system(size: 10, weight: .semibold))
                    .foregroundStyle(.secondary)
                    .scaleEffect(x: max(0.35, simd_dot(n, camera.direction)), y: 1)
                    .position(screen(n))
                    .allowsHitTesting(false)
            }
        }
        .shadow(color: .black.opacity(0.18), radius: 3, y: 1)
        // The studio is the same in light and dark, and so is the cube standing in it.
        .environment(\.colorScheme, .light)
        .help(hovered.map(Self.name) ?? "Double-click to go home")
    }

    /// A face's four corners, in order around it.
    private static func corners(of normal: SIMD3<Int>) -> [SIMD3<Double>] {
        let fixed = [0, 1, 2].first { normal[$0] != 0 }!
        let axes = [0, 1, 2].filter { $0 != fixed }
        return [(-1.0, -1.0), (1, -1), (1, 1), (-1, 1)].map { a, b in
            var p = SIMD3<Double>(repeating: 0)
            p[fixed] = Double(normal[fixed])
            p[axes[0]] = a
            p[axes[1]] = b
            return p
        }
    }

    private func vector(_ v: SIMD3<Int>) -> SIMD3<Double> { SIMD3(Double(v.x), Double(v.y), Double(v.z)) }

    /// The visible faces, each cut into a centre, four edge strips and four corners.
    private func patches(_ camera: StageCamera) -> [Patch] {
        var out: [Patch] = []
        let cuts = [-1, -1 + 2 * Self.rim, 1 - 2 * Self.rim, 1]
        for face in Self.faces {
            let n = vector(face.normal)
            let facing = simd_dot(n, camera.direction)
            guard facing > 1e-3 else { continue }
            // Two axes across the face.
            let axes: [Int] = [0, 1, 2].filter { face.normal[$0] == 0 }
            let fixed = [0, 1, 2].first { face.normal[$0] != 0 }!
            for i in 0..<3 {
                for j in 0..<3 {
                    func point(_ a: Double, _ b: Double) -> SIMD3<Double> {
                        var p = SIMD3<Double>(repeating: 0)
                        p[fixed] = n[fixed]
                        p[axes[0]] = a
                        p[axes[1]] = b
                        return p
                    }
                    let corners = [
                        point(cuts[i], cuts[j]), point(cuts[i + 1], cuts[j]),
                        point(cuts[i + 1], cuts[j + 1]), point(cuts[i], cuts[j + 1]),
                    ]
                    var look = face.normal
                    look[axes[0]] = i - 1
                    look[axes[1]] = j - 1
                    let middle = corners.reduce(SIMD3<Double>(repeating: 0), +) / 4
                    out.append(Patch(id: "\(face.title)\(i)\(j)", corners: corners, look: look, depth: simd_dot(middle, camera.direction)))
                }
            }
        }
        return out.sorted { $0.depth < $1.depth }
    }

    private static func name(_ look: SIMD3<Int>) -> String {
        let words = [
            look.z > 0 ? "top" : look.z < 0 ? "bottom" : nil,
            look.y < 0 ? "front" : look.y > 0 ? "back" : nil,
            look.x > 0 ? "right" : look.x < 0 ? "left" : nil,
        ].compactMap { $0 }
        return "Look from " + words.joined(separator: " ")
    }

    private func look(_ direction: SIMD3<Int>) {
        let dir = [direction.x, direction.y, direction.z].map(Double.init)
        Task { _ = try? await model.command(["do": "look", "dir": dir]) }
    }

    private func home() {
        Task {
            _ = try? await model.command(["do": "look", "view": "iso"])
            _ = try? await model.command(["do": "frame"])
        }
    }
}

/// A closed polygon through `points`.
private struct PolygonShape: Shape {
    let points: [CGPoint]

    func path(in rect: CGRect) -> Path {
        var path = Path()
        guard let first = points.first else { return path }
        path.move(to: first)
        for point in points.dropFirst() { path.addLine(to: point) }
        path.closeSubpath()
        return path
    }
}
