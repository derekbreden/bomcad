import Agents
import Design
import Engine
import Foundation
import SwiftUI

// The agent connection by itself, against a project folder. Besides DemoHost's arguments:
//   --pane settings|popover|sidebar   which view to show; default settings
//   --port <n>                        the port to listen on when turned on; default the app's
//   --on                              turn the connection on at start, and print the Codex line
//   --ask                             once on, ask the connection two things as an agent would
// Nothing is remembered: the token and the switch live in memory.

func option(_ name: String) -> String? {
    let arguments = CommandLine.arguments
    guard let index = arguments.firstIndex(of: name), index + 1 < arguments.count else { return nil }
    return arguments[index + 1]
}

let pane = option("--pane") ?? "settings"
let port = option("--port").flatMap(Int.init)
let startOn = CommandLine.arguments.contains("--on")
let ask = CommandLine.arguments.contains("--ask")
let size = pane == "settings" ? CGSize(width: 520, height: 720) : CGSize(width: 360, height: 200)

struct AgentsDemo: View {
    let root: String
    let model: AgentsModel

    init(engine: Engine, root: String) {
        self.root = root
        model = AgentsModel.shared(for: engine, storage: .memory(port: port))
    }

    var body: some View {
        Group {
            switch pane {
            case "popover":
                AgentsPopover(model: model) { print("Open Settings › Agents") }
            case "sidebar":
                VStack(alignment: .leading) {
                    Spacer()
                    AgentsStatusButton(model: model) { print("Open Settings › Agents") }
                        .padding(.horizontal, Spacing.l)
                        .padding(.vertical, 10)
                }
                .frame(maxWidth: .infinity, alignment: .leading)
            default:
                AgentsSettingsView(model: model)
            }
        }
        .frame(minWidth: size.width, minHeight: size.height)
        .task {
            guard startOn else { return }
            await model.turn(on: true)
            if let line = model.lines.first(where: { $0.app == "codex" }) {
                FileHandle.standardOutput.write(Data("Codex line: \(line.text)\n".utf8))
            }
            if ask { await askAsAnAgent() }
        }
    }

    /// Two tool calls over the loopback connection, one answered and one refused, through the
    /// address in the Codex line.
    private func askAsAnAgent() async {
        guard let line = model.lines.first(where: { $0.app == "codex" }),
            let address = line.text.split(separator: " ").last.flatMap({ URL(string: String($0)) })
        else { return }
        for (tool, arguments) in [("project", ["project": root]), ("part", ["project": root, "name": "PM-0033"])] {
            var request = URLRequest(url: address)
            request.httpMethod = "POST"
            request.setValue("application/json", forHTTPHeaderField: "Content-Type")
            request.setValue("2026-07-28", forHTTPHeaderField: "MCP-Protocol-Version")
            request.setValue("tools/call", forHTTPHeaderField: "Mcp-Method")
            request.setValue(tool, forHTTPHeaderField: "Mcp-Name")
            let meta: [String: Any] = ["io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": [:]]
            let body: [String: Any] = ["jsonrpc": "2.0", "id": 1, "method": "tools/call", "params": ["name": tool, "arguments": arguments, "_meta": meta]]
            request.httpBody = try? JSONSerialization.data(withJSONObject: body)
            _ = try? await URLSession.shared.data(for: request)
        }
    }
}

DemoHost.run(title: "Agents", size: size) { tab in
    AgentsDemo(engine: tab.engine, root: tab.project.root)
}
