import AVFoundation
import Foundation
import Observation
import UIKit
import WebKit
import BomcadMobileCore

/// Manages an origin-constrained `WKWebView` backed by a persistent, per-server/tenant
/// `WKWebsiteDataStore` so the unified `web/app` PWA's `IndexedDB` offline queue
/// (field visits, photo receipts, warehouse scans) and Service Worker caches survive
/// app backgrounding, restarts, and airplane mode.
///
/// Security invariants:
/// - Navigation, redirects, subframes, `target="_blank"`, downloads, and both JS bridge
///   channels (`bomcadBridge`, `bomcadNative`) are strictly confined to `server.origin`.
/// - Persistent data stores are isolated per server origin + tenant slug via iOS 17+
///   `WKWebsiteDataStore(forIdentifier:)` (with `.default()` fallback).
/// - Handles server exports (`WKDownloadDelegate`) and JS Blob downloads into an isolated
///   session export vault for native Quick Look / Files / Share handling.
@MainActor
@Observable
final class BomcadWebViewController: NSObject {
    let server: ValidatedServerURL
    let dataStore: WKWebsiteDataStore
    let focused3DViewport: Bool

    private(set) var webView: WKWebView!
    private(set) var isLoading = false
    private(set) var estimatedProgress: Double = 0
    private(set) var canGoBack = false
    private(set) var canGoForward = false
    private(set) var lastLoadError: String?
    private(set) var blockedNavigationNotice: String?

    var onBridgeMessage: ((WebBridgeIncomingMessage) -> Void)?
    var onExportStored: ((ExportedFileItem) -> Void)?
    var onExportFailed: ((String) -> Void)?
    var onSessionCookiesPossiblyUpdated: (() -> Void)?

    private var exportVault: SessionExportVault
    private var activeDownloads: [ObjectIdentifier: PendingDownload] = [:]
    private var activePhotoCoordinator: NativePhotoCaptureCoordinator?
    private var lastLoadedHash: String?
    private var hasInitialLoad = false
    private(set) var desiredBooksCompanySlug: String?
    private(set) var desiredEntityFilter: String?
    private var progressObservation: NSKeyValueObservation?
    private var loadingObservation: NSKeyValueObservation?
    private var canGoBackObservation: NSKeyValueObservation?
    private var canGoForwardObservation: NSKeyValueObservation?

    private struct PendingDownload {
        let id: UUID
        var filename: String
        var mimeType: String
        var destinationURL: URL?
    }

    /// Creates or retrieves the persistent, tenant-isolated `WKWebsiteDataStore` so
    /// `IndexedDB` offline queues and Service Workers survive restarts and airplane mode.
    static func makePersistentDataStore(
        for server: ValidatedServerURL,
        tenantSlug: String? = nil
    ) -> WKWebsiteDataStore {
        if #available(iOS 17.0, *) {
            let identifier = server.persistentDataStoreIdentifier(tenantSlug: tenantSlug)
            return WKWebsiteDataStore(forIdentifier: identifier)
        }
        return WKWebsiteDataStore.default()
    }

    /// Permanently removes a server/tenant's persistent offline cache, cookies, and IndexedDB.
    /// Invoked ONLY when the user explicitly requests "Clear Offline Cache & Sign Out".
    static func purgePersistentDataStore(
        for server: ValidatedServerURL,
        tenantSlug: String? = nil
    ) async {
        if #available(iOS 17.0, *) {
            let identifier = server.persistentDataStoreIdentifier(tenantSlug: tenantSlug)
            try? await WKWebsiteDataStore.remove(forIdentifier: identifier)
        } else {
            let allTypes = WKWebsiteDataStore.allWebsiteDataTypes()
            await WKWebsiteDataStore.default().removeData(ofTypes: allTypes, modifiedSince: .distantPast)
        }
    }

    init(
        server: ValidatedServerURL,
        dataStore: WKWebsiteDataStore? = nil,
        tenantSlug: String? = nil,
        exportVault: SessionExportVault,
        appearance: AppAppearanceMode,
        density: AppDensityMode,
        focused3DViewport: Bool = false
    ) {
        self.server = server
        self.dataStore = dataStore ?? Self.makePersistentDataStore(for: server, tenantSlug: tenantSlug)
        self.exportVault = exportVault
        self.focused3DViewport = focused3DViewport
        super.init()

        let contentController = WKUserContentController()
        let scriptSource = WebChromeInjection.bootstrapScript(
            configuredOrigin: server.origin,
            appearance: appearance,
            density: density,
            focused3DViewport: focused3DViewport
        )
        let script = WKUserScript(
            source: scriptSource,
            injectionTime: .atDocumentStart,
            forMainFrameOnly: true
        )
        contentController.addUserScript(script)
        let weakHandler = WeakScriptMessageHandler(delegate: self)
        contentController.add(weakHandler, name: WebBridgeProtocol.handlerName)
        contentController.add(weakHandler, name: NativeBridgeProtocol.handlerName)

        let config = WKWebViewConfiguration()
        config.websiteDataStore = self.dataStore
        config.userContentController = contentController
        config.allowsInlineMediaPlayback = true
        config.defaultWebpagePreferences.allowsContentJavaScript = true

        let view = WKWebView(frame: .zero, configuration: config)
        view.navigationDelegate = self
        view.uiDelegate = self
        view.allowsBackForwardNavigationGestures = !focused3DViewport
        view.isOpaque = false
        view.backgroundColor = .systemBackground
        view.scrollView.contentInsetAdjustmentBehavior = .automatic
        self.webView = view

        observeWebView()
    }

    deinit {
        // KVO tokens automatically invalidate on deallocation.
    }

    func tearDown() {
        webView?.stopLoading()
        webView?.configuration.userContentController.removeScriptMessageHandler(forName: WebBridgeProtocol.handlerName)
        webView?.configuration.userContentController.removeScriptMessageHandler(forName: NativeBridgeProtocol.handlerName)
        webView?.navigationDelegate = nil
        webView?.uiDelegate = nil
        activePhotoCoordinator = nil
        progressObservation = nil
        loadingObservation = nil
        canGoBackObservation = nil
        canGoForwardObservation = nil
    }

    func load(hash: String, forceReload: Bool = false, preferOfflineCache: Bool = false) {
        let normalizedHash = hash.hasPrefix("#") ? hash : "#\(hash)"
        blockedNavigationNotice = nil
        lastLoadError = nil

        if hasInitialLoad, !forceReload,
           let currentURL = webView.url,
           ServerURLPolicy.isSameOrigin(currentURL, as: server)
        {
            if lastLoadedHash == normalizedHash {
                syncQueuedContext(forHash: normalizedHash)
                return
            }
            lastLoadedHash = normalizedHash
            webView.evaluateJavaScript(WebChromeInjection.navigateHashJS(normalizedHash)) { _, _ in }
            syncQueuedContext(forHash: normalizedHash)
            return
        }

        guard let targetURL = ServerURLPolicy.workbenchURL(forHash: normalizedHash, on: server) else {
            lastLoadError = "Could not resolve workbench URL on \(server.origin.displayString)."
            return
        }
        lastLoadedHash = normalizedHash
        hasInitialLoad = true
        var request = URLRequest(url: targetURL)
        // Preserve Service Worker / persistent HTTP cache so offline field sync boots in airplane mode.
        request.cachePolicy = preferOfflineCache ? .returnCacheDataElseLoad : .useProtocolCachePolicy
        webView.load(request)
    }

    func reload() {
        blockedNavigationNotice = nil
        lastLoadError = nil
        if webView.url == nil {
            load(hash: lastLoadedHash ?? "#overview", forceReload: true)
        } else {
            webView.reload()
        }
    }

    func goBack() {
        if webView.canGoBack { webView.goBack() }
    }

    func goForward() {
        if webView.canGoForward { webView.goForward() }
    }

    func selectBooksCompany(_ slug: String) {
        let trimmed = slug.trimmingCharacters(in: .whitespacesAndNewlines)
        desiredBooksCompanySlug = trimmed.isEmpty ? nil : trimmed
        guard !trimmed.isEmpty, hasInitialLoad else { return }
        webView.evaluateJavaScript(WebChromeInjection.selectBooksCompanyJS(trimmed)) { _, _ in }
    }

    func selectEntityFilter(_ companyCode: String) {
        let trimmed = companyCode.trimmingCharacters(in: .whitespacesAndNewlines)
        desiredEntityFilter = trimmed
        guard hasInitialLoad else { return }
        webView.evaluateJavaScript(WebChromeInjection.selectEntityFilterJS(trimmed)) { _, _ in }
    }

    func syncQueuedContext(forHash hash: String) {
        guard hasInitialLoad else { return }
        let normalized = hash.hasPrefix("#") ? hash : "#\(hash)"
        if normalized == "#books" || normalized.hasPrefix("#books/") || normalized.hasPrefix("#books?") {
            if let slug = desiredBooksCompanySlug, !slug.isEmpty {
                webView.evaluateJavaScript(WebChromeInjection.selectBooksCompanyJS(slug)) { _, _ in }
            }
        } else if !normalized.hasPrefix("#engineering") {
            if let code = desiredEntityFilter {
                webView.evaluateJavaScript(WebChromeInjection.selectEntityFilterJS(code)) { _, _ in }
            }
        }
    }

    func applyDisplay(appearance: AppAppearanceMode, density: AppDensityMode) {
        webView.evaluateJavaScript(
            WebChromeInjection.applyDisplayJS(appearance: appearance, density: density)
        ) { _, _ in }
    }

    func dismissBlockedNotice() {
        blockedNavigationNotice = nil
    }

    private func observeWebView() {
        progressObservation = webView.observe(\.estimatedProgress, options: [.new]) { [weak self] _, change in
            guard let progress = change.newValue else { return }
            Task { @MainActor in self?.estimatedProgress = progress }
        }
        loadingObservation = webView.observe(\.isLoading, options: [.new]) { [weak self] _, change in
            guard let loading = change.newValue else { return }
            Task { @MainActor in self?.isLoading = loading }
        }
        canGoBackObservation = webView.observe(\.canGoBack, options: [.new]) { [weak self] _, change in
            guard let value = change.newValue else { return }
            Task { @MainActor in self?.canGoBack = value }
        }
        canGoForwardObservation = webView.observe(\.canGoForward, options: [.new]) { [weak self] _, change in
            guard let value = change.newValue else { return }
            Task { @MainActor in self?.canGoForward = value }
        }
    }

    // MARK: - `window.bomcadNative` Dispatch

    private func handleNativeBridgeMessage(_ message: WKScriptMessage) {
        guard let body = message.body as? [String: Any] else { return }
        let origin = message.frameInfo.securityOrigin

        let request: NativeBridgeRequest
        do {
            request = try NativeBridgeProtocol.parse(
                body: body,
                isMainFrame: message.frameInfo.isMainFrame,
                senderScheme: origin.`protocol`,
                senderHost: origin.host,
                senderPort: origin.port,
                configuredServer: server
            )
        } catch let error as NativeBridgeError {
            if let rawID = body["id"] as? String, !rawID.isEmpty,
               case .untrustedFrameOrOrigin = error
            {
                // Silently ignore untrusted frames without leaking details.
                return
            }
            if let rawID = body["id"] as? String, !rawID.isEmpty {
                rejectNative(requestID: rawID, code: "INVALID_REQUEST", message: error.localizedDescription)
            }
            return
        } catch {
            return
        }

        switch request {
        case .getPlatformInfo(let requestID):
            let appVersion = (Bundle.main.infoDictionary?["CFBundleShortVersionString"] as? String) ?? "2.4.44"
            let device = UIDevice.current
            let cameraReady = AVCaptureDevice.default(for: .video) != nil
            let info = PlatformInfoResponse(
                platform: "ios",
                isNative: true,
                bridgeVersion: NativeBridgeProtocol.bridgeVersion,
                appVersion: appVersion,
                osVersion: "\(device.systemName) \(device.systemVersion)",
                deviceModel: device.model,
                offlinePersistentStorage: dataStore.isPersistent,
                capabilities: NativeBridgeCapabilities(
                    barcodeScanner: cameraReady,
                    receiptCamera: UIImagePickerController.isSourceTypeAvailable(.camera),
                    photoLibrary: true,
                    localOCR: true,
                    haptics: true
                ),
                supportedBarcodeFormats: BomcadBarcodeFormat.defaultWarehouseFormats
            )
            resolveNative(requestID: requestID, payload: info)

        case .scanBarcode(let requestID, let prompt, let formats):
            guard let presenter = topViewController() else {
                rejectNative(requestID: requestID, code: "PRESENTATION_UNAVAILABLE", message: "No active window available to present barcode scanner.")
                return
            }
            let scanner = BarcodeScannerViewController(prompt: prompt, formats: formats) { [weak self] outcome in
                guard let self else { return }
                switch outcome {
                case .scanned(let result):
                    self.resolveNative(requestID: requestID, payload: result)
                case .cancelled:
                    self.rejectNative(requestID: requestID, code: "CANCELLED", message: "Barcode scan was cancelled.")
                case .failed(let code, let msg):
                    self.rejectNative(requestID: requestID, code: code, message: msg)
                }
            }
            presenter.present(scanner, animated: true)

        case .captureReceiptPhoto(let requestID, let source, let quality, let maxDimension):
            guard let presenter = topViewController() else {
                rejectNative(requestID: requestID, code: "PRESENTATION_UNAVAILABLE", message: "No active window available to present photo capture.")
                return
            }
            let coordinator = NativePhotoCaptureCoordinator(
                quality: quality,
                maxDimension: maxDimension
            ) { [weak self] outcome in
                guard let self else { return }
                self.activePhotoCoordinator = nil
                switch outcome {
                case .captured(let photo):
                    self.resolveNative(requestID: requestID, payload: photo)
                case .cancelled:
                    self.rejectNative(requestID: requestID, code: "CANCELLED", message: "Receipt photo capture was cancelled.")
                case .failed(let code, let msg):
                    self.rejectNative(requestID: requestID, code: code, message: msg)
                }
            }
            activePhotoCoordinator = coordinator
            coordinator.present(from: presenter, source: source)
        }
    }

    private func resolveNative<T: Encodable>(requestID: String, payload: T) {
        do {
            let json = try NativeBridgeProtocol.encodeJSONPayload(payload)
            let js = WebChromeInjection.nativeResolveJS(requestID: requestID, jsonPayload: json)
            webView.evaluateJavaScript(js) { _, _ in }
        } catch {
            rejectNative(requestID: requestID, code: "SERIALIZATION_ERROR", message: error.localizedDescription)
        }
    }

    private func rejectNative(requestID: String, code: String, message: String) {
        let js = WebChromeInjection.nativeRejectJS(requestID: requestID, code: code, message: message)
        webView.evaluateJavaScript(js) { _, _ in }
    }
}

// MARK: - WKScriptMessageHandler

extension BomcadWebViewController: WKScriptMessageHandler {
    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        if message.name == NativeBridgeProtocol.handlerName {
            handleNativeBridgeMessage(message)
            return
        }

        guard message.name == WebBridgeProtocol.handlerName,
              let body = message.body as? [String: Any]
        else {
            return
        }

        let origin = message.frameInfo.securityOrigin
        do {
            let parsed = try WebBridgeProtocol.parse(
                body: body,
                isMainFrame: message.frameInfo.isMainFrame,
                senderScheme: origin.`protocol`,
                senderHost: origin.host,
                senderPort: origin.port,
                configuredServer: server
            )
            switch parsed {
            case .blobDownload(let payload):
                do {
                    let stored = try exportVault.store(
                        data: payload.data,
                        suggestedFilename: payload.filename,
                        mimeType: payload.mimeType
                    )
                    onExportStored?(stored)
                } catch {
                    onExportFailed?(error.localizedDescription)
                }
            case .blobDownloadRejected(let reason):
                onExportFailed?(reason)
            case .bridgeReady(let hash, _):
                let activeHash = hash.isEmpty ? (lastLoadedHash ?? "#overview") : hash
                syncQueuedContext(forHash: activeHash)
                onBridgeMessage?(parsed)
            case .routeChanged(let hash, _):
                lastLoadedHash = hash
                syncQueuedContext(forHash: hash)
                onBridgeMessage?(parsed)
            case .booksCompanyChanged(let companySlug, _):
                if !companySlug.isEmpty {
                    desiredBooksCompanySlug = companySlug
                }
                onBridgeMessage?(parsed)
            case .entityFilterChanged(let companyCode):
                desiredEntityFilter = companyCode
                onBridgeMessage?(parsed)
            default:
                onBridgeMessage?(parsed)
            }
        } catch {
            if case WebBridgeError.blobExceedsLimit = error {
                onExportFailed?(error.localizedDescription)
            } else if case WebBridgeError.invalidBlobEncoding = error {
                onExportFailed?(error.localizedDescription)
            }
        }
    }
}

// MARK: - WKNavigationDelegate

extension BomcadWebViewController: WKNavigationDelegate {
    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationAction: WKNavigationAction,
        decisionHandler: @escaping @MainActor (WKNavigationActionPolicy) -> Void
    ) {
        let isMainFrame = navigationAction.targetFrame?.isMainFrame ?? true
        let decision = WebNavigationPolicy.decideNavigation(
            url: navigationAction.request.url,
            isMainFrame: isMainFrame,
            isDownloadRequest: navigationAction.shouldPerformDownload,
            configuredServer: server
        )

        switch decision {
        case .allow:
            decisionHandler(.allow)
        case .download:
            decisionHandler(.download)
        case .block(let reason):
            if isMainFrame {
                blockedNavigationNotice = reason
            }
            decisionHandler(.cancel)
        }
    }

    func webView(
        _ webView: WKWebView,
        decidePolicyFor navigationResponse: WKNavigationResponse,
        decisionHandler: @escaping @MainActor (WKNavigationResponsePolicy) -> Void
    ) {
        let responseURL = navigationResponse.response.url
        if let responseURL,
           responseURL.absoluteString != "about:blank",
           !ServerURLPolicy.isSameOrigin(responseURL, as: server)
        {
            blockedNavigationNotice = "Blocked response outside \(server.origin.displayString)."
            decisionHandler(.cancel)
            return
        }

        let http = navigationResponse.response as? HTTPURLResponse
        let disposition = http?.value(forHTTPHeaderField: "Content-Disposition")
        if WebNavigationPolicy.shouldDownloadResponse(
            url: responseURL,
            mimeType: navigationResponse.response.mimeType,
            contentDisposition: disposition,
            canShowMIMEType: navigationResponse.canShowMIMEType,
            configuredServer: server
        ) {
            decisionHandler(.download)
            return
        }

        decisionHandler(.allow)
    }

    func webView(_ webView: WKWebView, navigationAction: WKNavigationAction, didBecome download: WKDownload) {
        attachDownload(download)
    }

    func webView(_ webView: WKWebView, navigationResponse: WKNavigationResponse, didBecome download: WKDownload) {
        attachDownload(download)
    }

    func webView(_ webView: WKWebView, didFinish navigation: WKNavigation!) {
        lastLoadError = nil
        syncQueuedContext(forHash: lastLoadedHash ?? "#overview")
        onSessionCookiesPossiblyUpdated?()
    }

    func webView(_ webView: WKWebView, didFail navigation: WKNavigation!, withError error: any Error) {
        handleLoadError(error)
    }

    func webView(_ webView: WKWebView, didFailProvisionalNavigation navigation: WKNavigation!, withError error: any Error) {
        handleLoadError(error)
    }

    private func handleLoadError(_ error: any Error) {
        let nsError = error as NSError
        if nsError.code == NSURLErrorCancelled || (nsError.domain == "WebKitErrorDomain" && nsError.code == 102) {
            return
        }
        lastLoadError = error.localizedDescription
    }

    private func attachDownload(_ download: WKDownload) {
        download.delegate = self
        activeDownloads[ObjectIdentifier(download)] = PendingDownload(
            id: UUID(),
            filename: "bomcad-export",
            mimeType: "application/octet-stream",
            destinationURL: nil
        )
    }
}

// MARK: - WKDownloadDelegate

extension BomcadWebViewController: WKDownloadDelegate {
    func download(
        _ download: WKDownload,
        willPerformHTTPRedirection response: HTTPURLResponse,
        newRequest request: URLRequest,
        decisionHandler: @escaping @MainActor (WKDownload.RedirectPolicy) -> Void
    ) {
        guard let target = request.url, ServerURLPolicy.isSameOrigin(target, as: server) else {
            blockedNavigationNotice = "Blocked download redirect outside \(server.origin.displayString)."
            decisionHandler(.cancel)
            return
        }
        decisionHandler(.allow)
    }

    func download(
        _ download: WKDownload,
        decideDestinationUsing response: URLResponse,
        suggestedFilename: String,
        completionHandler: @escaping @MainActor (URL?) -> Void
    ) {
        if let url = response.url, !ServerURLPolicy.isSameOrigin(url, as: server) {
            blockedNavigationNotice = "Blocked download outside \(server.origin.displayString)."
            completionHandler(nil)
            return
        }

        let key = ObjectIdentifier(download)
        let pending = activeDownloads[key] ?? PendingDownload(
            id: UUID(),
            filename: suggestedFilename,
            mimeType: response.mimeType ?? "application/octet-stream",
            destinationURL: nil
        )
        let mime = response.mimeType ?? "application/octet-stream"

        do {
            let (destURL, safeName) = try exportVault.destinationURL(
                forDownloadID: pending.id,
                suggestedFilename: suggestedFilename,
                mimeType: mime
            )
            activeDownloads[key] = PendingDownload(
                id: pending.id,
                filename: safeName,
                mimeType: mime,
                destinationURL: destURL
            )
            completionHandler(destURL)
        } catch {
            onExportFailed?(error.localizedDescription)
            completionHandler(nil)
        }
    }

    func downloadDidFinish(_ download: WKDownload) {
        let key = ObjectIdentifier(download)
        defer { activeDownloads.removeValue(forKey: key) }
        guard let pending = activeDownloads[key], let url = pending.destinationURL else { return }

        let size = (try? FileManager.default.attributesOfItem(atPath: url.path)[.size] as? Int) ?? 0
        try? FileManager.default.setAttributes(
            [.protectionKey: FileProtectionType.complete],
            ofItemAtPath: url.path
        )
        let item = ExportedFileItem(
            id: pending.id,
            filename: pending.filename,
            mimeType: pending.mimeType,
            byteCount: size,
            localURL: url,
            createdAt: Date()
        )
        onExportStored?(item)
    }

    func download(_ download: WKDownload, didFailWithError error: any Error, resumeData: Data?) {
        let key = ObjectIdentifier(download)
        activeDownloads.removeValue(forKey: key)
        onExportFailed?("Download failed: \(error.localizedDescription)")
    }
}

// MARK: - WKUIDelegate

extension BomcadWebViewController: WKUIDelegate {
    func webView(
        _ webView: WKWebView,
        createWebViewWith configuration: WKWebViewConfiguration,
        for navigationAction: WKNavigationAction,
        windowFeatures: WKWindowFeatures
    ) -> WKWebView? {
        let decision = WebNavigationPolicy.decideNavigation(
            url: navigationAction.request.url,
            isMainFrame: true,
            isDownloadRequest: navigationAction.shouldPerformDownload,
            configuredServer: server
        )
        switch decision {
        case .allow:
            webView.load(navigationAction.request)
        case .download(let url):
            var req = URLRequest(url: url)
            req.cachePolicy = .useProtocolCachePolicy
            webView.startDownload(using: req) { [weak self] download in
                Task { @MainActor in
                    self?.attachDownload(download)
                }
            }
        case .block(let reason):
            blockedNavigationNotice = reason
        }
        return nil
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptAlertPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping @MainActor () -> Void
    ) {
        guard let presenter = topViewController() else {
            completionHandler()
            return
        }
        let alert = UIAlertController(title: "Bomcad", message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "OK", style: .default) { _ in completionHandler() })
        presenter.present(alert, animated: true)
    }

    func webView(
        _ webView: WKWebView,
        runJavaScriptConfirmPanelWithMessage message: String,
        initiatedByFrame frame: WKFrameInfo,
        completionHandler: @escaping @MainActor (Bool) -> Void
    ) {
        guard let presenter = topViewController() else {
            completionHandler(false)
            return
        }
        let alert = UIAlertController(title: "Confirm Action", message: message, preferredStyle: .alert)
        alert.addAction(UIAlertAction(title: "Cancel", style: .cancel) { _ in completionHandler(false) })
        alert.addAction(UIAlertAction(title: "Confirm", style: .default) { _ in completionHandler(true) })
        presenter.present(alert, animated: true)
    }

    private func topViewController() -> UIViewController? {
        let scenes = UIApplication.shared.connectedScenes.compactMap { $0 as? UIWindowScene }
        let root = scenes.first(where: { $0.activationState == .foregroundActive })?.keyWindow?.rootViewController
            ?? scenes.first?.keyWindow?.rootViewController
        var current = root
        while let presented = current?.presentedViewController {
            current = presented
        }
        return current
    }
}

/// Breaks the strong retain cycle between `WKUserContentController` and its message handler.
private final class WeakScriptMessageHandler: NSObject, WKScriptMessageHandler {
    weak var delegate: WKScriptMessageHandler?

    init(delegate: WKScriptMessageHandler) {
        self.delegate = delegate
    }

    func userContentController(_ userContentController: WKUserContentController, didReceive message: WKScriptMessage) {
        delegate?.userContentController(userContentController, didReceive: message)
    }
}
