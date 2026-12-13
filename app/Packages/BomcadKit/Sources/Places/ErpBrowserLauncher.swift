import AppKit
import Engine
import Foundation

@MainActor
public enum ErpBrowserLauncher {
    public enum Outcome: Equatable, Sendable {
        case opened(URL)
        case privateCompany
        case needsManualLaunch(url: URL, command: String)
    }

    public static let defaultPort = 3480

    public static func serveCommand(workspace: String, port: Int = defaultPort) -> String {
        let escaped = workspace.replacingOccurrences(of: "'", with: "'\\''")
        return "bomcad serve --host 127.0.0.1 --workspace '\(escaped)' --port \(port)"
    }

    enum Server { case matching, occupied, absent }

    static func identify(_ response: Data, workspace: String) -> Server {
        struct Health: Decodable {
            struct Info: Decodable {
                let status: String
                let workspace: String
                let web_erp_available: Bool
            }
            let ok: Bool
            let data: Info
        }
        guard let health = try? JSONDecoder().decode(Health.self, from: response),
              health.ok, health.data.status == "ok", health.data.web_erp_available,
              health.data.workspace.hasPrefix("/"),
              FolderPath.standard(health.data.workspace) == FolderPath.standard(workspace)
        else { return .occupied }
        return .matching
    }

    private static func probe(port: Int, workspace: String) async -> Server {
        let url = URL(string: "http://127.0.0.1:\(port)/api/health")!
        let request = URLRequest(url: url, cachePolicy: .reloadIgnoringLocalCacheData, timeoutInterval: 0.8)
        do {
            let (data, response) = try await URLSession.shared.data(for: request, delegate: LocalProbe())
            guard response.url == url, (response as? HTTPURLResponse)?.statusCode == 200 else { return .occupied }
            return identify(data, workspace: workspace)
        } catch let error as URLError where error.code == .cannotConnectToHost {
            return .absent
        } catch {
            return .occupied
        }
    }

    static func browserURL(port: Int, section: ErpSection) -> URL {
        URL(string: "http://127.0.0.1:\(port)/#\(section.route)")!
    }

    /// Another project may already have its browser open. Leave its server and tabs intact.
    @discardableResult
    public static func openWorkbench(workspace: String, port: Int = defaultPort, section: ErpSection = .overview) async -> Outcome {
        let folder = URL(fileURLWithPath: workspace, isDirectory: true)
        if FolderPath.isCompanyFolder(folder) { return .privateCompany }
        var port = (1...65535).contains(port) ? port : defaultPort
        var server = await probe(port: port, workspace: workspace)
        for _ in 0..<4 where server == .occupied && port < 65535 {
            port += 1
            server = await probe(port: port, workspace: workspace)
        }
        let url = browserURL(port: port, section: section)
        let manual = Outcome.needsManualLaunch(url: url, command: serveCommand(workspace: workspace, port: port))
        guard server == .matching, !Task.isCancelled, NSWorkspace.shared.open(url) else { return manual }
        return .opened(url)
    }
}

private final class LocalProbe: NSObject, URLSessionTaskDelegate {
    func urlSession(
        _ session: URLSession, task: URLSessionTask, willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest
    ) async -> URLRequest? { nil }
}
