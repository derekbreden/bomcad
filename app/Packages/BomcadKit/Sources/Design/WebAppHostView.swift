import AppKit
import Engine
import PDFKit
import SwiftUI
import UniformTypeIdentifiers
import WebKit

/// Which unified web-app area is mounted inside `WebAppHostView`.
public enum WebAppArea: String, Hashable, Sendable {
    case operations
    case books
}

/// Shared ergonomic density setting synchronized between native macOS chrome and `web/app`.
public enum WebAppDensity: String, CaseIterable, Identifiable, Hashable, Sendable {
    case comfortable
    case dense

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .comfortable: "Comfortable"
        case .dense: "Dense"
        }
    }
}

/// Shared appearance preference synchronized between native macOS chrome and `web/app`.
public enum WebAppAppearance: String, CaseIterable, Identifiable, Hashable, Sendable {
    case light
    case dark
    case system

    public var id: String { rawValue }

    public var label: String {
        switch self {
        case .light: "Light"
        case .dark: "Dark"
        case .system: "System"
        }
    }

    public var symbol: String {
        switch self {
        case .light: "☀"
        case .dark: "☾"
        case .system: "◐"
        }
    }

    public var colorScheme: ColorScheme? {
        switch self {
        case .light: .light
        case .dark: .dark
        case .system: nil
        }
    }
}

/// Configuration for hosting the unified `web/app` bundle over the in-process `/api/v2/*` bridge.
public struct WebAppHostConfig: Equatable, Sendable {
    public let area: WebAppArea
    public let route: String
    public let workspacePath: String?
    public let dataDir: String?
    public let tenantSlug: String?
    public let linkedProjectRoot: String?
    public let dark: Bool
    public let density: WebAppDensity

    public init(
        area: WebAppArea,
        route: String,
        workspacePath: String? = nil,
        dataDir: String? = nil,
        tenantSlug: String? = nil,
        linkedProjectRoot: String? = nil,
        dark: Bool,
        density: WebAppDensity
    ) {
        self.area = area
        self.route = route
        self.workspacePath = workspacePath
        self.dataDir = dataDir
        self.tenantSlug = tenantSlug
        self.linkedProjectRoot = linkedProjectRoot
        self.dark = dark
        self.density = density
    }
}

/// Native PDF sheet rendered when `web/app` previews a generated `/api/v2` PDF document.
public struct WebAppPDFDocument: Identifiable {
    public let id = UUID()
    public let title: String
    public let document: PDFDocument
    public let data: Data

    @MainActor
    public func save() {
        let panel = NSSavePanel()
        panel.allowedContentTypes = [.pdf]
        let base = title.hasSuffix(".pdf") ? title : "\(title).pdf"
        panel.nameFieldStringValue = base
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            try data.write(to: url, options: .atomic)
        } catch {
            NSAlert(error: error).runModal()
        }
    }
}

/// Clean, thin WebKit host mounting the unified `web/app/dist` bundle (or its fallback) for both
/// Operations and Books, forwarding `/api/v2/*` fetches (including base64 PDFs and ZIPs), theme,
/// density, and `bomcad://` deep links in-process with zero open TCP ports.
public struct WebAppHostView: View {
    private let config: WebAppHostConfig
    private let requests: Requests
    private let assets: URL?
    private let onNavigate: (@MainActor (String) -> Void)?
    private let onOpenDeepLink: (@MainActor (String) -> Void)?
    private let onOpenPart: (@MainActor (String) -> Void)?

    @State private var previewPDF: WebAppPDFDocument?
    @State private var failure: String?

    public init(
        config: WebAppHostConfig,
        requests: Requests,
        assets: URL? = Bundle.main.resourceURL?.appending(path: "Operations"),
        onNavigate: (@MainActor (String) -> Void)? = nil,
        onOpenDeepLink: (@MainActor (String) -> Void)? = nil,
        onOpenPart: (@MainActor (String) -> Void)? = nil
    ) {
        self.config = config
        self.requests = requests
        self.assets = assets
        self.onNavigate = onNavigate
        self.onOpenDeepLink = onOpenDeepLink
        self.onOpenPart = onOpenPart
    }

    public var body: some View {
        Group {
            if let failure {
                ContentUnavailableView {
                    Label("Couldn’t open \(config.area == .books ? "Books" : "Operations")", systemImage: "exclamationmark.triangle")
                } description: {
                    Text(failure)
                } actions: {
                    Button("Try Again") { self.failure = nil }
                }
            } else {
                WebAppRepresentable(
                    config: config,
                    requests: requests,
                    assets: assets,
                    onNavigate: onNavigate,
                    onOpenDeepLink: onOpenDeepLink,
                    onOpenPart: onOpenPart,
                    previewPDF: $previewPDF,
                    failure: $failure
                )
            }
        }
        .sheet(item: $previewPDF) { pdf in
            VStack(spacing: 0) {
                HStack {
                    Text(pdf.title).font(.headline)
                    Spacer()
                    Button("Save PDF…") { pdf.save() }
                    Button("Done") { previewPDF = nil }.keyboardShortcut(.cancelAction)
                }
                .padding()
                Divider()
                WebAppPDFKitView(document: pdf.document)
            }
            .frame(minWidth: 620, minHeight: 540)
        }
    }
}

private struct WebAppPDFKitView: NSViewRepresentable {
    let document: PDFDocument

    func makeNSView(context: Context) -> PDFView {
        let view = PDFView()
        view.document = document
        view.autoScales = true
        return view
    }

    func updateNSView(_ nsView: PDFView, context: Context) {}
}

private struct WebAppRepresentable: NSViewRepresentable {
    let config: WebAppHostConfig
    let requests: Requests
    let assets: URL?
    let onNavigate: (@MainActor (String) -> Void)?
    let onOpenDeepLink: (@MainActor (String) -> Void)?
    let onOpenPart: (@MainActor (String) -> Void)?
    @Binding var previewPDF: WebAppPDFDocument?
    @Binding var failure: String?

    func makeCoordinator() -> WebAppBridge {
        WebAppBridge(
            config: config,
            requests: requests,
            assets: assets,
            onNavigate: onNavigate,
            onOpenDeepLink: onOpenDeepLink,
            onOpenPart: onOpenPart,
            onPreviewPDF: { previewPDF = $0 },
            onFailure: { failure = $0 }
        )
    }

    func makeNSView(context: Context) -> WKWebView {
        context.coordinator.makeWebView()
    }

    func updateNSView(_ webView: WKWebView, context: Context) {
        context.coordinator.update(webView, config: config)
    }

    static func dismantleNSView(_ webView: WKWebView, coordinator: WebAppBridge) {
        coordinator.close()
        webView.stopLoading()
        webView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.primaryHandler, contentWorld: .page)
        webView.configuration.userContentController.removeScriptMessageHandler(forName: WebAppBridge.legacyHandler, contentWorld: .page)
    }
}

/// In-process WebKit bridge serving the staged `web/app` bundle over `bomcad-app://` and
/// `bomcad-operations://` and dispatching `/api/v2/*` calls through `v2.request`.
@MainActor
public final class WebAppBridge: NSObject, WKScriptMessageHandlerWithReply, WKURLSchemeHandler, WKNavigationDelegate {
    public static let appScheme = "bomcad-app"
    public static let operationsScheme = "bomcad-operations"
    public static let primaryHandler = "bomcadApp"
    public static let legacyHandler = "operations"

    private static let allowedSchemes: Set<String> = [appScheme, operationsScheme]
    private static let mimeTypes: [String: String] = [
        "html": "text/html; charset=utf-8",
        "js": "text/javascript; charset=utf-8",
        "mjs": "text/javascript; charset=utf-8",
        "css": "text/css; charset=utf-8",
        "json": "application/json; charset=utf-8",
        "webmanifest": "application/manifest+json; charset=utf-8",
        "map": "application/json; charset=utf-8",
        "svg": "image/svg+xml",
        "png": "image/png",
        "jpg": "image/jpeg",
        "jpeg": "image/jpeg",
        "webp": "image/webp",
        "ico": "image/x-icon",
        "woff": "font/woff",
        "woff2": "font/woff2",
        "ttf": "font/ttf",
        "wasm": "application/wasm",
    ]

    private var config: WebAppHostConfig
    private let requests: Requests
    private let assets: URL?
    private let onNavigate: (@MainActor (String) -> Void)?
    private let onOpenDeepLink: (@MainActor (String) -> Void)?
    private let onOpenPart: (@MainActor (String) -> Void)?
    private let onPreviewPDF: @MainActor (WebAppPDFDocument) -> Void
    private let onFailure: @MainActor (String) -> Void
    private var closed = false

    public init(
        config: WebAppHostConfig,
        requests: Requests,
        assets: URL? = Bundle.main.resourceURL?.appending(path: "Operations"),
        onNavigate: (@MainActor (String) -> Void)? = nil,
        onOpenDeepLink: (@MainActor (String) -> Void)? = nil,
        onOpenPart: (@MainActor (String) -> Void)? = nil,
        onPreviewPDF: @escaping @MainActor (WebAppPDFDocument) -> Void,
        onFailure: @escaping @MainActor (String) -> Void
    ) {
        self.config = config
        self.requests = requests
        self.assets = assets
        self.onNavigate = onNavigate
        self.onOpenDeepLink = onOpenDeepLink
        self.onOpenPart = onOpenPart
        self.onPreviewPDF = onPreviewPDF
        self.onFailure = onFailure
    }

    public func close() {
        closed = true
    }

    private static let nativeEmbedBootstrapScript = #"""
    (() => {
      if (location.protocol !== "bomcad-app:" && location.protocol !== "bomcad-operations:") {
        return;
      }
      document.documentElement.dataset.embed = "native";
      const STYLE_ID = "bomcad-native-embed-style";
      const CSS = `
        :root[data-embed="native"] {
          --topbar-height: 0px;
          --sidebar-width: 0px;
        }
        :root[data-embed="native"] .topbar,
        :root[data-embed="native"] .sidebar {
          display: none !important;
        }
        :root[data-embed="native"] .app-shell {
          grid-template-rows: minmax(0, 1fr) !important;
          grid-template-columns: minmax(0, 1fr) var(--inspector-width) !important;
          height: 100vh !important;
          width: 100% !important;
        }
        :root[data-embed="native"] .app-shell.inspector-closed {
          grid-template-columns: minmax(0, 1fr) !important;
        }
        @media (max-width: 1023px) {
          :root[data-embed="native"] .app-shell {
            grid-template-columns: minmax(0, 1fr) !important;
          }
          :root[data-embed="native"] .inspector {
            top: 0 !important;
          }
        }
      `;
      const ensureStyle = () => {
        document.documentElement.dataset.embed = "native";
        if (document.getElementById(STYLE_ID)) return;
        const style = document.createElement("style");
        style.id = STYLE_ID;
        style.textContent = CSS;
        (document.head || document.documentElement).appendChild(style);
      };
      ensureStyle();
      if (document.readyState === "loading") {
        document.addEventListener("DOMContentLoaded", ensureStyle, { once: true });
      }
    })();
    """#

    public func makeWebView() -> WKWebView {
        let configuration = WKWebViewConfiguration()
        configuration.websiteDataStore = .default()
        configuration.setURLSchemeHandler(self, forURLScheme: Self.appScheme)
        configuration.setURLSchemeHandler(self, forURLScheme: Self.operationsScheme)
        configuration.userContentController.addUserScript(
            WKUserScript(
                source: Self.nativeEmbedBootstrapScript,
                injectionTime: .atDocumentStart,
                forMainFrameOnly: true
            )
        )
        configuration.userContentController.addScriptMessageHandler(self, contentWorld: .page, name: Self.primaryHandler)
        configuration.userContentController.addScriptMessageHandler(self, contentWorld: .page, name: Self.legacyHandler)

        let webView = WKWebView(frame: .zero, configuration: configuration)
        webView.navigationDelegate = self
        webView.setValue(false, forKey: "drawsBackground")

        let scheme = config.area == .operations ? Self.operationsScheme : Self.appScheme
        var components = URLComponents()
        components.scheme = scheme
        components.host = "app"
        components.path = "/index.html"
        var queryItems = [
            URLQueryItem(name: "embed", value: "native"),
            URLQueryItem(name: "area", value: config.area.rawValue),
            URLQueryItem(name: "theme", value: config.dark ? "dark" : "light"),
            URLQueryItem(name: "density", value: config.density.rawValue),
        ]
        if let tenant = config.tenantSlug, !tenant.isEmpty {
            queryItems.append(URLQueryItem(name: "tenant", value: tenant))
        }
        components.queryItems = queryItems
        components.fragment = config.route
        if let url = components.url {
            webView.load(URLRequest(url: url))
        }
        return webView
    }

    public func update(_ webView: WKWebView, config next: WebAppHostConfig) {
        let previous = config
        config = next
        if previous.dark != next.dark || previous.density != next.density {
            webView.callAsyncJavaScript(
                "window.setDisplay?.(theme, density)",
                arguments: [
                    "theme": next.dark ? "dark" : "light",
                    "density": next.density.rawValue,
                ],
                in: nil,
                in: .page,
                completionHandler: nil
            )
        }
        if previous.area != next.area || previous.route != next.route || previous.tenantSlug != next.tenantSlug
            || previous.workspacePath != next.workspacePath || previous.dataDir != next.dataDir
        {
            webView.callAsyncJavaScript(
                "window.setBomcadRoute?.(detail)",
                arguments: ["detail": contextPayload()],
                in: nil,
                in: .page,
                completionHandler: nil
            )
        }
    }

    private func contextPayload() -> [String: String] {
        [
            "embed": "native",
            "area": config.area.rawValue,
            "route": config.route,
            "workspace": config.workspacePath ?? "",
            "dataDir": config.dataDir ?? "",
            "tenant": config.tenantSlug ?? "",
            "theme": config.dark ? "dark" : "light",
            "density": config.density.rawValue,
            "linkedProjectRoot": config.linkedProjectRoot ?? "",
        ]
    }

    private func isAppOrigin(_ url: URL?) -> Bool {
        guard let url, let scheme = url.scheme else { return false }
        return Self.allowedSchemes.contains(scheme) && url.host == "app"
    }

    // MARK: WKNavigationDelegate

    public func webView(
        _ webView: WKWebView, decidePolicyFor navigationAction: WKNavigationAction
    ) async -> WKNavigationActionPolicy {
        if let url = navigationAction.request.url, url.scheme == "bomcad" {
            onOpenDeepLink?(url.absoluteString)
            return .cancel
        }
        guard navigationAction.targetFrame?.isMainFrame == true, isAppOrigin(navigationAction.request.url) else {
            return .cancel
        }
        return .allow
    }

    public func webView(
        _ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: Error
    ) {
        if (error as NSError).code != NSURLErrorCancelled {
            onFailure(error.localizedDescription)
        }
    }

    public func webViewWebContentProcessDidTerminate(_ webView: WKWebView) {
        onFailure("The workspace view stopped responding.")
    }

    // MARK: WKURLSchemeHandler

    public func webView(_ webView: WKWebView, start task: WKURLSchemeTask) {
        guard let url = task.request.url, isAppOrigin(url), let assets,
              !url.pathComponents.contains("..")
        else {
            task.didFailWithError(URLError(.badURL))
            return
        }

        let root = assets.resolvingSymlinksInPath()
        let rawRel = url.path.hasPrefix("/") ? String(url.path.dropFirst()) : url.path
        let relative = rawRel.isEmpty ? "index.html" : rawRel
        let candidate = root.appending(path: relative).resolvingSymlinksInPath()

        let resolved: URL
        if candidate.path.hasPrefix(root.path + "/"),
           FileManager.default.fileExists(atPath: candidate.path),
           !candidate.hasDirectoryPath
        {
            resolved = candidate
        } else if (relative as NSString).pathExtension.isEmpty {
            // SPA fallback so history-API routes resolve cleanly to index.html.
            resolved = root.appending(path: "index.html").resolvingSymlinksInPath()
        } else {
            task.didFailWithError(URLError(.fileDoesNotExist))
            return
        }

        let ext = resolved.pathExtension.lowercased()
        guard resolved.path.hasPrefix(root.path + "/"),
              let mime = Self.mimeTypes[ext],
              let data = try? Data(contentsOf: resolved),
              let response = HTTPURLResponse(
                url: url,
                statusCode: 200,
                httpVersion: nil,
                headerFields: [
                    "Content-Type": mime,
                    "Access-Control-Allow-Origin": "*",
                    "Cache-Control": "no-store",
                ]
              )
        else {
            task.didFailWithError(URLError(.fileDoesNotExist))
            return
        }

        task.didReceive(response)
        task.didReceive(data)
        task.didFinish()
    }

    public func webView(_ webView: WKWebView, stop task: WKURLSchemeTask) {}

    // MARK: WKScriptMessageHandlerWithReply

    private struct V2BridgeReply: Decodable, Sendable {
        let status: Int
        let contentType: String?
        let contentDisposition: String?
        let sha256: String?
        let odataVersion: String?
        let headers: [String: String]?
        let body: String
    }

    public func userContentController(
        _ userContentController: WKUserContentController,
        didReceive message: WKScriptMessage,
        replyHandler: @escaping @MainActor (Any?, String?) -> Void
    ) {
        guard !closed, message.frameInfo.isMainFrame, isAppOrigin(message.frameInfo.request.url),
              let input = message.body as? [String: Any]
        else {
            replyHandler(nil, "The workspace has changed.")
            return
        }
        Task {
            do {
                let result = try await handle(input)
                replyHandler(result, nil)
            } catch {
                replyHandler(nil, String(describing: error))
            }
        }
    }

    private func handle(_ input: [String: Any]) async throws -> [String: Any] {
        guard !closed else { throw URLError(.cancelled) }
        guard let type = input["type"] as? String else { throw URLError(.badURL) }

        switch type {
        case "context":
            return contextPayload()

        case "navigate":
            if let route = input["route"] as? String, !route.isEmpty {
                onNavigate?(route)
            }
            return [:]

        case "deepLink":
            if let url = input["url"] as? String, url.hasPrefix("bomcad:") {
                onOpenDeepLink?(url)
            }
            return [:]

        case "openPart":
            if let partId = input["partId"] as? String, !partId.isEmpty {
                onOpenPart?(partId)
            }
            return [:]

        case "previewPDF":
            guard let b64 = input["body"] as? String,
                  let data = Data(base64Encoded: b64),
                  let doc = PDFDocument(data: data)
            else {
                throw EngineError(code: "bad_request", message: "The PDF could not be opened.")
            }
            let title = (input["title"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "Document"
            onPreviewPDF(WebAppPDFDocument(title: title, document: doc, data: data))
            return [:]

        case "saveDownload":
            guard let b64 = input["body"] as? String, let data = Data(base64Encoded: b64) else {
                throw EngineError(code: "bad_request", message: "The download payload was invalid.")
            }
            let filename = (input["filename"] as? String).flatMap { $0.isEmpty ? nil : $0 } ?? "download.bin"
            let contentType = input["contentType"] as? String ?? "application/octet-stream"
            saveBinaryDownload(data: data, filename: filename, contentType: contentType)
            return [:]

        case "v2Request":
            guard let path = input["path"] as? String,
                  path == "/api/v2" || path.hasPrefix("/api/v2/")
            else {
                throw EngineError(code: "forbidden", message: "Only /api/v2/* requests are allowed.")
            }
            let method = (input["method"] as? String ?? "GET").uppercased()
            var args: [String: JSONValue] = [
                "method": .string(method),
                "path": .string(path),
                "use_local_owner": .bool(true),
            ]
            if let dataDir = config.dataDir, !dataDir.isEmpty {
                args["data_dir"] = .string(dataDir)
            } else if let workspace = config.workspacePath, !workspace.isEmpty {
                args["workspace"] = .string(workspace)
            }
            if let body = input["body"] as? String, !body.isEmpty {
                args["body"] = .string(body)
            } else if let bodyB64 = input["bodyBase64"] as? String, !bodyB64.isEmpty {
                args["body_base64"] = .string(bodyB64)
            }
            if let rawHeaders = input["headers"] as? [String: String], !rawHeaders.isEmpty {
                var clean: [String: JSONValue] = [:]
                for (k, v) in rawHeaders where !k.lowercased().hasPrefix("x-bomcad-") {
                    clean[k] = .string(v)
                }
                if !clean.isEmpty {
                    args["headers"] = .object(clean)
                }
            }
            let reply: V2BridgeReply = try await requests.call("v2.request", args)
            var out: [String: Any] = [
                "status": reply.status,
                "contentType": reply.contentType ?? "application/octet-stream",
                "body": reply.body,
                "headers": reply.headers ?? [:],
            ]
            if let cd = reply.contentDisposition { out["contentDisposition"] = cd }
            if let sha = reply.sha256 { out["sha256"] = sha }
            if let odata = reply.odataVersion { out["odataVersion"] = odata }
            return out

        default:
            throw URLError(.badURL)
        }
    }

    private func saveBinaryDownload(data: Data, filename: String, contentType: String) {
        let panel = NSSavePanel()
        panel.nameFieldStringValue = filename
        if contentType.contains("application/pdf") || filename.hasSuffix(".pdf") {
            panel.allowedContentTypes = [.pdf]
        } else if contentType.contains("application/zip") || filename.hasSuffix(".zip") {
            panel.allowedContentTypes = [.zip]
        } else if filename.hasSuffix(".gz") || contentType.contains("gzip") {
            panel.allowedContentTypes = [UTType(filenameExtension: "gz") ?? .gzip]
        } else if filename.hasSuffix(".csv") {
            panel.allowedContentTypes = [.commaSeparatedText]
        } else {
            panel.allowedContentTypes = [.data]
        }
        guard panel.runModal() == .OK, let url = panel.url else { return }
        do {
            try data.write(to: url, options: .atomic)
        } catch {
            NSAlert(error: error).runModal()
        }
    }
}
