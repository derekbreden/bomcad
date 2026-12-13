# Bomcad for Android (Capacitor v6 Offline PWA Shell)

Native Android Capacitor v6 shell (`mobile/android/`) wrapping Bomcad's unified offline-first `web/app` PWA with persistent `IndexedDB` + Service Worker storage, explicit LAN trust networking, `bomcad://` deep links, and exact `window.bomcadNative` API parity with `mobile/ios/`.

## Architecture

- **`capacitor.config.ts`** — Points `webDir` to `../../web/app/dist` and serves the local bundle on `https://app.bomcad.local` (`androidScheme: "https"`) so Android WebView runs in a full Secure Context with persistent `IndexedDB`, Service Workers, and WebCrypto (E2EE paired relay).
- **`android/app/src/main/java/com/bomcad/android/MainActivity.java`** — Explicitly enables `setDomStorageEnabled(true)`, `setDatabaseEnabled(true)`, `WebSettings.LOAD_DEFAULT`, and `ServiceWorkerController` caching so queued field visits, photo receipts, and warehouse scans survive app backgrounding, restarts, and airplane mode.
- **`android/app/src/main/AndroidManifest.xml`** — Declares `INTERNET`, `ACCESS_NETWORK_STATE`, and `CAMERA` permissions (with optional camera hardware features), wires `@xml/network_security_config`, adds a `FileProvider` for camera receipts, and registers the `bomcad://` deep-link intent filter.
- **`android/app/src/main/res/xml/network_security_config.xml`** — Enforces HTTPS (`cleartextTrafficPermitted="false"`) for all external hosts while allowing local loopback (`localhost`, `127.0.0.1`, `10.0.2.2`) and private LAN/mDNS domains (`*.local`, `*.lan`, `*.home.arpa`).
- **`src/native-bridge.ts`** — Implements the identical `window.bomcadNative` interface as iOS (`getPlatformInfo()`, `scanBarcode()`, `captureReceiptPhoto()`):
  - `scanBarcode(options?)` — ML Kit barcode/2D scanner supporting Code128, QR, DataMatrix, Code39, EAN-13, EAN-8, UPC-E, and PDF417 with haptic feedback for warehouse bins, lots, MTRs, and CNC travelers.
  - `captureReceiptPhoto(options?)` — Capacitor Camera / Photo Library capture with EXIF orientation correction, dimension clamping, and binary-safe JPEG base64 validation (`0xFF 0xD8` SOI verification + SOF dimension parsing + 10 MB transfer limit, zero `data:` prefix or whitespace).
- **`src/server-policy.ts`** — Validates `https://` servers, E2EE paired relay (`https://bomcad.com/remote`), loopback, and private LAN/mDNS `bomcad serve` instances (`http://192.168.x.x:3480`, `http://*.local:3480`) with explicit user trust confirmation AND bearer token enforcement.

## Prerequisites

- Node.js 20+ and npm
- Android Studio (Koala / Ladybug or newer) with Android SDK 34+ & JDK 17
- Built `web/app` bundle (`web/app/dist`)

## Build & Run Steps

### 1. Build the unified `web/app` PWA bundle

```bash
cd web/app
npm install
npm run build
```

### 2. Install Android shell dependencies, build TypeScript bridge, and run tests

```bash
cd mobile/android
npm install
npm run build
npm test
```

### 3. Sync `web/app/dist` and native plugins into the Android project

```bash
cd mobile/android
npx cap add android   # first time only if native Gradle scaffold is not yet generated
npm run sync
```

> Note: `android/app/src/main/AndroidManifest.xml`, `android/app/src/main/res/xml/network_security_config.xml`, `android/app/src/main/res/xml/file_paths.xml`, and `android/app/src/main/java/com/bomcad/android/MainActivity.java` are pre-configured in this directory so Capacitor preserves Bomcad's permissions, `bomcad://` deep links, LAN network security policy, and offline WebView storage settings.

### 4. Open in Android Studio or build a debug APK

```bash
# Open in Android Studio
npm run cap:open

# Or build & deploy from CLI
npm run android:build-debug
npm run android:run
```

## Connecting to a Workshop LAN `bomcad serve` Instance

1. Preferred: connect via mDNS (`http://<mac-hostname>.local:3480`), which is pre-permitted in `network_security_config.xml`, confirm the LAN trust prompt, and supply your scoped `bct_...` (or loopback) auth token.
2. Static LAN IP (when mDNS is blocked on a subnet): add the exact IP (e.g., `<domain includeSubdomains="false">192.168.1.42</domain>`) inside `<domain-config cleartextTrafficPermitted="true">` in `android/app/src/main/res/xml/network_security_config.xml` and rebuild, or front `bomcad serve` with local HTTPS / use the E2EE paired relay at `https://bomcad.com/remote`.
