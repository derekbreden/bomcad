import AppKit
import Engine
import SwiftUI

/// `versions.storage` and `versions.clear`: what the engine's earlier versions of models take.
nonisolated struct VersionStorage: Decodable, Sendable {
    let bytes: Int
    let limit: Int
}

/// Settings › General, Earlier versions: how much space the versions kept for Compare take, how
/// much they may, and Clear.
struct EarlierVersionsSettings: View {
    @AppStorage(Preferences.earlierVersionsLimit) private var limit = Preferences.earlierVersionsDefault
    @State private var used: Int?

    private static let limits: [(String, Int)] = [("Off", 0), ("250 MB", 250_000_000), ("1 GB", 1 << 30), ("4 GB", 4 << 30)]

    var body: some View {
        Section {
            LabeledContent("Earlier versions") {
                Text(usage).monospacedDigit()
            }
            Picker("Keep up to", selection: $limit) {
                ForEach(Self.limits, id: \.1) { Text($0.0).tag($0.1) }
            }
            .onChange(of: limit) { _, bytes in Task { await ask("versions.storage", limit: bytes) } }
            HStack {
                Text(limit == 0 ? "Compare is off: no earlier versions are kept." : "Bomcad keeps the versions of models it shows, so Compare can show what changed when a file changes.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
                Spacer()
                Button("Clear") { Task { await ask("versions.clear") } }
                    .disabled((used ?? 0) == 0)
            }
        }
        .task { await ask("versions.storage") }
    }

    private var usage: String {
        guard let used else { return "…" }
        return used == 0 ? "None kept" : ByteCountFormatter.string(fromByteCount: Int64(used), countStyle: .file) + " used"
    }

    private func ask(_ op: String, limit: Int? = nil) async {
        let engine = AppModel.shared.engine
        let reply = if let limit {
            try? await engine.call(op, ["limit": limit], as: VersionStorage.self)
        } else {
            try? await engine.call(op, as: VersionStorage.self)
        }
        guard let reply else { return }
        used = reply.bytes
    }
}

/// How the app looks: as the Mac does, or always light or dark.
enum AppearanceChoice: String, CaseIterable, Identifiable {
    case system, light, dark

    var id: String { rawValue }

    var title: String {
        switch self {
        case .system: "System"
        case .light: "Light"
        case .dark: "Dark"
        }
    }

    /// Applies the saved choice, which a launch argument (`-appearance dark`) overrides for one run.
    static func applySaved() {
        let choice = UserDefaults.standard.string(forKey: Preferences.appearance).flatMap(AppearanceChoice.init(rawValue:)) ?? .system
        NSApp.appearance = switch choice {
        case .system: nil
        case .light: NSAppearance(named: .aqua)
        case .dark: NSAppearance(named: .darkAqua)
        }
    }
}
