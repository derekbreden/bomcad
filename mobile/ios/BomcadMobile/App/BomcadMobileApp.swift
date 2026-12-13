import SwiftUI

@main
struct BomcadMobileApp: App {
    @State private var session = AppSession()

    var body: some Scene {
        WindowGroup {
            Group {
                if session.isConnected {
                    RootWorkbenchView()
                } else {
                    ServerConnectionView()
                }
            }
            .environment(session)
            .tint(BomcadTheme.accent)
            .preferredColorScheme(session.appearance.preferredColorScheme)
            .onOpenURL { url in
                session.handleIncomingURL(url)
            }
        }
    }
}
