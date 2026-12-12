import AppKit
import Foundation

/// Launches or connects to `bomcad serve` and opens the Browser ERP Workbench for a workspace.
@MainActor
public enum ErpBrowserLauncher {
    public enum Outcome: Equatable, Sendable {
        case opened(URL)
        case needsManualLaunch(url: URL, command: String)
    }

    /// Keeps one background `bomcad serve` process spawned by this app alive until termination.
    private static var runningServer: (workspace: String, port: Int, process: Process)?

    public static let defaultPort = 8080

    public static func serveCommand(workspace: String, port: Int = defaultPort) -> String {
        let escaped = workspace.replacingOccurrences(of: "\"", with: "\\\"")
        return "bomcad serve --workspace \"\(escaped)\" --port \(port)"
    }

    /// Probes an already-running `bomcad serve` instance on `port`; if none is running, attempts to
    /// spawn `bomcad serve --workspace <workspace> --port <port>` and waits briefly for `/api/health`,
    /// then opens the URL in the user's default browser.
    @discardableResult
    public static func openWorkbench(workspace: String, port: Int = defaultPort) async -> Outcome {
        let url = URL(string: "http://127.0.0.1:\(port)/")!

        if await isServerHealthy(port: port) {
            NSWorkspace.shared.open(url)
            return .opened(url)
        }

        if let binary = locateBomcadBinary() {
            if let existing = runningServer, existing.process.isRunning, existing.workspace != workspace {
                existing.process.terminate()
                runningServer = nil
            }
            if runningServer?.process.isRunning != true {
                let proc = Process()
                proc.executableURL = binary
                proc.arguments = ["serve", "--workspace", workspace, "--port", "\(port)"]
                proc.standardOutput = FileHandle.nullDevice
                proc.standardError = FileHandle.nullDevice
                do {
                    try proc.run()
                    runningServer = (workspace, port, proc)
                    for _ in 0..<15 {
                        try? await Task.sleep(for: .milliseconds(200))
                        if await isServerHealthy(port: port) {
                            NSWorkspace.shared.open(url)
                            return .opened(url)
                        }
                        if !proc.isRunning { break }
                    }
                } catch {
                    // Sandboxed app cannot spawn external executables; fall through cleanly.
                }
            }
        }

        return .needsManualLaunch(url: url, command: serveCommand(workspace: workspace, port: port))
    }

    /// Opens the Browser Workbench URL directly (for when the user starts `bomcad serve` externally).
    public static func openURLDirectly(port: Int = defaultPort) {
        if let url = URL(string: "http://127.0.0.1:\(port)/") {
            NSWorkspace.shared.open(url)
        }
    }

    private static func isServerHealthy(port: Int) async -> Bool {
        guard let url = URL(string: "http://127.0.0.1:\(port)/api/health") else { return false }
        var request = URLRequest(url: url)
        request.timeoutInterval = 0.8
        do {
            let (_, response) = try await URLSession.shared.data(for: request)
            return (response as? HTTPURLResponse)?.statusCode == 200
        } catch {
            return false
        }
    }

    private static func locateBomcadBinary() -> URL? {
        if let aux = Bundle.main.url(forAuxiliaryExecutable: "bomcad"),
            FileManager.default.isExecutableFile(atPath: aux.path)
        {
            return aux
        }
        let home = FileManager.default.homeDirectoryForCurrentUser.path
        let candidates = [
            "\(home)/.cargo/bin/bomcad",
            "\(home)/.local/bin/bomcad",
            "/opt/homebrew/bin/bomcad",
            "/usr/local/bin/bomcad",
            "\(home)/Developer/bomcad/target/release/bomcad",
            "\(home)/Developer/bomcad/target/debug/bomcad",
        ]
        for path in candidates where FileManager.default.isExecutableFile(atPath: path) {
            return URL(fileURLWithPath: path)
        }
        return nil
    }
}
