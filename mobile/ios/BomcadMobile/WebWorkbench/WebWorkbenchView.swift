import SwiftUI
import WebKit
import BomcadMobileCore

struct WKWebViewRepresentable: UIViewRepresentable {
    let webView: WKWebView

    func makeUIView(context: Context) -> WKWebView {
        webView
    }

    func updateUIView(_ uiView: WKWebView, context: Context) {}
}

/// Hosts the connected server's live `web/app` views inside the native iOS/iPadOS hierarchy
/// with duplicated web topbar/sidebar hidden and origin confinement enforced.
struct WebWorkbenchView: View {
    let controller: BomcadWebViewController
    let targetHash: String
    let emptyErrorTitle: String
    let preferOfflineCache: Bool

    init(
        controller: BomcadWebViewController,
        targetHash: String,
        emptyErrorTitle: String = "Could Not Load Server View",
        preferOfflineCache: Bool = false
    ) {
        self.controller = controller
        self.targetHash = targetHash
        self.emptyErrorTitle = emptyErrorTitle
        self.preferOfflineCache = preferOfflineCache
    }

    var body: some View {
        ZStack(alignment: .top) {
            WKWebViewRepresentable(webView: controller.webView)
                .ignoresSafeArea(edges: .bottom)

            if controller.isLoading && controller.estimatedProgress < 1.0 {
                ProgressView(value: controller.estimatedProgress)
                    .tint(BomcadTheme.accent)
                    .progressViewStyle(.linear)
            }

            if let blocked = controller.blockedNavigationNotice {
                HStack(spacing: 10) {
                    Image(systemName: "hand.raised.fill")
                        .foregroundStyle(.orange)
                    Text(blocked)
                        .font(.caption)
                        .frame(maxWidth: .infinity, alignment: .leading)
                    Button("Dismiss") {
                        controller.dismissBlockedNotice()
                    }
                    .font(.caption.weight(.semibold))
                }
                .padding(.horizontal, 12)
                .padding(.vertical, 10)
                .background(.ultraThinMaterial, in: RoundedRectangle(cornerRadius: 12))
                .overlay(
                    RoundedRectangle(cornerRadius: 12)
                        .strokeBorder(Color.orange.opacity(0.4), lineWidth: 1)
                )
                .padding()
                .transition(.move(edge: .top).combined(with: .opacity))
            }

            if let error = controller.lastLoadError {
                VStack {
                    Spacer()
                    ContentUnavailableView {
                        Label(emptyErrorTitle, systemImage: "wifi.exclamationmark")
                    } description: {
                        Text(error)
                    } actions: {
                        Button("Try Again") {
                            controller.load(hash: targetHash, forceReload: true, preferOfflineCache: preferOfflineCache)
                        }
                        .buttonStyle(.borderedProminent)
                        .tint(BomcadTheme.accent)
                    }
                    .padding()
                    .background(.regularMaterial, in: RoundedRectangle(cornerRadius: 16))
                    .padding()
                    Spacer()
                }
            }
        }
        .onAppear {
            controller.load(hash: targetHash, preferOfflineCache: preferOfflineCache)
        }
        .onChange(of: targetHash) { _, newHash in
            controller.load(hash: newHash, preferOfflineCache: preferOfflineCache)
        }
    }
}
