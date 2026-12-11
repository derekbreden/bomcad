import Engine
import Foundation
import Observation
import Stage

/// One print stage's playback as the dock and the layer slider show it: the moment, the layer,
/// playing or not, the speed, the colouring and the hidden groups. The stage is the truth; this
/// reads it back after every change and while playback runs.
@MainActor
@Observable
final class PrintPlayback {
    let stage: StageModel
    /// What the stage says about its plate, once it is read.
    private(set) var info: PrintInfo?
    /// How far reading the plate has got, 0 to 1, while it is read.
    private(set) var reading: Double?
    private(set) var time: Double = 0
    private(set) var layer = 0
    private(set) var playing = false
    private(set) var speed: Double = 60
    private(set) var coloring = "type"
    private(set) var hidden: Set<String> = []
    private(set) var travel = false

    @ObservationIgnored private var listening: Task<Void, Never>?

    init(stage: StageModel) {
        self.stage = stage
    }

    isolated deinit {
        listening?.cancel()
    }

    /// Starts hearing the stage: its reading, and where playback is.
    func start() {
        guard listening == nil else { return }
        let events = stage.engine.events()
        listening = Task { [weak self] in
            for await event in events {
                guard let self else { return }
                guard self.stage.owns(event) else { continue }
                switch event.name {
                case "print.loading": await self.readProgress()
                case "print.time": self.readState()
                default: break
                }
            }
        }
    }

    /// The stage finished reading its plate: what it holds, and where it stands.
    func loaded() async {
        reading = nil
        guard let result = try? await stage.command(["do": "summary"]),
            let data = try? JSONEncoder().encode(result),
            let info = try? JSONDecoder().decode(PrintInfo.self, from: data)
        else { return }
        self.info = info
        readState()
    }

    private func readProgress() async {
        guard info == nil, let result = try? await stage.command(["do": "progress"]),
            case .object(let progress) = result, progress["ready"]?.bool == false
        else { return }
        reading = progress["fraction"]?.number
    }

    /// Reads the moment, playback, colouring and groups back from the stage.
    func readState() {
        let options = stage.state().options
        let end = info?.seconds ?? 0
        let layers = info?.layers ?? 0
        if let t = options["time"]?.number {
            time = t
            layer = info?.layer(at: t) ?? layer
        } else if let n = options["layer"]?.number {
            layer = Int(n)
            time = info?.end(ofLayer: layer) ?? end
        } else {
            time = end
            layer = layers
        }
        playing = options["playing"]?.string == "1"
        speed = options["speed"]?.string.flatMap(Double.init) ?? info?.speed ?? speed
        coloring = options["color"]?.string ?? "type"
        hidden = Set((options["hidden"]?.string ?? "").split(separator: ",").map(String.init))
        travel = options["travel"]?.string == "1"
    }

    private func send(_ command: [String: Any]) {
        Task {
            _ = try? await stage.command(command)
            readState()
        }
    }

    var isFinished: Bool { info.map { time >= $0.seconds && !playing } ?? true }

    func togglePlay() {
        send(["do": playing ? "pause" : "play"])
        playing.toggle()
    }

    /// Moves to `seconds` into the print: the timeline as it is dragged.
    func seek(seconds: Double) {
        time = seconds
        layer = info?.layer(at: seconds) ?? layer
        send(["do": "seek", "time": seconds])
    }

    /// Shows the print through the end of layer `n`.
    func seek(layer n: Int) {
        layer = n
        time = info?.end(ofLayer: n) ?? time
        send(["do": "seek", "layer": n])
    }

    /// Steps the layer shown up or down by one.
    func step(_ by: Int) {
        send(["do": "step", "layers": by])
    }

    func color(by key: String) {
        coloring = key
        send(["do": "color", "by": key])
    }

    func setSpeed(_ value: Double) {
        speed = value
        send(["do": "speed", "speed": value])
    }

    /// Shows or hides a legend group; travel is shown or hidden as travel.
    func set(_ group: String, shown: Bool) {
        if group == "travel" {
            travel = shown
            send(["do": "travel", "on": shown])
        } else {
            if shown { hidden.remove(group) } else { hidden.insert(group) }
            send(["do": shown ? "show" : "hide", "group": group])
        }
    }

    func isShown(_ group: String) -> Bool {
        group == "travel" ? travel : !hidden.contains(group)
    }
}
