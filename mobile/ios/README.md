# Bomcad for iOS and iPadOS

Standalone native SwiftUI client for iPhone and iPad (`mobile/ios/`) connecting directly to a user-selected Bomcad server (`https://` or local development loopback `http://localhost`, `http://127.0.0.1`, `http://[::1]`).

## Architecture

- **`Packages/BomcadMobileCore`** — Multi-platform Swift 6 package (iOS 17+ and macOS 14+) containing all pure connection policy, deep-link routing, origin confinement, API models, HTTP transport, and CSV export logic so unit tests run directly with `swift test` even without an installed iOS Simulator runtime.
- **`BomcadMobile`** — Native SwiftUI app targeting iPhone and iPad (`TARGETED_DEVICE_FAMILY: "1,2"`):
  - **Single-hierarchy navigation**:
    - **iPad (regular width)**: `NavigationSplitView` sidebar matching Bomcad's top-left hierarchy (capability-gated `Engineering`, `Operations`, `Books` -> `Project folder`, `Workspace`, `Company` directly underneath -> destinations, showing area and company chevrons only when >1 switchable target exists).
    - **iPhone (compact width)**: Capability-gated `TabView` (`Engineering`, `Operations`, `Books`) with native top-left section/context pickers so every destination is one tap away without duplicated web bars.
  - **Native Engineering**:
    - Live catalog (`GET /api/engineering`) with search, filter pills (`All`, `Roots`, `Assemblies`, `Made`, `Bought`, `Tools`, `3D`, `Print`), pull-to-refresh, and permission-aware banners.
    - Native Part Detail with `3D | Print | Fit` segmented mode switcher, native Revision Requests (`GET`/`POST /api/engineering/revisions` with Fit/Slice/Cost proposal evidence, SHA-256 digest inspection, `.bomcad/` local-only disclaimer, explicit human confirmation on approval, CAS 409 conflict reload, and opt-in header-mode operator role confirmation), BOM component drill-down, `Used In` reverse lookup, solid lists, deep-link sharing (`ShareLink`), `.mesh` export to Files, interactive server `<bomcad-viewer>` stage (inline + full-screen), native SwiftUI `Canvas` Print toolpath layer scrubber (`GET /api/engineering/print`), and native Fit clearance inspector (`GET /api/engineering/fit`).
    - Native Materials / Build Planner (`GET /api/engineering/materials`) with build quantity stepper, cost & stock coverage cards, Parts vs Stock toggle, shortages-only filter, and RFC 4180 CSV export to iOS Files.
  - **Origin-locked `WKWebView` workbench**:
    - Shares the connected server's live `web/erp` views for Engineering review (`#engineering/checks`, `#engineering/changes`, `#engineering/guides`), all 12 Operations routes (`#overview` through `#compliance`), and all 5 Books sections (`#books/review` through `#books/builds_close`).
    - Main-frame-only, origin-checked `WKUserScript` hides duplicated `.topbar`, `#sidebar`, and `#nav-scrim` chrome so native iOS owns the single hierarchy, and queues Books company vault selection and Operations company filter across async `books.js`/`app.js` DOM mounts and hash transitions alongside Light/Dark/System + Comfortable/Dense display settings.
  - **Native device capabilities**:
    - **Files & Exports inbox**: Handles server downloads (`WKDownloadDelegate` for PDFs, `.tar.gz` backups, compliance XML, `.mesh` models) and bridged client-side `Blob` downloads safely into an isolated per-session temporary directory with filename sanitization, Quick Look (`QLPreviewController`), Save to Files (`.fileExporter`), and Share (`UIActivityViewController`).
    - **Books Receipt Capture**: Camera capture (`UIImagePickerController`, guarded when hardware camera is available), Photo Library (`PhotosPicker`), and Files import (`.fileImporter`) with on-device Apple `Vision` OCR and `PDFKit` text extraction, explicit confirmation, and upload to `POST /api/books/op/books.receipts.ingest` (`content_base64` + `raw_text` + `confirmed: true`).
    - **Deep links**: Bidirectional support for `#engineering/parts?part=...&mode=3d|print|fit&layer=...&a=...&b=...`, `#engineering/materials?part=...`, `#engineering/checks`, `#engineering/changes`, `#engineering/guides`, `#books/review|money_out|money_in|banking|builds_close`, `#overview` (and all Operations routes), plus `bomcad://` URLs confined to the active server.

## Security & Privacy Model

- **No hardcoded account, server, or demo workspace**: Starts from user-entered server URLs only.
- **Strict transport & URL validation**: `ServerURLPolicy` permits only `https://` servers or local development loopback (`http://localhost`, `http://127.0.0.1`, `http://[::1]`), backed by `NSAppTransportSecurity` (`NSAllowsArbitraryLoads = NO`, `NSAllowsLocalNetworking = YES`). Rejects plain non-loopback HTTP, LAN IP HTTP, embedded `user:pass@` URLs, query/fragment server strings, and unsafe schemes.
- **No password persistence**: Saved server profiles store only display label, normalized base URL, and timestamp. `WKWebView` runs on `WKWebsiteDataStore.nonPersistent()`, and `BomcadAPIClient` uses `URLSessionConfiguration.ephemeral` with no credential storage and no on-disk cache. Disconnecting or switching servers destroys the web store, temporary exports, and all in-memory project/workspace/company state.
- **Strict origin confinement**: Navigation, redirects, subframes, `target="_blank"`, downloads, cookie forwarding, and `WKScriptMessageHandler` (`bomcadBridge`) all verify exact `scheme + host + port` equality against the configured server.
- **Company permissions & project context preserved**: Native API requests never silently forge `X-Bomcad-Role`, `X-Bomcad-Actor`, or `X-Bomcad-Companies` headers (`X-Bomcad-Role` is sent only on `/api/engineering/revisions` when explicitly confirmed in-session by a human operator for a header-mode server, and cleared on disconnect). HTTP `401` and `403` responses surface directly to the user; deep links never select or override a private Books company vault.

## Build & Test

### Run unit tests locally (macOS host, no iOS Simulator runtime required)

```bash
swift test -j 1 --package-path mobile/ios/Packages/BomcadMobileCore
```

### Generate Xcode project and compile iOS + iPadOS app & test targets (unsigned generic simulator)

```bash
cd mobile/ios
xcodegen generate
xcodebuild -jobs 1 \
  -project BomcadMobile.xcodeproj \
  -scheme BomcadMobile \
  -sdk iphonesimulator \
  -destination 'generic/platform=iOS Simulator' \
  CODE_SIGNING_ALLOWED=NO \
  CODE_SIGNING_REQUIRED=NO \
  build-for-testing
```

## Known Gaps & Follow-Up Work

1. **Interactive Simulator / Device UI verification not executed**: No iOS Simulator runtime is installed on this host, so `BomcadMobileTests` (`XCTest`) and live SwiftUI / `WKWebView` rendering were compiled via `build-for-testing` against `iphonesimulator27.2` rather than executed inside a booted iOS Simulator or physical iPhone/iPad.
2. **Native 3D CAD rendering engine**: Part 3D inspection embeds the connected server's live `<bomcad-viewer>` inside an origin-locked `WKWebView` rather than linking the Rust `bomcad_ffi` / Metal renderer on iOS; offline/native Metal `.mesh` rendering is future work.
3. **Engineering review views (`Checks`, `Changes`, `Guides`)**: Routed cleanly to the server's `#engineering/checks`, `#engineering/changes`, and `#engineering/guides` deep links inside the chrome-hidden `WKWebView`. Note that the server's `web/erp/views/review.js` module is wired by the web workbench side and must be served by the connected server for those three tabs to render full content.
4. **App Icon artwork**: Universal opaque 1024×1024 `AppIcon-1024.png` is exported from `app/Brand/AppIcon.icon` into `mobile/ios/BomcadMobile/Resources/Assets.xcassets/AppIcon.appiconset/` and referenced in `Contents.json`.
5. **External IdP / SSO redirect flows**: Because `WebNavigationPolicy` strictly confines `WKWebView` navigation to the configured server's origin, deployments that require redirecting to a separate third-party OAuth/OIDC identity provider domain would need an explicit user-approved `ASWebAuthenticationSession` flow (not currently enabled, to preserve strict single-origin confinement).
6. **Large Blob exports & offline sync**: Client-side JS `Blob` exports are capped at 25 MB across the `WKScriptMessageHandler` bridge (server HTTP downloads via `WKDownloadDelegate` have no 25 MB bridge cap). Offline read caching is intentionally omitted so private company records are never persisted across sessions.
