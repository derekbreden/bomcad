import AppKit
import Design
import Engine
import PDFKit
import SwiftUI
import WebKit

/// A revision request is scoped to the selected part and never changes the Operations role.
public struct RevisionRequestsPanel: View {
    private let part: String
    private let project: String
    @State private var model: ErpWorkbenchModel
    @State private var started = false
    @Environment(\.dismiss) private var dismiss
    @Environment(\.colorScheme) private var scheme

    public init(tab: TabModel, part: String) {
        self.part = part
        project = tab.project.name
        _model = State(initialValue: ErpWorkbenchModel(workspacePath: tab.project.root, requests: .engine(tab.engine)))
    }

    public var body: some View {
        VStack(spacing: 0) {
            HStack {
                VStack(alignment: .leading, spacing: 3) {
                    Text("Revision requests").font(.title2.weight(.semibold))
                    Text("\(project) · \(part)").foregroundStyle(.secondary).textSelection(.enabled)
                }
                Spacer()
                if started { Label("Engineer", systemImage: "person.badge.key").foregroundStyle(.secondary) }
                Button(started ? "Done" : "Cancel") { dismiss() }.keyboardShortcut(.cancelAction)
            }
            .padding()
            Divider()
            if started {
                OperationsPage(model: model, dark: scheme == .dark, revisionPart: part)
            } else {
                ContentUnavailableView {
                    Label("Open as Engineer?", systemImage: "text.bubble")
                } description: {
                    Text("This requires access to the whole project. You can review requests and proposals for this part, add a request, or record a decision in the project queue. Project model and source files stay untouched.")
                    if model.needsLedgerIndex {
                        Text("Opening this workspace will also prepare its ledger index and checkpoints folder.")
                    }
                    Text(model.workspacePath).font(.callout).textSelection(.enabled)
                } actions: {
                    Button("Open as Engineer") {
                        model.selectedRbacRole = .engineer
                        started = true
                    }
                    .buttonStyle(.borderedProminent)
                }
            }
        }
        .frame(minWidth: 520, idealWidth: 720, maxWidth: 920, minHeight: 420, idealHeight: 580, maxHeight: 850)
    }
}

/// Hosts the shared content column. Navigation, files and write approval stay in the Mac window.
struct OperationsPage: View {
    let model: ErpWorkbenchModel
    let dark: Bool
    var revisionPart: String?

    @State private var preview: OperationsPDF?
    @State private var failure: String?

    var body: some View {
        if let failure {
            ContentUnavailableView(
                "Couldn’t open \(revisionPart == nil ? model.section.title : "revision requests")", systemImage: "exclamationmark.triangle",
                description: Text(failure + (revisionPart == nil ? " Choose Refresh to try again." : " Close and reopen the request panel to try again.")))
        } else {
            OperationsWebView(model: model, dark: dark, density: model.density, revisionPart: revisionPart, preview: $preview, failure: $failure)
                .sheet(item: $preview) { pdf in
                    VStack(spacing: 0) {
                        HStack {
                            Text(pdf.title).font(.headline)
                            Spacer()
                            Button("Save PDF…") { pdf.save() }
                            Button("Done") { self.preview = nil }.keyboardShortcut(.cancelAction)
                        }
                        .padding()
                        DocumentPreview(document: pdf.document)
                    }
                    .frame(minWidth: 580, minHeight: 520)
                }
        }
    }
}

struct OperationsPDF: Identifiable {
    let id = UUID()
    let title: String
    let document: PDFDocument
    let data: Data

    @MainActor
    func save() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        panel.nameFieldStringValue = title + ".pdf"
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            // Preserve the source bytes, including any embedded invoice XML.
            try data.write(to: url, options: .atomic)
        } catch {
            NSAlert(error: error).runModal()
        }
    }
}

private struct DocumentPreview: NSViewRepresentable {
    let document: PDFDocument

    func makeNSView(context: Context) -> PDFView {
        let pdf = PDFView()
        pdf.document = document
        pdf.autoScales = true
        return pdf
    }

    func updateNSView(_ nsView: PDFView, context: Context) {}
}

private struct OperationsWebView: NSViewRepresentable {
    let model: ErpWorkbenchModel
    let dark: Bool
    let density: ErpDensity
    let revisionPart: String?
    @Binding var preview: OperationsPDF?
    @Binding var failure: String?

    func makeCoordinator() -> OperationsBridge {
        OperationsBridge(model: model, revisionPart: revisionPart, onPreview: { preview = $0 }, onFailure: { failure = $0 })
    }

    func makeNSView(context: Context) -> WKWebView {
        context.coordinator.makeWebView(dark: dark, density: density)
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        context.coordinator.applyDisplay(webView, dark: dark, density: density)
    }

    static func dismantleNSView(_ webView: WKWebView, coordinator: OperationsBridge) {
        coordinator.close()
        webView.stopLoading()
        webView.configuration.userContentController.removeScriptMessageHandler(forName: "operations", contentWorld: .page)
    }
}

@MainActor
final class OperationsBridge: NSObject, WKScriptMessageHandlerWithReply, WKURLSchemeHandler, WKNavigationDelegate {
    private static let scheme = "bomcad-operations"
    private let pageID = UUID().uuidString
    private let model: ErpWorkbenchModel
    private let revisionPart: String?
    private let section: ErpSection
    private let role: ErpRbacRole
    private let assets: URL?
    private let onPreview: (OperationsPDF) -> Void
    private let onFailure: (String) -> Void
    private var display = ""
    private var closed = false
    private var eventCount: Int?

    init(
        model: ErpWorkbenchModel,
        revisionPart: String? = nil,
        assets: URL? = Bundle.main.resourceURL?.appending(path: "Operations"),
        onPreview: @escaping (OperationsPDF) -> Void,
        onFailure: @escaping (String) -> Void
    ) {
        self.model = model
        self.revisionPart = revisionPart
        self.section = model.section
        self.role = model.pageRole
        self.assets = assets
        self.onPreview = onPreview
        self.onFailure = onFailure
    }

    func close() {
        closed = true
        Task { [requests = model.requests, pageID] in
            _ = try? await requests.call("erp.workbench.close", ["page": .string(pageID)], as: Bool.self)
        }
    }

    func makeWebView(dark: Bool, density: ErpDensity) -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .nonPersistent()
        configuration.setURLSchemeHandler(self, forURLScheme: Self.scheme)
        configuration.userContentController.addScriptMessageHandler(self, contentWorld: .page, name: "operations")
        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = self
        display = displayQuery(dark: dark, density: density)
        let route = revisionPart == nil ? section.route : "revisions"
        let url = URL(string: "\(Self.scheme)://app/index.html?\(display)#\(route)")!
        webView.load(URLRequest(url: url))
        return webView
    }

    private func displayQuery(dark: Bool, density: ErpDensity) -> String {
        "theme=\(dark ? "dark" : "light")&density=\(density.rawValue)"
    }

    func applyDisplay(_ webView: WKWebView, dark: Bool, density: ErpDensity) {
        if revisionPart == nil, section == .overview, let count = model.overview.value?.eventCount {
            if let eventCount, count != eventCount {
                webView.evaluateJavaScript("document.querySelector('#overview-entity-slot')?.dispatchEvent(new Event('change'))")
            }
            eventCount = count
        }
        let query = displayQuery(dark: dark, density: density)
        guard display != query else { return }
        display = query
        webView.callAsyncJavaScript(
            "window.setDisplay?.(theme, density)", arguments: ["theme": dark ? "dark" : "light", "density": density.rawValue],
            in: nil, in: .page, completionHandler: nil)
    }

    private func isPage(_ url: URL?) -> Bool {
        url?.scheme == Self.scheme && url?.host == "app" && url?.path == "/index.html"
    }

    func webView(_ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction) async -> WKNavigationActionPolicy {
        guard navigationAction.targetFrame?.isMainFrame == true, isPage(navigationAction.request.url) else { return .cancel }
        return .allow
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error) {
        if (error as NSError).code != NSURLErrorCancelled { onFailure(error.localizedDescription) }
    }

    func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        onFailure("The page stopped responding.")
    }

    func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        let types = ["js": "text/javascript", "css": "text/css", "html": "text/html"]
        guard let url = task.request.url, url.scheme == Self.scheme, url.host == "app",
              let assets, let mime = types[url.pathExtension],
              !url.pathComponents.contains("..") else {
            task.didFailWithError(URLError(.badURL))
            return
        }
        let root = assets.resolvingSymlinksInPath()
        let file = root.appending(path: String(url.path.dropFirst())).resolvingSymlinksInPath()
        guard file.path.hasPrefix(root.path + "/"), let data = try? Data(contentsOf: file),
              let response = HTTPURLResponse(
                url: url, statusCode: 200, httpVersion: nil,
                headerFields: ["Content-Type": mime + "; charset=utf-8", "Access-Control-Allow-Origin": "*"])
        else {
            task.didFailWithError(URLError(.fileDoesNotExist))
            return
        }
        task.didReceive(response)
        task.didReceive(data)
        task.didFinish()
    }

    func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}

    private struct Reply: Decodable, Sendable {
        let action: String?
        let role: String?
        let status: Int?
        let contentType: String?
        let odataVersion: String?
        let body: String?
    }

    func userContentController(
        _ userContentController: WKUserContentController, didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor (Any?, String?) -> Void
    ) {
        guard !closed, message.frameInfo.isMainFrame, isPage(message.frameInfo.request.url), section == model.section,
              let input = message.body as? [String: String], let webView = message.webView else {
            replyHandler(nil, "The workspace has changed.")
            return
        }
        Task {
            do {
                let result = try await handle(input, webView: webView)
                replyHandler(result, nil)
            } catch {
                replyHandler(nil, String(describing: error))
            }
        }
    }

    private func handle(_ input: [String: String], webView: WKWebView) async throws -> [String: Any] {
        guard !closed, role == model.pageRole else { throw URLError(.cancelled) }
        if let revisionPart {
            guard role == .engineer else {
                throw EngineError(code: "forbidden", message: "Open this part’s revision requests as Engineer.")
            }
            if input["type"] == "context" { return ["role": role.rawValue, "part": revisionPart, "entity": ""] }
            guard input["type"] == "request" else { throw URLError(.badURL) }
        }
        if input["type"] == "context" {
            return ["role": role.rawValue, "entity": section == .overview ? model.historyCompany : ""]
        }
        if input["type"] == "navigate", let target = ErpSection.allCases.first(where: { $0.route == input["route"] }) {
            model.section = target
            return [:]
        }
        if input["type"] == "part", let id = input["id"] {
            model.openPart360(id)
            return [:]
        }
        let path = input["path"] ?? ""
        let pdf = (input["type"] == "previewPDF" || input["type"] == "savePDF") && path.hasPrefix("/api/docs/pdf/")
        guard pdf || input["type"] == "request" else { throw URLError(.badURL) }
        let body = input["body"] ?? ""
        var args: [String: JSONValue] = [
            "workspace": .string(model.workspacePath), "page": .string(pageID),
            "method": .string(pdf ? "GET" : input["method"] ?? ""), "path": .string(path), "body": .string(body),
            "role": .string(role.rawValue),
        ]
        if let revisionPart { args["revision_part"] = .string(revisionPart) }
        var reply: Reply = try await model.requests.call("erp.workbench", args)
        if let action = reply.action {
            guard section == model.section, role == model.pageRole, reply.role == role.rawValue,
                  let window = webView.window,
                  await confirm(action: action, path: path, body: body, window: window),
                  !closed, section == model.section, role == model.pageRole, webView.window === window else {
                throw EngineError(code: "cancelled", message: "No changes were recorded.")
            }
            args["confirm"] = .string(role.rawValue)
            reply = try await model.requests.call("erp.workbench", args)
            if revisionPart == nil, reply.status == 200 { await model.loadOverview(refresh: true) }
        }
        guard let status = reply.status, let encoded = reply.body else { throw URLError(.cannotParseResponse) }
        if pdf {
            guard status == 200, let data = Data(base64Encoded: encoded), let document = PDFDocument(data: data) else {
                throw EngineError(code: "unavailable", message: "This PDF is unavailable in the current workspace.")
            }
            let kind = (path as NSString).lastPathComponent
            let title = kind == "traveler" ? "Shop floor traveler" : kind.replacingOccurrences(of: "-", with: " ").capitalized
            let file = OperationsPDF(title: title, document: document, data: data)
            if input["type"] == "savePDF" { file.save() } else { onPreview(file) }
            return [:]
        }
        var result: [String: Any] = [
            "status": status, "body": encoded, "contentType": reply.contentType ?? "application/octet-stream",
        ]
        result["odataVersion"] = reply.odataVersion
        return result
    }

    private func confirm(action: String, path: String, body: String, window: NSWindow) async -> Bool {
        let alert = NSAlert()
        alert.messageText = action + "?"
        let roleName = role.displayName
        alert.informativeText = revisionPart == nil
            ? "Record this change as \(roleName) in \(model.workspacePath)?"
            : "Record this revision decision as \(roleName) in \(model.workspacePath)/.bomcad? Project source files will not be modified."
        if let fields = try? JSONSerialization.jsonObject(with: Data(body.utf8)) as? [String: Any] {
            let scroll = NSTextView.scrollableTextView()
            scroll.frame.size = NSSize(width: 400, height: 146)
            if let text = scroll.documentView as? NSTextView {
                text.isEditable = false
                text.font = .systemFont(ofSize: NSFont.systemFontSize)
                text.textContainerInset = NSSize(width: 6, height: 6)
                let components = path.split(separator: "/")
                let target = components.count == 5 ? String(components[3]).removingPercentEncoding : nil
                let prefix = target.map { "Record  \($0)\n" } ?? ""
                text.string = prefix + fields.keys.sorted().map { key in
                    "\(key.replacingOccurrences(of: "_", with: " ").capitalized)  \(fields[key]!)"
                }.joined(separator: "\n")
            }
            alert.accessoryView = scroll
        }
        alert.addButton(withTitle: "Cancel")
        alert.addButton(withTitle: action)
        return await alert.beginSheetModal(for: window) == .alertSecondButtonReturn
    }
}
