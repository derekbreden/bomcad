import CoreGraphics
import Foundation
import simd

/// The camera a stage's last frame was drawn through, with the box of what is shown and the
/// section: what marks drawn over the stage (rulers, the section's handle, the view cube) are
/// placed by.
/// A pick line's label and words, pinned beside the geometry it locates.
public struct PickTag: Equatable, Sendable {
    public let label: String
    public let words: String?
    /// Where the tag is pinned, in millimetres.
    public let at: SIMD3<Double>

    /// What the tag says: the label, then the words.
    public var text: String { [label, words].compactMap { $0 }.joined(separator: " · ") }
}

public struct StageCamera: Equatable, Sendable {
    /// World millimetres to clip space.
    public let viewProjection: simd_double4x4
    /// The frame's size in pixels.
    public let width: Double
    public let height: Double
    /// From the target toward the camera, and the frame's up, as unit vectors.
    public let direction: SIMD3<Double>
    public let up: SIMD3<Double>
    public let orthographic: Bool
    /// The box of the solids shown, in millimetres; `nil` while nothing is.
    public let box: (min: SIMD3<Double>, max: SIMD3<Double>)?
    /// The section's point and normal, when there is a section.
    public let section: (at: SIMD3<Double>, normal: SIMD3<Double>)?
    /// The view's picks that carry a label or words, each where it is pinned.
    public let tags: [PickTag]

    public static func == (a: StageCamera, b: StageCamera) -> Bool {
        a.viewProjection == b.viewProjection && a.width == b.width && a.height == b.height
            && a.box?.min == b.box?.min && a.box?.max == b.box?.max
            && a.section?.at == b.section?.at && a.section?.normal == b.section?.normal && a.tags == b.tags
    }

    /// Reads the reply to `{"do": "camera"}`.
    init?(json data: Data) {
        guard let object = try? JSONSerialization.jsonObject(with: data) as? [String: Any],
            object["ok"] as? Bool == true, let result = object["result"] as? [String: Any],
            let m = result["view_proj"] as? [Double], m.count == 16,
            let width = result["width"] as? Double, let height = result["height"] as? Double,
            let direction = Self.vector(result["dir"]), let up = Self.vector(result["up"])
        else { return nil }
        viewProjection = simd_double4x4(columns: (
            SIMD4(m[0], m[1], m[2], m[3]), SIMD4(m[4], m[5], m[6], m[7]),
            SIMD4(m[8], m[9], m[10], m[11]), SIMD4(m[12], m[13], m[14], m[15])))
        self.width = width
        self.height = height
        self.direction = direction
        self.up = up
        orthographic = result["ortho"] as? Bool ?? false
        if let box = result["box"] as? [String: Any], let lo = Self.vector(box["min"]), let hi = Self.vector(box["max"]) {
            self.box = (lo, hi)
        } else {
            box = nil
        }
        if let section = result["section"] as? [String: Any], let at = Self.vector(section["at"]),
            let normal = Self.vector(section["normal"])
        {
            self.section = (at, normal)
        } else {
            section = nil
        }
        tags = (result["picks"] as? [[String: Any]] ?? []).compactMap { tag in
            guard let label = tag["label"] as? String, let at = Self.vector(tag["at"]) else { return nil }
            return PickTag(label: label, words: tag["words"] as? String, at: at)
        }
    }

    private static func vector(_ value: Any?) -> SIMD3<Double>? {
        guard let v = value as? [Double], v.count == 3 else { return nil }
        return SIMD3(v[0], v[1], v[2])
    }

    /// Where a world point falls in a frame of `size` (any unit), from its top-left corner;
    /// `nil` behind the camera.
    public func project(_ point: SIMD3<Double>, in size: CGSize) -> CGPoint? {
        let clip = viewProjection * SIMD4(point, 1)
        guard clip.w > 1e-9 else { return nil }
        let x = clip.x / clip.w, y = clip.y / clip.w
        return CGPoint(x: (x * 0.5 + 0.5) * size.width, y: (0.5 - y * 0.5) * size.height)
    }

    /// The camera's right, in the frame.
    public var right: SIMD3<Double> { simd_normalize(simd_cross(up, direction)) }
}
