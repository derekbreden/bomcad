import Design
import Stage
import SwiftUI
import simd

/// Marks drawn over the model and moving with it: the rulers, the section's handle, and the
/// tags of the view's picks. Laid over exactly the area the stage draws in.
struct StageMarks: View {
    let model: StageModel
    let options: ViewOptions

    var body: some View {
        GeometryReader { proxy in
            if let camera = model.camera {
                ZStack {
                    if options.rulers, let box = camera.box {
                        Rulers(camera: camera, box: box, size: proxy.size)
                            .allowsHitTesting(false)
                    }
                    if let section = camera.section, options.section != nil {
                        SectionHandle(model: model, camera: camera, section: section, size: proxy.size)
                    }
                    ForEach(Array(camera.tags.enumerated()), id: \.offset) { _, tag in
                        if let at = camera.project(tag.at, in: proxy.size) {
                            PickTagView(tag: tag)
                                .position(x: at.x, y: at.y)
                                .allowsHitTesting(false)
                        }
                    }
                }
            }
        }
    }
}

/// The overall length, width and height of what is shown, along the edges of its box nearest
/// the camera, in millimetres.
private struct Rulers: View {
    let camera: StageCamera
    let box: (min: SIMD3<Double>, max: SIMD3<Double>)
    let size: CGSize

    private struct Ruler: Identifiable {
        let id: String
        let from: CGPoint
        let to: CGPoint
        let length: Double
    }

    private var rulers: [Ruler] {
        let (lo, hi) = box
        let d = camera.direction
        // The edges along X and Y run on the floor, on the sides that face the camera; the one
        // along Z stands at the corner the other two leave free, on the side facing the camera.
        let y = d.y < 0 ? lo.y : hi.y
        let x = d.x > 0 ? hi.x : lo.x
        let zx = d.x > 0 ? lo.x : hi.x
        let z = d.z >= 0 ? lo.z : hi.z
        let edges: [(String, SIMD3<Double>, SIMD3<Double>)] = [
            ("x", SIMD3(lo.x, y, z), SIMD3(hi.x, y, z)),
            ("y", SIMD3(x, lo.y, z), SIMD3(x, hi.y, z)),
            ("z", SIMD3(zx, y, lo.z), SIMD3(zx, y, hi.z)),
        ]
        return edges.compactMap { id, a, b in
            guard let p = camera.project(a, in: size), let q = camera.project(b, in: size),
                hypot(q.x - p.x, q.y - p.y) > 24
            else { return nil }
            return Ruler(id: id, from: p, to: q, length: simd_distance(a, b))
        }
    }

    var body: some View {
        let rulers = self.rulers
        ZStack {
            Canvas { context, _ in
                for ruler in rulers {
                    var path = Path()
                    path.move(to: ruler.from)
                    path.addLine(to: ruler.to)
                    let dx = ruler.to.x - ruler.from.x, dy = ruler.to.y - ruler.from.y
                    let length = max(hypot(dx, dy), 1)
                    let tick = CGPoint(x: -dy / length * 5, y: dx / length * 5)
                    for end in [ruler.from, ruler.to] {
                        path.move(to: CGPoint(x: end.x - tick.x, y: end.y - tick.y))
                        path.addLine(to: CGPoint(x: end.x + tick.x, y: end.y + tick.y))
                    }
                    context.stroke(path, with: .color(Palette.stageInk), lineWidth: 1.5)
                }
            }
            ForEach(rulers) { ruler in
                Text(millimetres(ruler.length))
                    .font(.caption.monospacedDigit())
                    .padding(.horizontal, Spacing.s)
                    .padding(.vertical, Spacing.xxs)
                    .background(.regularMaterial, in: .capsule)
                    .fixedSize()
                    .position(x: (ruler.from.x + ruler.to.x) / 2, y: (ruler.from.y + ruler.to.y) / 2)
                    .accessibilityLabel("\(ruler.id.uppercased()) \(millimetres(ruler.length))")
            }
        }
        .accessibilityElement(children: .contain)
        .accessibilityLabel("Rulers")
    }
}

/// Millimetres as the rulers write them: one decimal under a metre, none above.
func millimetres(_ value: Double) -> String {
    let places = value >= 1000 ? 0 : 1
    return "\(linkNumber(value, places: places)) mm"
}

/// A knob on the section's plane: drag it to move the plane along its normal.
private struct SectionHandle: View {
    let model: StageModel
    let camera: StageCamera
    let section: (at: SIMD3<Double>, normal: SIMD3<Double>)
    let size: CGSize
    @State private var last: CGSize = .zero

    var body: some View {
        if let at = camera.project(section.at, in: size) {
            let reach = camera.box.map { simd_distance($0.min, $0.max) * 0.12 } ?? 10
            let tip = camera.project(section.at + simd_normalize(section.normal) * reach, in: size)
            ZStack {
                if let tip {
                    Path { path in
                        path.move(to: at)
                        path.addLine(to: tip)
                    }
                    .stroke(Palette.stageInk, style: StrokeStyle(lineWidth: 2, lineCap: .round, dash: [4, 4]))
                    .allowsHitTesting(false)
                }
                Image(systemName: "arrow.up.and.down")
                    .font(.callout.weight(.semibold))
                    .rotationEffect(tip.map { .radians(atan2($0.x - at.x, -($0.y - at.y))) } ?? .zero)
                    .frame(width: 32, height: 32)
                    .glassEffect(.regular.interactive(), in: .circle)
                    .contentShape(.circle)
                    .position(at)
                    .gesture(
                        DragGesture(minimumDistance: 0)
                            .onChanged { value in
                                let step = CGSize(width: value.translation.width - last.width, height: value.translation.height - last.height)
                                last = value.translation
                                let pixels = camera.width / max(size.width, 1)
                                Task { _ = try? await model.command(["do": "section.drag", "dx_px": step.width * pixels, "dy_px": step.height * pixels]) }
                            }
                            .onEnded { _ in last = .zero }
                    )
                    .help("Drag to move the section")
                    .accessibilityLabel("Section handle")
                    .accessibilityHint("Drag to move the section along its normal")
            }
        }
    }
}

/// A pick's tag as the Fit view tags its tightest point: a ring on the spot, and beside it a
/// dark plate with the pick's label and words.
struct PickTagView: View {
    let tag: PickTag

    var body: some View {
        Circle()
            .strokeBorder(.white, lineWidth: 2)
            .background(Circle().fill(Palette.selection.color))
            .frame(width: 14, height: 14)
            .overlay(alignment: .bottomLeading) {
                Text(tag.text)
                    .font(.callout.weight(.semibold))
                    .foregroundStyle(.white)
                    .lineLimit(1)
                    .fixedSize()
                    .padding(.horizontal, Spacing.s)
                    .padding(.vertical, Spacing.xxs + 1)
                    .background(Color(red: 0x1d / 255, green: 0x21 / 255, blue: 0x26 / 255).opacity(0.88), in: .rect(cornerRadius: 5))
                    .alignmentGuide(.leading) { _ in -18 }
                    .alignmentGuide(.bottom) { d in d.height + 6 }
            }
            .accessibilityElement(children: .ignore)
            .accessibilityLabel(tag.text)
    }
}
