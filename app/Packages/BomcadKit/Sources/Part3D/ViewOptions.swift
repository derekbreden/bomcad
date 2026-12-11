import Engine
import Stage
import simd

/// An axis a section can cut across.
enum SectionAxis: String, CaseIterable, Identifiable {
    case x, y, z
    var id: String { rawValue }
    var title: String { rawValue.uppercased() }

    var normal: SIMD3<Double> {
        switch self {
        case .x: SIMD3(1, 0, 0)
        case .y: SIMD3(0, 1, 0)
        case .z: SIMD3(0, 0, 1)
        }
    }

    /// The normal of a cut across this axis pointing to the side removed: the side the camera
    /// looks from, so the cut faces the person.
    func facing(_ camera: StageCamera?) -> SIMD3<Double> {
        guard let camera, simd_dot(normal, camera.direction) < 0 else { return normal }
        return -normal
    }
}

/// A section as the view's `section` option holds it.
struct SectionPlane: Equatable {
    var at: SIMD3<Double>
    var normal: SIMD3<Double>

    init(at: SIMD3<Double>, normal: SIMD3<Double>) {
        self.at = at
        self.normal = normal
    }

    init?(_ value: JSONValue?) {
        switch value {
        case .string(let text):
            let halves = text.split(separator: ":")
            guard halves.count == 2 else { return nil }
            let numbers = halves.map { $0.split(separator: ",").compactMap { Double($0) } }
            guard numbers[0].count == 3, numbers[1].count == 3 else { return nil }
            at = SIMD3(numbers[0][0], numbers[0][1], numbers[0][2])
            normal = SIMD3(numbers[1][0], numbers[1][1], numbers[1][2])
        case .object(let object):
            guard let a = object["at"]?.array?.compactMap(\.number), a.count == 3,
                let n = object["normal"]?.array?.compactMap(\.number), n.count == 3
            else { return nil }
            at = SIMD3(a[0], a[1], a[2])
            normal = SIMD3(n[0], n[1], n[2])
        default:
            return nil
        }
    }

    /// As a view object carries it: `{"at": [x, y, z], "normal": [x, y, z]}`.
    var value: JSONValue {
        func round(_ v: Double, _ places: Int) -> JSONValue { .number(Double(linkNumber(v, places: places)) ?? v) }
        return .object([
            "at": .array([at.x, at.y, at.z].map { round($0, 3) }),
            "normal": .array([normal.x, normal.y, normal.z].map { round($0, 4) }),
        ])
    }

    /// The axis the plane cuts across, when it is square to one.
    var axis: SectionAxis? {
        let n = simd_normalize(normal)
        return SectionAxis.allCases.first { abs(abs(simd_dot(n, $0.normal)) - 1) < 1e-6 }
    }
}

/// A number as a link writes it: at most `places` decimals, no trailing zeros.
func linkNumber(_ value: Double, places: Int) -> String {
    let scale = pow(10, Double(places))
    var rounded = (value * scale).rounded() / scale
    if rounded == 0 { rounded = 0 }
    var text = String(format: "%.\(places)f", rounded)
    if text.contains(".") {
        while text.hasSuffix("0") { text.removeLast() }
        if text.hasSuffix(".") { text.removeLast() }
    }
    return text
}

/// The tab's view options that the 3D tools read and change. A change starts from the stage as
/// it stands, so the camera and the selection stay, and goes into the tab without a step back.
@MainActor
struct ViewOptions {
    let tab: TabModel
    let model: StageModel

    private var current: [String: JSONValue] { tab.current.options }

    func change(_ edit: (inout [String: JSONValue]) -> Void) {
        var options = model.standing(over: current)
        edit(&options)
        tab.update(options: options)
    }

    private func list(_ key: String) -> [String] {
        switch current[key] {
        case .string(let text): text.split(separator: ",").map(String.init)
        case .array(let values): values.compactMap(\.string)
        default: []
        }
    }

    var xray: Bool { list("xray").contains("*") }
    func setXray(_ on: Bool) { change { $0["xray"] = on ? .array([.string("*")]) : nil } }

    var edges: Bool {
        switch current["edges"] {
        case .bool(let on): on
        case .number(let n): n != 0
        case .string(let text): text != "0"
        default: true
        }
    }
    func setEdges(_ on: Bool) { change { $0["edges"] = on ? nil : .bool(false) } }

    /// Rulers are the view's `rulers` option, `true` while shown.
    var rulers: Bool {
        switch current["rulers"] {
        case .bool(let on): on
        case .number(let n): n != 0
        case .string(let text): text == "1" || text == "true"
        default: false
        }
    }
    func setRulers(_ on: Bool) { change { $0["rulers"] = on ? .bool(true) : nil } }

    var hidden: [String] { list("hide") }
    var isolated: [String] { list("only") }
    var anythingHidden: Bool { !hidden.isEmpty || !isolated.isEmpty }

    func hide(_ solid: String) {
        change { options in
            var names = (options["hide"]?.array?.compactMap(\.string)) ?? []
            if !names.contains(solid) { names.append(solid) }
            options["hide"] = .array(names.map(JSONValue.string))
            Self.dropSelection(&options)
        }
    }

    func isolate(_ solid: String) {
        change { $0["only"] = .array([.string(solid)]) }
    }

    func showAll() {
        change {
            $0["hide"] = nil
            $0["only"] = nil
        }
    }

    private static func dropSelection(_ options: inout [String: JSONValue]) {
        options["pick"] = nil
        options["select"] = nil
    }

    var section: SectionPlane? { SectionPlane(current["section"]) }

    /// Turns the section on through the middle of what is shown, across `axis`, or off.
    func setSection(_ on: Bool, axis: SectionAxis = .y) {
        guard on else {
            change { $0["section"] = nil }
            return
        }
        let middle = model.camera?.box.map { ($0.min + $0.max) / 2 } ?? .zero
        change { $0["section"] = SectionPlane(at: middle, normal: axis.facing(model.camera)).value }
    }

    /// The section across another axis, through the same point.
    func setSectionAxis(_ axis: SectionAxis) {
        guard let plane = livePlane else { return }
        change { $0["section"] = SectionPlane(at: plane.at, normal: axis.facing(model.camera)).value }
    }

    func flipSection() {
        guard let plane = livePlane else { return }
        change { $0["section"] = SectionPlane(at: plane.at, normal: -plane.normal).value }
    }

    /// The section where the stage has it now: a drag of the handle moves it before the tab hears.
    private var livePlane: SectionPlane? {
        if let live = model.camera?.section { return SectionPlane(at: live.at, normal: live.normal) }
        return section
    }
}
