# Bomcad for iOS and iPadOS

Standalone native SwiftUI client for iPhone and iPad (`mobile/ios/`) hosting Bomcad's unified `/api/v2/*` platform and offline-first `web/app` PWA across Engineering, Operations, and Books.

## Architecture

- **`Packages/BomcadMobileCore`** — Multi-platform Swift 6 package (iOS 17+ and macOS 14+) containing transport & LAN trust policy, deterministic persistent data-store identifiers, `window.bomcadNative` bridge protocol parsing, deep-link routing, origin confinement, `/api/v2/*` + Engineering/Books API models, HTTP transport, and CSV export so unit tests run directly with `swift test` without an iOS Simulator runtime.
- **`BomcadMobile`** — Native SwiftUI app targeting iPhone and iPad (`TARGETED_DEVICE_FAMILY: "1,2"`):
  - **Single-hierarchy navigation**:
    - **iPad (regular width)**: `NavigationSplitView` sidebar matching Bomcad's unified hierarchy (`Engineering`, `Operations`, `Books` -> `Project folder`, `Workspace`, `Company` directly underneath -> destinations).
    - **iPhone (compact width)**: Capability-gated `TabView` with native top-left section/context pickers. Books and Operations work standalone out of the box without requiring an open CAD project.
  - **Persistent offline `WKWebView` workbench**:
    - Backed by a **persistent, per-server/tenant `WKWebsiteDataStore`** (`WKWebsiteDataStore(forIdentifier:)` on iOS 17+ with `.default()` fallback) and `.useProtocolCachePolicy` so `web/app`'s `IndexedDB` offline queue (field visits, photo receipts, warehouse scans) and Service Worker caches survive backgrounding, restarts, and airplane mode.
    - Previously connected servers can launch directly into Offline Mode when unreachable and resync on reconnect.
    - Synchronizes 2×2 display settings (`Comfortable | Dense` × `Light | Dark`, plus `System`) across native iOS and `web/app` (`data-theme`, `data-density`, and `bomcad:display-change` events).
  - **Unified `window.bomcadNative` bridge (exact parity with Android)**:
    - Origin-confined, main-frame-only `WKScriptMessageHandler` (`bomcadNative`) exposing:
      - `window.bomcadNative.getPlatformInfo()`
      - `window.bomcadNative.scanBarcode(options?)` — native `AVFoundation` Code128 / QR / DataMatrix / Code39 / EAN / PDF417 scanner with torch toggle for warehouse bin/lot/MTR scanning & CNC travelers.
      - `window.bomcadNative.captureReceiptPhoto(options?)` — native `UIImagePickerController` / `PHPickerViewController` capture returning upright, downscaled, binary-safe RFC 4648 JPEG base64 + optional on-device Vision OCR text.
  - **Native Engineering & Exports**:
    - Live catalog (`GET /api/engineering`), Part Detail (`3D | Print | Fit`), native Materials / Build Planner with RFC 4180 CSV export, `.mesh` downloads, Quick Look, Save to Files, and Share.
    - Native Books Receipt Capture sheet uploading directly to `POST /api/v2/tenants/{tenant}/books/op/books.receipts.ingest` (with legacy fallback).

## Transport, LAN Trust & Security Model

- **Trusted transports**:
  - **`https://...`** servers (including the E2EE paired relay at `https://bomcad.com/remote`).
  - **Local/LAN `bomcad serve`** instances (`http://192.168.x.x:3480`, `http://10.x.x.x:3480`, `http://172.16-31.x.x:3480`, `http://*.local:3480`) backed by `NSAllowsLocalNetworking = YES` and `NSLocalNetworkUsageDescription`, gated behind **explicit user trust confirmation AND bearer/session token authentication**.
  - **Local loopback** (`http://127.0.0.1:3480`, `http://localhost:3480`, `http://[::1]:3480`).
  - Plain HTTP to public internet hosts, `0.0.0.0`, embedded `user:pass@` URLs, query/fragment server strings, and unsafe schemes are rejected.
- **Device-only Keychain token storage**: Auth tokens are stored only in the device Keychain (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`) — never in `UserDefaults` or plaintext files.
- **Strict origin confinement**: Navigation, redirects, subframes, `target="_blank"`, downloads, cookie/token forwarding, and both script bridges (`bomcadBridge`, `bomcadNative`) enforce exact `scheme + host + port` equality against the configured server.
- **Fail-closed auth**: Never sends legacy plaintext `X-Bomcad-Role`, `X-Bomcad-Actor`, or `X-Bomcad-Companies` headers.

## Build & Test

### Run unit tests locally (macOS host, no iOS Simulator runtime required)

```bash
swift test -j 1 --package-path mobile/ios/Packages/BomcadMobileCore
```

### Regenerate Xcode project and compile iOS + iPadOS app & test targets (unsigned generic simulator)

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
