import Foundation
import Testing
@testable import Places

@MainActor
struct ErpBrowserLauncherTests {
    @Test func onlyOpensTheActiveWorkspace() throws {
        func response(path: String, web: Bool = true) throws -> Data {
            try JSONSerialization.data(withJSONObject: [
                "ok": true,
                "data": ["status": "ok", "workspace": path, "workspace_name": "Shop", "web_erp_available": web],
            ])
        }
        let folder = FileManager.default.temporaryDirectory.appending(path: "Shop-\(UUID())")
        let alias = folder.appendingPathExtension("alias")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        try FileManager.default.createSymbolicLink(at: alias, withDestinationURL: folder)
        defer { try? FileManager.default.removeItem(at: alias) }
        let root = folder.path(percentEncoded: false)
        #expect(ErpBrowserLauncher.identify(try response(path: alias.path(percentEncoded: false)), workspace: root) == .matching)
        #expect(ErpBrowserLauncher.identify(try response(path: "/tmp/Another/Shop"), workspace: root) == .occupied)
        #expect(ErpBrowserLauncher.identify(try response(path: root, web: false), workspace: root) == .occupied)
        #expect(ErpBrowserLauncher.identify(Data("{}".utf8), workspace: root) == .occupied)
        #expect(ErpBrowserLauncher.identify(Data("unrelated service".utf8), workspace: root) == .occupied)
    }

    @Test func doesNotServeAPrivateCompany() async throws {
        let folder = FileManager.default.temporaryDirectory.appending(path: "Company-\(UUID())")
        try FileManager.default.createDirectory(at: folder, withIntermediateDirectories: true)
        defer { try? FileManager.default.removeItem(at: folder) }
        try Data().write(to: folder.appending(path: "vault.json"))
        try Data().write(to: folder.appending(path: "server.sqlite"))
        let result = await ErpBrowserLauncher.openWorkbench(workspace: folder.path(percentEncoded: false))
        #expect(result == .privateCompany)
    }

    @Test func opensCurrentSectionOnLoopback() {
        for section in ErpSection.allCases {
            let url = ErpBrowserLauncher.browserURL(port: 3481, section: section)
            #expect(url.host() == "127.0.0.1")
            #expect(url.port == 3481)
            #expect(url.fragment == section.route)
        }
    }

    @Test func manualCommandKeepsTheWholeFolderName() {
        let command = ErpBrowserLauncher.serveCommand(workspace: "/Users/Owner's $ Shop", port: 8081)
        #expect(command == #"bomcad serve --host 127.0.0.1 --workspace '/Users/Owner'\''s $ Shop' --port 8081"#)
    }
}
