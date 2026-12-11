import SwiftUI

/// Settings › Printing: the app Print hands a sliced file to. Print's menu opens a file in the
/// others once and leaves this choice as it is.
public struct PrintSettingsView: View {
    @AppStorage(PrintTargets.choiceKey) private var chosen = ""
    @State private var installed: [PrintTarget] = []

    public init() {}

    public var body: some View {
        Form {
            if let main = PrintTargets.main(of: installed, chosen: chosen) {
                Picker("Print with", selection: Binding(get: { main.bundleID }, set: { chosen = $0 })) {
                    ForEach(installed) { target in
                        Text(target.name).tag(target.bundleID)
                    }
                }
                Text("Print opens a sliced file in this app. Print's menu opens a file in another app once, without changing this.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            } else {
                LabeledContent("Print with", value: "No app found")
                Text("Bomcad looks for \(ListFormatter.localizedString(byJoining: PrintTargets.known.map(\.name))) on this Mac.")
                    .font(.callout)
                    .foregroundStyle(.secondary)
            }
        }
        .formStyle(.grouped)
        .task { installed = PrintTargets.installed() }
    }
}
