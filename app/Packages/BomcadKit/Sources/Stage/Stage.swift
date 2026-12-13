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
    /// The CAD face index on the solid when a face was picked.
    public let face: Int?
    /// The world point clicked, in millimetres.
    public let point: [Double]
    /// Pick text, as `crates/pick/GRAMMAR.md` writes it.
    public let pick: String
    /// The solid's name and what was picked of it, such as `motor · plane`.
    public let label: String
    /// What the pick took: `part`, `face` or `edge`.
    public let mode: String?

    public init(solid: String, part: String? = nil, face: Int? = nil, point: [Double] = [], pick: String, label: String, mode: String?) {
        self.solid = solid
        self.part = part
        self.face = face
        self.point = point
        self.pick = pick
        self.label = label
        self.mode = mode
    }
}

/// The engine's view behind a stage: freed with the last reference to it.
final class StageHandle: @unchecked Sendable {
    let pointer: OpaquePointer
    let id: UInt64
    /// Whether it draws into a layer on screen, rather than off screen.
    let onScreen: Bool

    init?(engine: Engine, layer: CAMetalLayer?) {
        let raw = layer.map { Unmanaged.passUnretained($0).toOpaque() }
        guard let pointer = bc_view_new(engine.handle, raw) else { return nil }
        self.pointer = pointer
        self.id = bc_view_id(pointer)
        onScreen = layer != nil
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
    /// Whether the engine is converting a STEP file while the stage loads.
    public private(set) var isReadingStep = false
    public private(set) var failure: EngineError?
    /// What a click would pick under the pointer, as `motor · plane`; `nil` over empty space.
    public private(set) var hoverLabel: String?
    /// What is selected; `nil` when nothing is.
    public private(set) var selection: StagePick?
    /// What clicks and hovers pick.
    public var mode: PickMode = .part
    /// Space the overlay occupies around the automatic frame, in points.
    public var framingInsets = EdgeInsets()
    /// Whether the stage has had anything to draw since it was shown: until then the backdrop
    /// stands in for it.
    public private(set) var hasDrawn = false
    /// The camera the last frame was drawn through.
    public private(set) var camera: StageCamera?
    /// When the model last reloaded because its file changed on disk.
    public private(set) var updatedAt: Date?
    /// The open project whose `project.changed` events reload the stage in place.
    @ObservationIgnored public var project: String?
    /// Every frame the stage draws, timed.
    public nonisolated let meter = FrameMeter()

    @ObservationIgnored var handle: StageHandle?
    /// Counts the shows: what a click, a hover or a pick found for an earlier show is let go.
    @ObservationIgnored private var shows = 0
    /// Commands reach the engine one at a time, in the order they were given.
    @ObservationIgnored private let commands = DispatchQueue(label: "bomcad stage commands", qos: .userInitiated)
    /// The last show, to show again when the stage moves to a new layer.
    @ObservationIgnored private var shown: [String: Any]?
    @ObservationIgnored private var listening: Task<Void, Never>?
    @ObservationIgnored private var hovering: Task<Void, Never>?
    /// Called when the engine has something new to draw.
    @ObservationIgnored var onChange: (@Sendable () -> Void)?

    /// Called a moment after the person last moved the camera or changed what is shown, so a
    /// host can write the view back to its tab.
    @ObservationIgnored public var onSettle: (@MainActor () -> Void)?
    @ObservationIgnored private var settling: Task<Void, Never>?

    public init(engine: Engine) {
        self.engine = engine
    }

    /// The engine's id for the view the stage draws now: the `view` its events carry.
    public var viewID: UInt64? { handle?.id }

    /// Whether `event` is this stage's own, rather than another stage's.
    public func owns(_ event: EngineEvent) -> Bool {
        guard let id = viewID, let object = try? JSONSerialization.jsonObject(with: event.json) as? [String: Any] else { return false }
        return (object["view"] as? NSNumber)?.uint64Value == id
    }

    /// Starts hearing the engine's events: once, on the first show.
    private func listen() {
        guard listening == nil else { return }
        let events = engine.events()
        listening = Task { [weak self] in
            for await event in events {
                guard let self else { return }
                self.hear(event)
            }
        }
    }

    /// Takes the reply to `{"do": "camera"}` read after a frame was drawn.
    func drew(camera data: Data) {
        guard let next = StageCamera(json: data), next != camera else { return }
        camera = next
    }

    /// The person did something to the stage: `onSettle` follows once they stop.
    func touched() {
        settling?.cancel()
        settling = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(400))
            guard !Task.isCancelled else { return }
            self?.onSettle?()
        }
    }

    isolated deinit {
        listening?.cancel()
        hovering?.cancel()
        settling?.cancel()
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
            // The view as it stands on screen, once there is one; an off-screen view's camera was
            // framed for a frame of no size.
            if let previous, previous.onScreen, let state = try? JSONSerialization.jsonObject(with: previous.state()) as? [String: Any],
                state["view"] != nil
            {
                request["view"] = state
            }
            next.show(request)
        }
        return next
    }

    private func hear(_ event: EngineEvent) {
        guard let object = try? JSONSerialization.jsonObject(with: event.json) as? [String: Any] else { return }
        if event.name == "project.changed" {
            if let project, object["project"] as? String == project, shown?["project"] != nil { reload() }
            return
        }
        if event.name == "step.converting" || event.name == "step.converted" {
            isReadingStep = isLoading && event.name == "step.converting"
            return
        }
        guard let id = (object["view"] as? NSNumber)?.uint64Value, id == handle?.id else { return }
        switch event.name {
        case "view.changed":
            hasDrawn = true
            onChange?()
        case "view.loaded":
            let digest = object["digest"] as? String
            if reloading, let digest, let before = loadedDigest, before != digest { updatedAt = Date() }
            loadedDigest = digest
            reloading = false
            isLoading = false
            hasDrawn = true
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

    private func show(_ request: [String: Any], keepSelection: Bool = false) {
        listen()
        shows += 1
        shown = request
        isLoading = true
        isReadingStep = false
        failure = nil
        reloading = false
        if !keepSelection { selection = nil }
        hovering?.cancel()
        hoverLabel = nil
        settling?.cancel()
        view?.show(request)
        onChange?()
    }

    /// Whether the stage was asked to show anything yet.
    public var isShowing: Bool { shown != nil }

    @ObservationIgnored private var reloading = false
    /// The digest of the model file last loaded, to tell a reload that changed it.
    @ObservationIgnored private var loadedDigest: String?

    /// Shows the same view again as it stands, camera and selection kept: what a change to the
    /// file on disk calls for.
    public func reload() {
        guard var request = shown, failure == nil, !isLoading else { return }
        request["view"] = state().object.mapValues(\.any)
        request["keep_camera"] = true
        shown = request
        reloading = true
        isLoading = true
        isReadingStep = false
        view?.show(request)
        onChange?()
    }

    /// Shows a view of an open project.
    public func show(project: String, view: ViewSpec, keepCamera: Bool = false) {
        let picks = view.options["pick"]?.array?.compactMap(\.string) ?? view.options["pick"]?.string.map { [$0] } ?? []
        let keepSelection = selection.map { Self.lines($0.pick) == picks } == true
        show(["project": project, "view": view.object.mapValues(\.any), "keep_camera": keepCamera], keepSelection: keepSelection)
    }

    /// A pick text's lines, as a view's `pick` option carries them.
    static func lines(_ text: String) -> [String] {
        text.split(separator: "\n").map { $0.trimmingCharacters(in: .whitespaces) }.filter { !$0.isEmpty }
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
        let reply = await withCheckedContinuation { done in
            commands.async { done.resume(returning: view.command(text)) }
        }
        onChange?()
        if !["camera", "solids"].contains(command["do"] as? String) { touched() }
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

    /// `options` with what the person changes on the stage itself written over them as the
    /// stage has it now: the camera, the selection, and where a section's handle left it. The
    /// rest (what is hidden, x-ray, edges) is the tab's, which a show still under way may not
    /// have reached yet.
    public func standing(over options: [String: JSONValue]) -> [String: JSONValue] {
        guard isShowing else { return options }
        let live = state().options
        var out = options
        for key in cameraKeys.union(["pick", "select"]) { out[key] = live[key] }
        if out["section"] != nil, let section = live["section"] { out["section"] = section }
        return out
    }

    /// The stage drawn off screen at `size` pixels, as PNG bytes.
    public func png(size: CGSize) async -> Data? {
        guard let view else { return nil }
        let (w, h) = (Int(size.width.rounded()), Int(size.height.rounded()))
        return await Task.detached { view.png(width: w, height: h) }.value
    }

    /// Selects what is under `point`, or clears the selection over empty space. The camera stays
    /// where it is.
    public func click(at point: CGPoint) async {
        let mode = self.mode
        let show = shows
        let found = await pick(at: point, mode: mode)
        guard show == shows else { return }
        guard let found else {
            await clearSelection()
            return
        }
        await select(found)
    }

    /// Selects what a pick found, in the selection colour; its pick text goes into the view.
    public func select(_ found: StagePick) async {
        selection = found
        var command: [String: Any] = ["do": "select", "picks": [found.pick]]
        if found.mode == PickMode.part.rawValue { command["solids"] = found.solid }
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
        let show = shows
        hovering = Task { [weak self] in
            try? await Task.sleep(for: .milliseconds(60))
            guard !Task.isCancelled, let self else { return }
            let found = await self.pick(at: point, mode: mode)
            guard !Task.isCancelled, show == self.shows else { return }
            self.hoverLabel = found?.label
        }
    }
}

/// A stage drawn by the engine into a `CAMetalLayer`, with the pointer handling `app/DESIGN.md`
/// describes.
public struct StageView: NSViewRepresentable {
    private let model: StageModel
    private let backdrop: CGRect?
    @AppStorage(Preferences.scrollPans) private var scrollPans = false

    /// `backdrop` is the studio the stage sits in, in points from the stage's own top-left
    /// corner, when it reaches past the stage; the stage's backdrop continues it.
    public init(model: StageModel, backdrop: CGRect? = nil) {
        self.model = model
        self.backdrop = backdrop
    }

    public func makeNSView(context: Context) -> StageLayerView {
        let view = StageLayerView(model: model)
        view.scrollPans = scrollPans
        view.dark = context.environment.colorScheme == .dark
        view.framingInsets = model.framingInsets
        view.backdrop = backdrop
        return view
    }

    public func updateNSView(_ view: StageLayerView, context: Context) {
        view.scrollPans = scrollPans
        view.dark = context.environment.colorScheme == .dark
        view.framingInsets = model.framingInsets
        view.backdrop = backdrop
    }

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
    /// Called on the drawing thread after each frame.
    private var drew: (@Sendable (StageHandle) -> Void)?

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

    /// Runs `then` on the drawing thread after each frame.
    func afterEachFrame(_ then: @escaping @Sendable (StageHandle) -> Void) { lock.withLock { drew = then } }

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
        lock.withLock { drew }?(handle)
        if !busy { link.isPaused = true }
    }

    func stop() {
        let (link, thread) = lock.withLock { (self.link, self.thread) }
        lock.withLock {
            self.link = nil
            self.thread = nil
            self.handle = nil
            self.drew = nil
        }
        guard let link, let thread else { return }
        perform(#selector(end(_:)), on: thread, with: link, waitUntilDone: false)
        thread.cancel()
    }

    @objc private func end(_ link: CADisplayLink) { link.invalidate() }
}

/// The view behind `StageView`: backed by a `CAMetalLayer` the engine draws into.
public final class StageLayerView: NSView {
    /// What the stage shows and what the person has done to it.
    public let model: StageModel
    private let driver: DisplayDriver
    private var handle: StageHandle?
    private var metal: CAMetalLayer { layer as! CAMetalLayer }
    private var pressed: NSPoint?
    /// Where the pointer was at the last drag event, in the view's points.
    private var last: NSPoint?
    private var dragged = false
    /// The press that brought the window forward: a drag on it turns the model, a click on it
    /// selects nothing.
    private var activating = false
    private var occlusion: NSObjectProtocol?
    /// What clears the hover outline and label when the pointer can no longer be over the
    /// stage for the person: the window stops being key, or the app stops being active.
    private var leaving: [NSObjectProtocol] = []
    /// Where and when the last click that was not a drag ended, in the view's points: a second
    /// click is a double-click only close to it.
    private var lastClick: (at: NSPoint, time: TimeInterval)?
    /// Two-finger scrolling pans instead of zooming.
    public var scrollPans = false
    /// The studio the stage sits in, from the view's top-left corner, in points; `nil` when the
    /// stage is the whole studio.
    public var backdrop: CGRect? {
        didSet { if backdrop != oldValue { placeBackdrop() } }
    }
    fileprivate var dark = false {
        didSet { if dark != oldValue { placeBackdrop() } }
    }
    fileprivate var framingInsets = EdgeInsets() {
        didSet { if framingInsets != oldValue { placeBackdrop() } }
    }

    /// A drag shorter than this, in points, is a click.
    private static let clickSlop: CGFloat = 3
    /// Zoom per point of precise scrolling, and per line of a mouse wheel.
    private static let zoomPerPoint = 0.01
    private static let zoomPerLine = 0.1
    /// The most one scroll event zooms by, as a power of e: a fast flick stays in hand.
    private static let zoomStepLimit = 0.25

    init(model: StageModel) {
        self.model = model
        self.driver = DisplayDriver(meter: model.meter)
        super.init(frame: .zero)
        wantsLayer = true
        layerContentsRedrawPolicy = .duringViewResize
        layerContentsPlacement = .topLeft
        setAccessibilityElement(true)
        setAccessibilityRole(.image)
        setAccessibilityLabel("Model")
    }

    required init?(coder: NSCoder) { nil }

    public override func makeBackingLayer() -> CALayer {
        let layer = CAMetalLayer()
        layer.pixelFormat = .bgra8Unorm
        layer.framebufferOnly = true
        layer.colorspace = CGColorSpace(name: CGColorSpace.sRGB)
        layer.isOpaque = true
        layer.contentsGravity = .topLeft
        layer.needsDisplayOnBoundsChange = false
        return layer
    }

    public override var isFlipped: Bool { true }
    public override var acceptsFirstResponder: Bool { true }
    public override func acceptsFirstMouse(for event: NSEvent?) -> Bool { true }
    public override var isOpaque: Bool { true }

    public override func viewDidMoveToWindow() {
        super.viewDidMoveToWindow()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        occlusion = nil
        forgetLeaving()
        guard let window else {
            driver.setHidden(true)
            return
        }
        if handle == nil, let attached = model.attach(metal) {
            handle = attached
            let driver = self.driver
            model.onChange = { driver.wake() }
            driver.afterEachFrame { [weak model] handle in
                let camera = handle.command(#"{"do":"camera"}"#)
                DispatchQueue.main.async {
                    MainActor.assumeIsolated { model?.drew(camera: camera) }
                }
            }
            driver.start(displayLink(target: driver, selector: #selector(DisplayDriver.step(_:))), handle: attached)
        }
        occlusion = NotificationCenter.default.addObserver(
            forName: NSWindow.didChangeOcclusionStateNotification, object: window, queue: .main
        ) { [weak self] _ in
            MainActor.assumeIsolated { self?.updateVisibility() }
        }
        let center = NotificationCenter.default
        let clear: @Sendable (Notification) -> Void = { [weak self] _ in
            MainActor.assumeIsolated { self?.model.hover(at: nil) }
        }
        leaving = [
            center.addObserver(forName: NSWindow.didResignKeyNotification, object: window, queue: .main, using: clear),
            center.addObserver(forName: NSApplication.didResignActiveNotification, object: nil, queue: .main, using: clear),
        ]
        updateVisibility()
        resized()
    }

    private func forgetLeaving() {
        for observer in leaving { NotificationCenter.default.removeObserver(observer) }
        leaving = []
    }

    private func updateVisibility() {
        let visible = window?.occlusionState.contains(.visible) ?? false
        driver.setHidden(!visible)
    }

    func stop() {
        driver.stop()
        if let occlusion { NotificationCenter.default.removeObserver(occlusion) }
        occlusion = nil
        forgetLeaving()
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
        placeBackdrop()
        driver.wake()
    }

    /// Tells the engine where the stage sits in its studio, so the backdrop runs on across the
    /// edge without a seam.
    private func placeBackdrop() {
        guard let handle else { return }
        let scale = Double(self.scale)
        let frame: [Double] = backdrop.map { [$0.minX * scale, $0.minY * scale, $0.width * scale, $0.height * scale] } ?? [0, 0, 0, 0]
        let width = max(1, bounds.width), height = max(1, bounds.height)
        let insets = [
            framingInsets.leading / width, framingInsets.top / height,
            framingInsets.trailing / width, framingInsets.bottom / height,
        ]
        let command: [String: Any] = ["do": "backdrop", "frame": frame, "dark": dark, "insets": insets]
        guard let data = try? JSONSerialization.data(withJSONObject: command) else { return }
        _ = handle.command(String(decoding: data, as: UTF8.self))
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
        moved()
    }

    /// Moves the model across the frame as a drag of `dx`, `dy` pixels would.
    public func pan(by dx: Double, _ dy: Double) {
        guard let handle else { return }
        bc_view_pan(handle.pointer, dx, dy)
        moved()
    }

    /// Moves closer by `factor` (above 1) or away, keeping the point at `pixel` under it.
    public func zoom(by factor: Double, at pixel: CGPoint) {
        guard let handle, factor.isFinite, factor > 0 else { return }
        bc_view_zoom(handle.pointer, factor, pixel.x, pixel.y)
        moved()
    }

    private func moved() {
        driver.wake()
        model.touched()
    }

    // MARK: Pointer

    /// The stage's frame timings.
    public var meter: FrameMeter { model.meter }

    /// How far the pointer moved since the last event of a drag, in pixels, down positive.
    private func step(_ event: NSEvent) -> (Double, Double) {
        let p = convert(event.locationInWindow, from: nil)
        defer { last = p }
        guard let last else { return (0, 0) }
        return ((p.x - last.x) * scale, (p.y - last.y) * scale)
    }

    public override func mouseDown(with event: NSEvent) {
        activating = !(window?.isKeyWindow ?? false)
        window?.makeFirstResponder(self)
        pressed = convert(event.locationInWindow, from: nil)
        last = pressed
        dragged = false
    }

    public override func mouseDragged(with event: NSEvent) {
        if let pressed, !dragged {
            let p = convert(event.locationInWindow, from: nil)
            dragged = hypot(p.x - pressed.x, p.y - pressed.y) > Self.clickSlop
        }
        guard dragged else { return }
        let (dx, dy) = step(event)
        if event.modifierFlags.contains(.shift) {
            pan(by: dx, dy)
        } else {
            orbit(by: dx, dy)
        }
    }

    public override func mouseUp(with event: NSEvent) {
        defer { pressed = nil }
        guard let pressed else { return }
        guard !dragged, !activating else {
            lastClick = nil
            return
        }
        let at = pixels(event)
        // A double-click is a second click soon after a click (not a drag) near the same place.
        let double = event.clickCount >= 2 && lastClick.map {
            event.timestamp - $0.time <= NSEvent.doubleClickInterval && hypot(pressed.x - $0.at.x, pressed.y - $0.at.y) <= Self.clickSlop * 2
        } == true
        lastClick = double ? nil : (pressed, event.timestamp)
        if double {
            Task { await model.frame(at: at) }
        } else {
            Task { await model.click(at: at) }
        }
    }

    public override func rightMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        last = convert(event.locationInWindow, from: nil)
    }
    public override func rightMouseUp(with event: NSEvent) {}
    public override func otherMouseDown(with event: NSEvent) {
        window?.makeFirstResponder(self)
        last = convert(event.locationInWindow, from: nil)
    }
    public override func otherMouseUp(with event: NSEvent) {}
    public override func rightMouseDragged(with event: NSEvent) {
        let (dx, dy) = step(event)
        pan(by: dx, dy)
    }
    public override func otherMouseDragged(with event: NSEvent) {
        let (dx, dy) = step(event)
        pan(by: dx, dy)
    }

    public override func scrollWheel(with event: NSEvent) {
        if scrollPans && event.hasPreciseScrollingDeltas {
            pan(by: event.scrollingDeltaX * scale, event.scrollingDeltaY * scale)
            return
        }
        // Momentum after the fingers lift would carry the zoom on long after the person stopped.
        guard event.momentumPhase.isEmpty else { return }
        let raw = event.hasPreciseScrollingDeltas ? event.scrollingDeltaY * Self.zoomPerPoint : event.scrollingDeltaY * Self.zoomPerLine
        let step = min(max(raw, -Self.zoomStepLimit), Self.zoomStepLimit)
        guard step != 0 else { return }
        zoom(by: exp(step), at: pixels(event))
    }

    public override func magnify(with event: NSEvent) {
        zoom(by: max(0.5, 1 + event.magnification), at: pixels(event))
    }

    /// A two-finger double tap frames what is under the pointer, as a double-click does.
    public override func smartMagnify(with event: NSEvent) {
        let at = pixels(event)
        Task { await model.frame(at: at) }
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
