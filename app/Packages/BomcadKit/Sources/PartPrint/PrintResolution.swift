import Engine
import Foundation

/// A plate can belong to a component while the tab still represents its parent.
struct PrintResolution: Decodable, Sendable {
    struct Choice: Decodable, Sendable, Identifiable {
        let id: String
        let name: String
        let plate: Int
        let recording: Bool
        let material: String?
        let printer: String?
    }

    let title: String
    let stage: JSONValue?
    let view: ViewSpec
    let modelFile: String?
    let slicerProject: String?
    let prints: [Choice]?
    let printPart: String?
    let unmatchedSolid: String?

    var current: Choice? { prints?.first { $0.id == printPart } }
    var model: URL? { modelFile.map(URL.init(fileURLWithPath:)) }
    var project: URL? { slicerProject.map(URL.init(fileURLWithPath:)) }

    var printFile: String? {
        guard case .object(let stage) = stage, case .object(let print)? = stage["print"] else { return nil }
        return print["file"]?.string
    }

    func selection(_ choice: Choice) -> ViewSpec {
        ViewSpec(view: "print", name: view.name, options: ["component": .string(choice.id)])
    }

    func brief(info: PrintInfo?) -> String {
        var lines = [current.map { "\($0.name) (\($0.id))" } ?? title]
        if let unmatchedSolid { lines.append("No matching plate for the selected solid “\(unmatchedSolid)”. This preview shows another component.") }
        if let info {
            lines.append("Plate \(info.plate), \(info.layers) layers, \(PrintFormat.duration(info.summary.seconds))")
            if info.recording {
                lines.append("Recorded preview only. Slice the current model before printing.")
            } else {
                lines.append("Sliced file \(URL(fileURLWithPath: info.file).lastPathComponent)")
                if info.stale == true { lines.append("This slice appears out of date.") }
            }
            if info.filaments.isEmpty, let material = current?.material { lines.append(material) }
            for filament in info.filaments {
                lines.append(PrintFormat.filament(material: filament.material, grams: filament.grams))
            }
            if let printer = info.summary.printer ?? current?.printer { lines.append(printer) }
        } else {
            lines.append("No sliced plate available.")
        }
        if let model { lines.append("Model \(model.lastPathComponent)") }
        if let project { lines.append("Slicer project \(project.lastPathComponent)") }
        return lines.joined(separator: "\n")
    }
}
