import AppKit
import CBomcad
import Engine
import QuartzCore
import SwiftUI

/// What a pick takes: a whole solid, one CAD face, or one edge.
public enum PickMode: String, Sendable, CaseIterable {
    case part, face, edge
}

/// What a click on the stage found.
public struct StagePick: Decodable, Hashable, Sendable {
    /// The solid under the pointer.
    public let solid: String
    /// The part the catalog says the solid is, when it knows.
    public let part: String?
    /// The world point clicked, in millimetres.
    public let point: [Double]
    /// Pick text, as `crates/pick/GRAMMAR.md` writes it: what Copy Pick puts on the pasteboard.
    public let pick: String
    /// The solid's name and what was picked of it, such as `motor · plane`.
    public let label: String
}

/// The engine's view behind a stage: freed with the last reference to it.
final class StageHandle: @unchecked Sendable {
    let pointer: OpaquePointer
    let id: UInt64

    init?(engine: Engine, layer: CAMetalLayer?) {
        let raw = layer.map { Unmanaged.passUnretained($0).toOpaque() }
        guard let pointer = bc_view_new(engine.handle, raw) else { return nil }
        self.pointer = pointer
        self.id = bc_view_id(pointer)
    }

    deinit { bc_view_free(pointer) }

    func text(_ reply: UnsafeMutablePointer<CChar>?) -> Data {
        guard let reply else { return Data() }
        defer { bc_free(reply) }
        return Data(bytes: reply, count: strlen(reply))
    }

    func show(_ request: [String: Any]) {
        guard let data = try? JSONSerialization.data(withJSONObject: request) else { return }
        String(decoding: data, as: UTF8.self).withCString { bc_view_show(pointer, $0) }
    }

    func state() -> Data { text(bc_view_state(pointer)) }

    func pick(x: Double, y: Double, mode: PickMode) -> Data {
        mode.rawValue.withCString { text(bc_view_pick(pointer, x, y, $0)) }
    }

    func command(_ json: String) -> Data { json.withCString { text(bc_view_command(pointer, $0)) } }

    func png(width: Int, height: Int) -> Data? {
        var length = 0
        guard let bytes = bc_view_png(pointer, UInt32(width), UInt32(height), &length) else { return nil }
        defer { bc_bytes_free(bytes, length) }
        return Data(bytes: bytes, count: length)
    }
}

/// How long each frame of a stage took, for a demo or a status line to read.
public final class FrameMeter: @unchecked Sendable {
    private let lock = NSLock()
    private var times: [Double] = []
    private var last: CFTimeInterval?
    private var frames = 0

    /// Records a frame drawn at `time` (seconds): the interval since the last one counts.
    func drew(at time: CFTimeInterval) {
        lock.withLock {
            if let last { times.append((time - last) * 1000) }
            last = time
            frames += 1
        }
    }

    /// Forgets every frame so far; the next frame starts a new run.
    public func reset() { lock.withLock { times.removeAll(); last = nil; frames = 0 } }

    /// Frames drawn since the last reset.
    public var count: Int { lock.withLock { frames } }

    /// The milliseconds between frames since the last reset: mean and worst.
    public var intervals: (mean: Double, worst: Double)? {
        lock.withLock {
            guard !times.isEmpty else { return nil }
            return (times.reduce(0, +) / Double(times.count), times.max() ?? 0)
        }
    }
}

/// One stage: what it shows, and what the person has done to it.
@MainActor
@Observable
public final class StageModel {
    public let engine: Engine
    public private(set) var isLoading = false
    public private(set) var failure: EngineError?
    /// What a click would pick under the pointer, as `motor · plane`; `nil` over empty space.
    public private(set) var hoverLabel: String?
    /// What is selected; `nil` when nothing is.
    public private(set) var selection: StagePick?
    /// What clicks and hovers pick.
    public var mode: PickMode = .part
    /// Every frame the stage draws, timed.
    public nonisolated let meter = FrameMeter()

    @ObservationIgnored var handle: StageHandle?
    /// The last show, to show again when the stage moves to a new layer.
    @ObservationIgnored private var shown: [String: Any]?
    @ObservationIgnored private var listening: Task<Void, Never>?
    @ObservationIgnored private var hovering: Task<Void, Never>?
    /// Called when the engine has something new to draw.
    @ObservationIgnored var onChange: (@Sendable () -> Void)?

    public init(engine: Engine) {
        self.engine = engine
        listening = Task { [weak self] in
            for await event in engine.events() {
                guard let self else { return }
                self.hear(event)
            }
        }
    }

    isolated deinit {
        listening?.cancel()
        hovering?.cancel()
    }

    /// The engine view: the one on the stage's layer, or one drawing off screen.
    private var view: StageHandle? {
        if handle == nil { handle = StageHandle(engine: engine, layer: nil) }
        return handle
    }

    /// Moves the stage onto `layer`, the camera and what is shown kept.
    func attach(_ layer: CAMetalLayer?) -> StageHandle? {
        let previous = handle
        guard let next = StageHandle(engine: engine, layer: layer) else { return nil }
        handle = next
        if var request = shown {
            if let previous, let state = try? JSONSerialization.jsonObject(with: previous.state()) as? [String: Any] {
                request["view"] = state
            }
            next.show(request)
        }
        return next
    }

    private func hear(_ event: EngineEvent) {
        guard let object = try? JSONSerialization.jsonObject(with: event.json) as? [String: Any],
            let id = (object["view"] as? NSNumber)?.uint64Value, id == handle?.id
        else { return }
        switch event.name {
        case "view.changed":
            onChange?()
        case "view.loaded":
            isLoading = false
            onChange?()
        case "view.failed":
            isLoading = false
            if let error = object["error"] as? [String: Any] {
                failure = EngineError(code: error["code"] as? String ?? "internal", message: error["message"] as? String ?? "The view could not be shown.")
            }
        default:
            break
        }
    }

    private func show(_ request: [String: Any]) {
        shown = request
        isLoading = true
        failure = nil
        selection = nil
        hoverLabel = nil
        view?.show(request)
        onChange?()
    }

    /// Shows a view of an open project.
    public func show(project: String, view: ViewSpec, keepCamera: Bool = false) {
        show(["project": project, "view": view.object.mapValues(\.any), "keep_camera": keepCamera])
    }

    /// Shows one file by itself.
    public func show(file: URL) {
        show(["file": file.path])
    }

    /// Tells the stage something: `{"do": "frame"}`, `{"do": "look", "view": "top"}`, and the
    /// rest `bomcad.h` lists. Throws what the engine said when it refused.
    @discardableResult
    public func command(_ command: [String: Any]) async throws -> JSONValue {
        guard let view, let data = try? JSONSerialization.data(withJSONObject: command) else {
            throw EngineError(code: "bad_request", message: "The command is not JSON.")
        }
        let text = String(decoding: data, as: UTF8.self)
        let reply = await Task.detached { view.command(text) }.value
        onChange?()
        struct Reply: Decodable {
            let ok: Bool
            let result: JSONValue?
            let error: EngineError?
        }
        let decoded = try JSONDecoder().decode(Reply.self, from: reply)
        if decoded.ok { return decoded.result ?? .null }
        throw decoded.error ?? EngineError(code: "internal", message: "The stage did not say why it refused.")
    }

    /// What is under a point of the stage, in pixels from its top-left corner.
    public func pick(at point: CGPoint, mode: PickMode) async -> StagePick? {
        guard let view else { return nil }
        let reply = await Task.detached { view.pick(x: point.x, y: point.y, mode: mode) }.value
        struct Hit: Decodable { let hit: Bool }
        guard (try? JSONDecoder().decode(Hit.self, from: reply))?.hit == true else { return nil }
        return try? JSONDecoder().decode(StagePick.self, from: reply)
    }

    /// The view as it stands: what Copy Link writes and a relaunch restores.
    public func state() -> ViewSpec {
        guard let view, var object = try? JSONDecoder().decode([String: JSONValue].self, from: view.state()) else {
            return ViewSpec(view: "3d")
        }
        if object["view"]?.string == nil { object["view"] = .string("3d") }
        if object["name"] == nil, let file = shown?["file"] as? String { object["name"] = .string(file) }
        let data = (try? JSONEncoder().encode(object)) ?? Data()
        return (try? JSONDecoder().decode(ViewSpec.self, from: data)) ?? ViewSpec(view: "3d")
    }

    /// The stage drawn off screen at `size` pixels, as PNG bytes.
    public func png(size: CGSize) async -> Data? {
        guard let view else { return nil }
        let (w, h) = (Int(size.width.rounded()), Int(size.height.rounded()))
        return await Task.detached { view.png(width: w, height: h) }.value
    }

    /// Selects what is under `point`, or clears the selection over empty space.
    public func click(at point: CGPoint) async {
        let mode = self.mode
        guard let found = await pick(at: point, mode: mode) else {
            await clearSelection()
            return
        }
        selection = found
        let command: [String: Any] = mode == .part ? ["do": "select", "solids": found.solid] : ["do": "select", "picks": [found.pick]]
        _ = try? await self.command(command)
    }

    public func clearSelection() async {
        selection = nil
        _ = try? await command(["do": "select"])
    }

    /// Frames what is under `point`, or everything over empty space.
    public func frame(at point: CGPoint) async {
        _ = try? await command(["do": "frame", "x_px": point.x, "y_px": point.y])
    }

    /// Outlines what a click at `point` would pick, and names it in `hoverLabel`; `nil` clears.
    func hover(at point: CGPoint?) {
        guard let view else { return }
        hovering?.cancel()
        guard let point else {
            bc_view_hover(view.pointer, -1, -1, nil)
            hoverLabel = nil
            onChange?()
            return
        }
        let mode = self.mode
        mode.rawValue.withCString { bc_view_hover(view.pointer, point.x, point.y, $0) }
        hovering = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(60))
            guard !Task.isCancelled, let self else { return }
            let found = await self.pick(at: point, mode: mode)
            guard !Task.isCancelled else { return }
            self.hoverLabel = found?.label
        }
    }
}

/// A stage drawn by the engine into a `CAMetalLayer`, with the pointer handling `app/DESIGN.md`
/// describes.
public struct StageView: NSViewRepresentable {
    private let model: StageModel

    public init(model: StageModel) {
        self.model = model
    }

    public func makeNSView(context: Context) -> StageLayerView {
        StageLayerView(model: model)
    }

    public func updateNSView(_ view: StageLayerView, context: Context) {}

    public static func dismantleNSView(_ view: StageLayerView, coordinator: ()) {
        view.stop()
    }
}

/// Runs a display link on a thread of its own and draws the engine's view on each tick, until
/// the engine says nothing is moving.
final class DisplayDriver: NSObject, @unchecked Sendable {
    private let lock = NSLock()
    private var handle: StageHandle?
    private var link: CADisplayLink?
    private var thread: Thread?
    private var hidden = false
    private let meter: FrameMeter

    init(meter: FrameMeter) {
        self.meter = meter
    }

    /// A display link handed to the thread that runs it.
    private final class Carried: @unchecked Sendable {
        let link: CADisplayLink
        init(_ link: CADisplayLink) { self.link = link }
    }

    /// Starts ticking on `link`, a display link made by the view with this driver as target.
    func start(_ link: CADisplayLink, handle: StageHandle) {
        lock.withLock { self.handle = handle }
        let carried = Carried(link)
        let thread = Thread {
            carried.link.add(to: .current, forMode: .common)
            while !Thread.current.isCancelled {
                RunLoop.current.run(mode: .default, before: .distantFuture)
            }
        }
        thread.name = "bomcad stage"
        thread.qualityOfService = .userInteractive
        lock.withLock {
            self.link = link
            self.thread = thread
        }
        thread.start()
    }

    func use(_ handle: StageHandle) { lock.withLock { self.handle = handle } }

    /// Draws while anything changes: called on input and when the engine says so.
    func wake() {
        let (link, thread, hidden) = lock.withLock { (self.link, self.thread, self.hidden) }
        guard let link, let thread, !hidden else { return }
        perform(#selector(resume(_:)), on: thread, with: link, waitUntilDone: false)
    }

    @objc private func resume(_ link: CADisplayLink) { link.isPaused = false }

    /// While hidden, nothing is drawn and the link sleeps.
    func setHidden(_ hidden: Bool) {
        lock.withLock { self.hidden = hidden }
        if !hidden { wake() }
    }

    @objc func step(_ link: CADisplayLink) {
        let (handle, hidden) = lock.withLock { (self.handle, self.hidden) }
        guard let handle, !hidden else {
            link.isPaused = true
            return
        }
        let busy = bc_view_draw(handle.pointer)
        meter.drew(at: CACurrentMediaTime())
        if !busy { link.isPaused = true }
    }

    func stop() {
        let (link, thread) = lock.withLock { (self.link, self.thread) }
        lock.withLock {
            self.link = nil
            self.thread = nil
            self.handle = nil
        }
        guard let link, let thread else { return }
        perform(#selector(end(_:)), on: thread, with: link, waitUntilDone: false)
        thread.cancel()
    }

    @objc private func end(_ link: CADisplayLink) { link.invalidate() }
}

/// The view behind `StageView`: backed by a `CAMetalLayer` the engine draws into.
public final class StageLayerView: NSView {
    private let model: StageModel
    private let driver: DisplayDriver
    private var handle: StageHandle?
    private var metal: CAMetalLayer { layer as! CAMetalLayer }
    private var pressed: NSPoint?
    private var dragged = false
    private var occlusion: NSObjectProtocol?
    /// Two-finger scrolling pans instead of zooming.
    public var scrollPans = false

    init(model: StageModel) {
        self.model = model
        self.driver = DisplayDriver(meter: model.meter)
        super.init(frame: .zero)
        wantsLayer = true
        layerContentsRedrawPolicy = .duringViewResize
        layerContentsPlacement = .topLeft
    }

    required init?(coder: NSCoder) { nil }

    public override func makeBackingLayer() -> CALayer {
        let layer = CAMetalLayer()
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = true
        layer.isOpaque = true
        layer.contentsGravity = .topLeft
        layer.needsDisplayOnBoundsChange = false
        return layer
    }

    public override var isFlipped: Bool { true }
    public override var acceptsFirstResponder: Bool { true }
    public override var isOpaque: Bool { true }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        occlusion = nil
        guard let window else {
            driver.setHidden(true)
            return
        }
        if handle == nil, let attached = model.attach(metal) {
            handle = attached
            let driver = self.driver
            model.onChange = { driver.wake() }
            driver.start(displayLink(target: driver, selector: #selector(DisplayDriver.step(_:))), handle: attached)
        }
        occlusion = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.updateVisibility() }
        }
        updateVisibility()
        resized()
    }

    private func updateVisibility() {
        let visible = window?.occlusionState.contains(.visible) ?? false
        driver.setHidden(!visible)
    }

    func stop() {
        driver.stop()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        occlusion = nil
        model.onChange = nil
    }

    public override func setFrameSize(_ newSize: NSSize) {
        super.setFrameSize(newSize)
        resized()
    }

    public override func viewDidChangeBackingProperties() {
        super.viewDidChangeBackingProperties()
        resized()
    }

    private var scale: CGFloat { window?.backingScaleFactor ?? NSScreen.main?.backingScaleFactor ?? 2 }

    private func resized() {
        guard let handle else { return }
        let scale = self.scale
        metal.contentsScale = scale
        let width = max(0, Int((bounds.width * scale).rounded()))
        let height = max(0, Int((bounds.height * scale).rounded()))
        bc_view_resize(handle.pointer, UInt32(width), UInt32(height), Double(scale))
        driver.wake()
    }

    /// A point in the view, in the layer's pixels from its top-left corner.
    private func pixels(_ event: NSEvent) -> CGPoint {
        let p = convert(event.locationInWindow, from: nil)
        return CGPoint(x: p.x * scale, y: p.y * scale)
    }

    public override func updateTrackingAreas() {
        super.updateTrackingAreas()
        for area in trackingAreas { removeTrackingArea(area) }
        addTrackingArea(NSTrackingArea(rect: .zero, options: [.mouseMoved, .mouseEnteredAndExited, .activeInKeyWindow, .inVisibleRect], owner: self))
    }

    /// Turns the camera as a drag of `dx` pixels across would.
    public func orbit(by dx: Double, _ dy: Double = 0) {
        guard let handle else { return }
        bc_view_orbit(handle.pointer, dx, dy)
        driver.wake()
    }

    public override func mouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        pressed = convert(event.locationInWindow, from: nil)
        dragged = false
    }

    public override func mouseDragged(with event: NSEvent) {
        guard let handle else { return }
        if let pressed, hypot(convert(event.locationInWindow, from: nil).x - pressed.x, convert(event.locationInWindow, from: nil).y - pressed.y) > 3 {
            dragged = true
        }
        guard dragged else { return }
        let (dx, dy) = (event.deltaX * scale, event.deltaY * scale)
        if event.modifierFlags.contains(.shift) {
            bc_view_pan(handle.pointer, dx, dy)
        } else {
            bc_view_orbit(handle.pointer, dx, dy)
        }
        driver.wake()
    }

    public override func mouseUp(with event: NSEvent) {
        defer { pressed = nil }
        guard !dragged else { return }
        let at = pixels(event)
        if event.clickCount == 2 {
            Task { await model.frame(at: at) }
        } else {
            Task { await model.click(at: at) }
        }
    }

    public override func rightMouseDragged(with event: NSEvent) { pan(event) }
    public override func otherMouseDragged(with event: NSEvent) { pan(event) }

    private func pan(_ event: NSEvent) {
        guard let handle else { return }
        bc_view_pan(handle.pointer, event.deltaX * scale, event.deltaY * scale)
        driver.wake()
    }

    public override func scrollWheel(with event: NSEvent) {
        guard let handle else { return }
        let at = pixels(event)
        if scrollPans && event.hasPreciseScrollingDeltas {
            bc_view_pan(handle.pointer, event.scrollingDeltaX * scale, event.scrollingDeltaY * scale)
        } else {
            let step = event.hasPreciseScrollingDeltas ? event.scrollingDeltaY * 0.01 : event.scrollingDeltaY * 0.1
            bc_view_zoom(handle.pointer, exp(step), at.x, at.y)
        }
        driver.wake()
    }

    public override func magnify(with event: NSEvent) {
        guard let handle else { return }
        let at = pixels(event)
        bc_view_zoom(handle.pointer, 1 + event.magnification, at.x, at.y)
        driver.wake()
    }

    public override func mouseMoved(with event: NSEvent) {
        model.hover(at: pixels(event))
    }

    public override func mouseExited(with event: NSEvent) {
        model.hover(at: nil)
    }

    public override func keyDown(with event: NSEvent) {
        if event.keyCode == 53 {
            Task { await model.clearSelection() }
        } else {
            super.keyDown(with: event)
        }
    }
}
