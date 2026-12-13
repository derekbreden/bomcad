import type { CapacitorConfig } from "@capacitor/cli";

/**
 * Bomcad Android Capacitor v6 Configuration
 *
 * - Hosts the unified offline-first `web/app/dist` PWA bundle inside Android WebView.
 * - Uses `androidScheme: "https"` so the embedded app runs in a Secure Context, enabling
 *   Service Workers, persistent IndexedDB offline queues, and WebCrypto (E2EE paired relay).
 * - Local LAN `bomcad serve` servers (`http://*.local:3480`, `http://localhost:3480`,
 *   `http://10.0.2.2:3480`, and explicitly configured workshop LAN IPs) are permitted via
 *   `android/app/src/main/res/xml/network_security_config.xml` + explicit user trust & token auth,
 *   while all public external hosts strictly enforce HTTPS.
 */
const config: CapacitorConfig = {
  appId: "com.bomcad.android",
  appName: "Bomcad",
  webDir: "../../web/app/dist",
  server: {
    androidScheme: "https",
    hostname: "app.bomcad.local",
    cleartext: false,
  },
  android: {
    allowMixedContent: true,
    captureInput: true,
    webContentsDebuggingEnabled: false,
    appendUserAgent: "BomcadAndroid/2.0",
  },
  plugins: {
    Camera: {
      presentationStyle: "fullscreen",
    },
  },
};

export default config;
