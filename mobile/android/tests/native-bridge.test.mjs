import assert from "node:assert/strict";
import test from "node:test";
import {
  BRIDGE_VERSION,
  BomcadNativeError,
  DEFAULT_WAREHOUSE_BARCODE_FORMATS,
  ServerPolicyError,
  authorizeServerConnection,
  createAndroidNativeBridge,
  inspectCleanBase64JPEG,
  installBomcadNativeBridge,
  parseBomcadDeepLinkHash,
  validateServerURL,
} from "../dist/index.js";

// Minimal valid JPEG binary containing SOI (FF D8), SOF0 (FF C0) 320x240, and EOI (FF D9).
function makeSyntheticJpegBase64(width = 320, height = 240) {
  const bytes = Uint8Array.from([
    0xff, 0xd8, // SOI
    0xff, 0xc0, // SOF0
    0x00, 0x0b, // segment length = 11
    0x08, // 8-bit precision
    (height >> 8) & 0xff, height & 0xff,
    (width >> 8) & 0xff, width & 0xff,
    0x01, 0x01, 0x11, 0x00,
    0xff, 0xd9, // EOI
  ]);
  return {
    bytes,
    base64: Buffer.from(bytes).toString("base64"),
  };
}

test("installBomcadNativeBridge exposes identical window.bomcadNative interface to iOS", async () => {
  const attrs = new Map();
  const dispatched = [];
  let deepLinkHandler = null;

  const fakeWindow = {
    location: { hash: "#overview" },
    document: {
      documentElement: {
        setAttribute: (k, v) => attrs.set(k, v),
      },
    },
    dispatchEvent: (ev) => {
      dispatched.push(ev);
      return true;
    },
  };

  const bridge = installBomcadNativeBridge(fakeWindow, {
    appVersion: "2.0.1",
    osVersion: "Android 15",
    deviceModel: "Pixel 9",
    app: {
      addListener: async (_event, fn) => {
        deepLinkHandler = fn;
        return { remove: async () => {} };
      },
    },
    barcodeScanner: {
      isSupported: async () => ({ supported: true }),
      scan: async () => ({ barcodes: [{ rawValue: "BIN-A12-LOT-04", format: "CODE_128" }] }),
    },
    camera: {
      getPhoto: async () => ({ base64String: makeSyntheticJpegBase64(640, 480).base64 }),
    },
    haptics: {
      notification: async () => {},
    },
  });

  assert.equal(fakeWindow.bomcadNative, bridge);
  assert.equal(bridge.platform, "android");
  assert.equal(bridge.bridgeVersion, BRIDGE_VERSION);
  assert.equal(attrs.get("data-native-shell"), "android");

  const info = await bridge.getPlatformInfo();
  assert.equal(info.platform, "android");
  assert.equal(info.isNative, true);
  assert.equal(info.offlinePersistentStorage, true);
  assert.equal(info.appVersion, "2.0.1");
  assert.equal(info.capabilities.barcodeScanner, true);
  assert.equal(info.capabilities.receiptCamera, true);
  assert.deepEqual(info.supportedBarcodeFormats, [...DEFAULT_WAREHOUSE_BARCODE_FORMATS]);

  assert.ok(deepLinkHandler);
  deepLinkHandler({ url: "bomcad://open#books/review" });
  assert.equal(fakeWindow.location.hash, "#books/review");
});

test("scanBarcode maps warehouse symbologies (Code128/QR/DataMatrix) and triggers haptic feedback", async () => {
  let receivedFormats = [];
  let hapticCalled = false;

  const bridge = createAndroidNativeBridge({
    now: () => new Date("2026-12-13T09:45:00.000Z"),
    barcodeScanner: {
      checkPermissions: async () => ({ camera: "granted" }),
      requestPermissions: async () => ({ camera: "granted" }),
      scan: async (opts) => {
        receivedFormats = opts.formats ?? [];
        return {
          barcodes: [{ rawValue: "WO-2026-0412|MTR-8841", format: "DATA_MATRIX" }],
        };
      },
    },
    haptics: {
      notification: async () => {
        hapticCalled = true;
      },
    },
  });

  const scan = await bridge.scanBarcode({
    prompt: "Scan CNC traveler",
    formats: ["code128", "qr", "datamatrix"],
  });

  assert.deepEqual(receivedFormats, ["CODE_128", "QR_CODE", "DATA_MATRIX"]);
  assert.equal(scan.value, "WO-2026-0412|MTR-8841");
  assert.equal(scan.format, "datamatrix");
  assert.equal(scan.scannedAt, "2026-12-13T09:45:00.000Z");
  assert.equal(hapticCalled, true);
});

test("captureReceiptPhoto returns clean binary-safe JPEG base64 without data: prefix or corruption", async () => {
  const { bytes, base64 } = makeSyntheticJpegBase64(1200, 900);
  let capturedArgs = null;

  const bridge = createAndroidNativeBridge({
    now: () => new Date("2026-12-13T10:15:30.000Z"),
    camera: {
      getPhoto: async (opts) => {
        capturedArgs = opts;
        // Even if a plugin wraps with data: prefix or whitespace, the bridge normalizes cleanly.
        return { base64String: `data:image/jpeg;base64,${base64}\n` };
      },
    },
  });

  const result = await bridge.captureReceiptPhoto({
    source: "camera",
    quality: 0.82,
    maxDimension: 2048,
  });

  assert.equal(capturedArgs.source, "CAMERA");
  assert.equal(capturedArgs.quality, 82);
  assert.equal(capturedArgs.width, 2048);
  assert.equal(result.filename, "receipt-20261213-101530.jpg");
  assert.equal(result.mimeType, "image/jpeg");
  assert.equal(result.base64, base64);
  assert.equal(result.byteLength, bytes.length);
  assert.equal(result.width, 1200);
  assert.equal(result.height, 900);
  assert.deepEqual(new Uint8Array(Buffer.from(result.base64, "base64")), bytes);

  assert.throws(
    () => inspectCleanBase64JPEG(Buffer.from("corrupted non-jpeg").toString("base64")),
    (err) => err instanceof BomcadNativeError && err.code === "INVALID_JPEG_DATA",
  );
});

test("parseBomcadDeepLinkHash parses bomcad:// routes cleanly", () => {
  assert.equal(parseBomcadDeepLinkHash("bomcad://open#books/money_out"), "#books/money_out");
  assert.equal(
    parseBomcadDeepLinkHash("bomcad://engineering/parts?part=PM-0001&mode=fit"),
    "#engineering/parts?part=PM-0001&mode=fit",
  );
  assert.equal(parseBomcadDeepLinkHash("bomcad://operations/field"), "#operations/field");
  assert.equal(parseBomcadDeepLinkHash("https://evil.example.com/#books"), null);
});

test("server-policy allows HTTPS, E2EE paired relay, loopback, and explicitly trusted LAN + token; rejects public HTTP", () => {
  const relay = validateServerURL("https://bomcad.com/remote");
  assert.equal(relay.isPairedRelay, true);
  assert.equal(relay.requiresExplicitLANTrust, false);

  const lan = validateServerURL("http://192.168.1.42:3480");
  assert.equal(lan.transportClass, "localNetworkHTTP");
  assert.equal(lan.requiresExplicitLANTrust, true);

  assert.throws(
    () => authorizeServerConnection(lan, { lanTrustConfirmed: false, bearerToken: "bct_123" }),
    (err) => err instanceof ServerPolicyError && err.code === "LAN_TRUST_NOT_CONFIRMED",
  );
  assert.throws(
    () => authorizeServerConnection(lan, { lanTrustConfirmed: true, bearerToken: "" }),
    (err) => err instanceof ServerPolicyError && err.code === "LAN_AUTH_TOKEN_REQUIRED",
  );
  authorizeServerConnection(lan, { lanTrustConfirmed: true, bearerToken: "bct_123" });

  const mdns = validateServerURL("http://workshop-mac.local:3480");
  assert.equal(mdns.transportClass, "localNetworkHTTP");

  const emulatorLoopback = validateServerURL("http://10.0.2.2:3480");
  assert.equal(emulatorLoopback.transportClass, "localLoopback");

  assert.throws(
    () => validateServerURL("http://bomcad.example.com"),
    (err) => err instanceof ServerPolicyError && err.code === "INSECURE_PUBLIC_HTTP",
  );
  assert.throws(
    () => validateServerURL("http://8.8.8.8:3480"),
    (err) => err instanceof ServerPolicyError && err.code === "INSECURE_PUBLIC_HTTP",
  );
  assert.throws(
    () => validateServerURL("http://0.0.0.0:3480"),
    (err) => err instanceof ServerPolicyError && err.code === "INSECURE_PUBLIC_HTTP",
  );
});
