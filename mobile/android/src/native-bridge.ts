/**
 * Unified `window.bomcadNative` bridge for Bomcad Android (Capacitor v6).
 *
 * Implements the EXACT same contract as `mobile/ios/` (`NativeBridgeProtocol.swift` +
 * `WebChromeInjection.swift`) so `web/app/` calls ONE identical mobile API across iOS and Android:
 *   - `window.bomcadNative.getPlatformInfo()`
 *   - `window.bomcadNative.scanBarcode(options?)`
 *   - `window.bomcadNative.captureReceiptPhoto(options?)`
 */

export type BomcadBarcodeFormat =
  | "code128"
  | "qr"
  | "datamatrix"
  | "code39"
  | "ean13"
  | "ean8"
  | "upce"
  | "pdf417";

export const DEFAULT_WAREHOUSE_BARCODE_FORMATS: readonly BomcadBarcodeFormat[] = [
  "code128",
  "qr",
  "datamatrix",
  "code39",
  "ean13",
  "ean8",
  "upce",
  "pdf417",
] as const;

export interface BomcadBarcodeScanOptions {
  /** Optional prompt displayed in the native scanner overlay. */
  prompt?: string;
  /** Optional subset of symbologies; defaults to warehouse + CNC traveler formats. */
  formats?: BomcadBarcodeFormat[];
}

export interface BomcadBarcodeScanResult {
  value: string;
  format: BomcadBarcodeFormat | string;
  scannedAt: string;
}

export type BomcadReceiptPhotoSource = "camera" | "library" | "prompt";

export interface BomcadReceiptPhotoOptions {
  /** Preferred source: "camera" | "library" | "prompt" (default "prompt"). */
  source?: BomcadReceiptPhotoSource;
  /** JPEG compression quality 0.1..1.0 (default 0.80). */
  quality?: number;
  /** Maximum longest-edge dimension in pixels (default 2048). */
  maxDimension?: number;
}

export interface BomcadReceiptPhotoResult {
  filename: string;
  mimeType: "image/jpeg";
  /** Clean single-line RFC 4648 base64 JPEG payload (no `data:` prefix, no CR/LF). */
  base64: string;
  byteLength: number;
  width: number;
  height: number;
  ocrText?: string;
  capturedAt: string;
}

export interface BomcadPlatformCapabilities {
  barcodeScanner: boolean;
  receiptCamera: boolean;
  photoLibrary: boolean;
  localOCR: boolean;
  haptics: boolean;
}

export interface BomcadPlatformInfo {
  platform: "ios" | "android";
  isNative: true;
  bridgeVersion: "2.0";
  appVersion: string;
  osVersion: string;
  deviceModel: string;
  offlinePersistentStorage: true;
  capabilities: BomcadPlatformCapabilities;
  supportedBarcodeFormats: BomcadBarcodeFormat[];
}

export interface BomcadNativeBridge {
  readonly platform: "ios" | "android";
  readonly bridgeVersion: "2.0";
  getPlatformInfo(): Promise<BomcadPlatformInfo>;
  scanBarcode(options?: BomcadBarcodeScanOptions): Promise<BomcadBarcodeScanResult>;
  captureReceiptPhoto(options?: BomcadReceiptPhotoOptions): Promise<BomcadReceiptPhotoResult>;
}

export class BomcadNativeError extends Error {
  readonly code: string;

  constructor(code: string, message: string) {
    super(message);
    this.name = "BomcadNativeError";
    this.code = code;
  }
}

export const BRIDGE_VERSION = "2.0" as const;
export const MAX_RECEIPT_PHOTO_BYTES = 10 * 1024 * 1024;
export const DEFAULT_JPEG_QUALITY = 0.8;
export const DEFAULT_MAX_PHOTO_DIMENSION = 2048;

// MARK: - Minimal Plugin Adapter Interfaces (DI-friendly for tests & Capacitor runtime)

export interface BarcodeScannerPluginAdapter {
  checkPermissions?: () => Promise<{ camera: string }>;
  requestPermissions?: () => Promise<{ camera: string }>;
  isSupported?: () => Promise<{ supported: boolean }>;
  scan: (options: { formats?: string[] }) => Promise<{
    barcodes: Array<{ rawValue?: string; displayValue?: string; format?: string }>;
  }>;
}

export interface CameraPluginAdapter {
  getPhoto: (options: {
    quality: number;
    allowEditing: boolean;
    resultType: "base64";
    source: "CAMERA" | "PHOTOS" | "PROMPT";
    correctOrientation: boolean;
    width?: number;
    height?: number;
  }) => Promise<{
    base64String?: string;
    format?: string;
  }>;
}

export interface HapticsPluginAdapter {
  notification: (options: { type: "SUCCESS" | "WARNING" | "ERROR" }) => Promise<void>;
}

export interface AppPluginAdapter {
  getInfo?: () => Promise<{ version?: string; build?: string }>;
  addListener?: (
    eventName: "appUrlOpen",
    listenerFunc: (event: { url: string }) => void,
  ) => Promise<{ remove: () => Promise<void> }>;
}

export interface AndroidBridgeDependencies {
  barcodeScanner?: BarcodeScannerPluginAdapter;
  camera?: CameraPluginAdapter;
  haptics?: HapticsPluginAdapter;
  app?: AppPluginAdapter;
  appVersion?: string;
  osVersion?: string;
  deviceModel?: string;
  now?: () => Date;
}

// MARK: - Symbology Mapping (ML Kit <-> Canonical BomcadBarcodeFormat)

const FORMAT_TO_MLKIT: Record<BomcadBarcodeFormat, string> = {
  code128: "CODE_128",
  qr: "QR_CODE",
  datamatrix: "DATA_MATRIX",
  code39: "CODE_39",
  ean13: "EAN_13",
  ean8: "EAN_8",
  upce: "UPC_E",
  pdf417: "PDF_417",
};

const MLKIT_TO_FORMAT: Record<string, BomcadBarcodeFormat> = {
  CODE_128: "code128",
  code_128: "code128",
  code128: "code128",
  QR_CODE: "qr",
  qr_code: "qr",
  qr: "qr",
  DATA_MATRIX: "datamatrix",
  data_matrix: "datamatrix",
  datamatrix: "datamatrix",
  CODE_39: "code39",
  code_39: "code39",
  code39: "code39",
  EAN_13: "ean13",
  ean_13: "ean13",
  ean13: "ean13",
  EAN_8: "ean8",
  ean_8: "ean8",
  ean8: "ean8",
  UPC_E: "upce",
  upc_e: "upce",
  upce: "upce",
  PDF_417: "pdf417",
  pdf_417: "pdf417",
  pdf417: "pdf417",
};

export function toMLKitFormats(formats?: readonly BomcadBarcodeFormat[]): string[] {
  const source = formats && formats.length > 0 ? formats : DEFAULT_WAREHOUSE_BARCODE_FORMATS;
  const mapped: string[] = [];
  for (const fmt of source) {
    const mlkit = FORMAT_TO_MLKIT[fmt];
    if (mlkit && !mapped.includes(mlkit)) {
      mapped.push(mlkit);
    }
  }
  return mapped.length > 0 ? mapped : DEFAULT_WAREHOUSE_BARCODE_FORMATS.map((f) => FORMAT_TO_MLKIT[f]);
}

export function normalizeScannedFormat(rawFormat?: string): BomcadBarcodeFormat | string {
  if (!rawFormat) return "unknown";
  const trimmed = rawFormat.trim();
  return MLKIT_TO_FORMAT[trimmed] ?? MLKIT_TO_FORMAT[trimmed.toUpperCase()] ?? trimmed.toLowerCase();
}

// MARK: - Binary-Safe JPEG Base64 Validation & Dimension Extraction

export interface InspectedJpeg {
  base64: string;
  byteLength: number;
  width: number;
  height: number;
}

function decodeBase64ToBytes(cleanBase64: string): Uint8Array {
  if (!/^[A-Za-z0-9+/]*={0,2}$/.test(cleanBase64) || cleanBase64.length % 4 !== 0) {
    throw new BomcadNativeError("INVALID_JPEG_DATA", "Captured photo base64 payload is malformed.");
  }
  if (typeof globalThis.atob === "function") {
    const bin = globalThis.atob(cleanBase64);
    const bytes = new Uint8Array(bin.length);
    for (let i = 0; i < bin.length; i += 1) {
      bytes[i] = bin.charCodeAt(i);
    }
    return bytes;
  }
  const bufCtor = (globalThis as unknown as { Buffer?: { from: (s: string, enc: string) => Uint8Array } }).Buffer;
  if (bufCtor) {
    const buf = bufCtor.from(cleanBase64, "base64");
    return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  }
  throw new BomcadNativeError("DECODE_UNAVAILABLE", "No base64 decoder available in runtime.");
}

function parseJpegDimensions(bytes: Uint8Array): { width: number; height: number } {
  let offset = 2; // Skip SOI 0xFF 0xD8
  while (offset + 4 < bytes.length) {
    if (bytes[offset] !== 0xff) break;
    while (offset < bytes.length && bytes[offset] === 0xff) {
      offset += 1;
    }
    if (offset >= bytes.length) break;
    const marker = bytes[offset];
    offset += 1;

    // Standalone markers without length
    if (marker === 0xd8 || marker === 0xd9 || (marker >= 0xd0 && marker <= 0xd7) || marker === 0x01) {
      continue;
    }
    if (offset + 2 > bytes.length) break;
    const segLen = (bytes[offset] << 8) | bytes[offset + 1];
    if (segLen < 2 || offset + segLen > bytes.length) break;

    const isSOF =
      (marker >= 0xc0 && marker <= 0xc3) ||
      (marker >= 0xc5 && marker <= 0xc7) ||
      (marker >= 0xc9 && marker <= 0xcb) ||
      (marker >= 0xcd && marker <= 0xcf);
    if (isSOF && segLen >= 7) {
      const height = (bytes[offset + 3] << 8) | bytes[offset + 4];
      const width = (bytes[offset + 5] << 8) | bytes[offset + 6];
      return { width, height };
    }
    offset += segLen;
  }
  return { width: 0, height: 0 };
}

/**
 * Strips any accidental `data:` prefix or whitespace, verifies JPEG SOI magic bytes (`FF D8`),
 * enforces the 10 MiB transfer cap, and extracts pixel dimensions without re-encoding or
 * corrupting binary bytes.
 */
export function inspectCleanBase64JPEG(rawBase64: string): InspectedJpeg {
  let cleaned = rawBase64.trim();
  const commaIdx = cleaned.indexOf(",");
  if (cleaned.startsWith("data:") && commaIdx >= 0) {
    cleaned = cleaned.slice(commaIdx + 1);
  }
  cleaned = cleaned.replace(/\s+/g, "");
  if (!cleaned) {
    throw new BomcadNativeError("INVALID_JPEG_DATA", "Captured photo returned empty image data.");
  }

  const maxEncodedChars = Math.ceil(MAX_RECEIPT_PHOTO_BYTES / 3) * 4 + 16;
  if (cleaned.length > maxEncodedChars) {
    throw new BomcadNativeError("PHOTO_EXCEEDS_LIMIT", "Captured photo exceeds the 10 MB bridge limit.");
  }

  const bytes = decodeBase64ToBytes(cleaned);
  if (bytes.length < 4 || bytes[0] !== 0xff || bytes[1] !== 0xd8) {
    throw new BomcadNativeError("INVALID_JPEG_DATA", "Captured photo is not valid JPEG binary data.");
  }
  if (bytes.length > MAX_RECEIPT_PHOTO_BYTES) {
    throw new BomcadNativeError("PHOTO_EXCEEDS_LIMIT", "Captured photo exceeds the 10 MB bridge limit.");
  }

  const { width, height } = parseJpegDimensions(bytes);
  return {
    base64: cleaned,
    byteLength: bytes.length,
    width,
    height,
  };
}

export function formatReceiptFilename(date: Date): string {
  const pad = (n: number) => String(n).padStart(2, "0");
  const stamp = [
    date.getUTCFullYear(),
    pad(date.getUTCMonth() + 1),
    pad(date.getUTCDate()),
    "-",
    pad(date.getUTCHours()),
    pad(date.getUTCMinutes()),
    pad(date.getUTCSeconds()),
  ].join("");
  return `receipt-${stamp}.jpg`;
}

/**
 * Parses a `bomcad://` deep link into a canonical `web/app` `#hash` route.
 * Never allows a deep link to switch servers or override private company vault selection.
 */
export function parseBomcadDeepLinkHash(rawUrl: string): string | null {
  let parsed: URL;
  try {
    parsed = new URL(rawUrl);
  } catch {
    return null;
  }
  if (parsed.protocol.toLowerCase() !== "bomcad:") {
    return null;
  }
  if (parsed.hash && parsed.hash.length > 1) {
    return parsed.hash;
  }
  const host = parsed.hostname && parsed.hostname !== "open" ? parsed.hostname : "";
  const path = parsed.pathname.replace(/^\/+/, "");
  const route = [host, path].filter(Boolean).join("/");
  if (!route) {
    return "#overview";
  }
  return `#${route}${parsed.search}`;
}

// MARK: - Dynamic Capacitor Plugin Loaders (runtime-safe when bundled for Android)

interface CapacitorGlobal {
  Plugins?: {
    BarcodeScanner?: BarcodeScannerPluginAdapter;
    Camera?: CameraPluginAdapter;
    Haptics?: HapticsPluginAdapter;
    App?: AppPluginAdapter;
  };
}

async function importOptionalModule(specifier: string): Promise<Record<string, unknown> | null> {
  try {
    return (await import(/* @vite-ignore */ specifier)) as Record<string, unknown>;
  } catch {
    return null;
  }
}

async function loadRuntimePlugins(): Promise<AndroidBridgeDependencies> {
  const deps: AndroidBridgeDependencies = {};
  const capPlugins = (globalThis as unknown as { Capacitor?: CapacitorGlobal }).Capacitor?.Plugins;

  if (capPlugins?.BarcodeScanner) {
    deps.barcodeScanner = capPlugins.BarcodeScanner;
  } else {
    const mod = await importOptionalModule("@capacitor-mlkit/barcode-scanning");
    if (mod?.BarcodeScanner) {
      deps.barcodeScanner = mod.BarcodeScanner as BarcodeScannerPluginAdapter;
    }
  }

  if (capPlugins?.Camera) {
    deps.camera = capPlugins.Camera;
  } else {
    const mod = await importOptionalModule("@capacitor/camera");
    if (mod?.Camera) {
      deps.camera = mod.Camera as CameraPluginAdapter;
    }
  }

  if (capPlugins?.Haptics) {
    deps.haptics = capPlugins.Haptics;
  } else {
    const mod = await importOptionalModule("@capacitor/haptics");
    if (mod?.Haptics) {
      deps.haptics = mod.Haptics as HapticsPluginAdapter;
    }
  }

  if (capPlugins?.App) {
    deps.app = capPlugins.App;
  } else {
    const mod = await importOptionalModule("@capacitor/app");
    if (mod?.App) {
      deps.app = mod.App as AppPluginAdapter;
    }
  }

  return deps;
}

// MARK: - Bridge Factory & Installer

export function createAndroidNativeBridge(injectedDeps?: AndroidBridgeDependencies): BomcadNativeBridge {
  let runtimeDepsPromise: Promise<AndroidBridgeDependencies> | null = null;

  async function resolveDeps(): Promise<AndroidBridgeDependencies> {
    if (injectedDeps) {
      return injectedDeps;
    }
    if (!runtimeDepsPromise) {
      runtimeDepsPromise = loadRuntimePlugins();
    }
    return runtimeDepsPromise;
  }

  return Object.freeze<BomcadNativeBridge>({
    platform: "android",
    bridgeVersion: BRIDGE_VERSION,

    async getPlatformInfo(): Promise<BomcadPlatformInfo> {
      const deps = await resolveDeps();
      let appVersion = deps.appVersion ?? "2.4.43";
      if (!deps.appVersion && deps.app?.getInfo) {
        try {
          const info = await deps.app.getInfo();
          if (info.version) appVersion = info.version;
        } catch {
          // Keep default version.
        }
      }

      let barcodeSupported = Boolean(deps.barcodeScanner);
      if (deps.barcodeScanner?.isSupported) {
        try {
          const support = await deps.barcodeScanner.isSupported();
          barcodeSupported = Boolean(support.supported);
        } catch {
          // Fall back to plugin presence.
        }
      }

      const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
      const androidMatch = /Android\s+([0-9.]+)/i.exec(ua);
      const osVersion = deps.osVersion ?? (androidMatch ? `Android ${androidMatch[1]}` : "Android");

      return {
        platform: "android",
        isNative: true,
        bridgeVersion: BRIDGE_VERSION,
        appVersion,
        osVersion,
        deviceModel: deps.deviceModel ?? "Android",
        offlinePersistentStorage: true,
        capabilities: {
          barcodeScanner: barcodeSupported,
          receiptCamera: Boolean(deps.camera),
          photoLibrary: Boolean(deps.camera),
          localOCR: false,
          haptics: Boolean(deps.haptics),
        },
        supportedBarcodeFormats: [...DEFAULT_WAREHOUSE_BARCODE_FORMATS],
      };
    },

    async scanBarcode(options?: BomcadBarcodeScanOptions): Promise<BomcadBarcodeScanResult> {
      const deps = await resolveDeps();
      const scanner = deps.barcodeScanner;
      if (!scanner) {
        throw new BomcadNativeError(
          "SCANNER_UNAVAILABLE",
          "Android barcode scanner plugin (@capacitor-mlkit/barcode-scanning) is unavailable.",
        );
      }

      if (scanner.checkPermissions && scanner.requestPermissions) {
        const perm = await scanner.checkPermissions();
        if (perm.camera !== "granted" && perm.camera !== "limited") {
          const requested = await scanner.requestPermissions();
          if (requested.camera !== "granted" && requested.camera !== "limited") {
            throw new BomcadNativeError("PERMISSION_DENIED", "Camera permission is required to scan barcodes.");
          }
        }
      }

      let result: { barcodes: Array<{ rawValue?: string; displayValue?: string; format?: string }> };
      try {
        result = await scanner.scan({ formats: toMLKitFormats(options?.formats) });
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (/cancel/i.test(msg)) {
          throw new BomcadNativeError("CANCELLED", "Barcode scan was cancelled.");
        }
        throw new BomcadNativeError("SCAN_FAILED", msg || "Barcode scan failed.");
      }

      const first = result.barcodes?.[0];
      const value = (first?.rawValue ?? first?.displayValue ?? "").trim();
      if (!value) {
        throw new BomcadNativeError("CANCELLED", "No barcode was scanned.");
      }

      if (deps.haptics) {
        try {
          await deps.haptics.notification({ type: "SUCCESS" });
        } catch {
          // Haptics are optional.
        }
      }

      const now = deps.now ? deps.now() : new Date();
      return {
        value,
        format: normalizeScannedFormat(first?.format),
        scannedAt: now.toISOString(),
      };
    },

    async captureReceiptPhoto(options?: BomcadReceiptPhotoOptions): Promise<BomcadReceiptPhotoResult> {
      const deps = await resolveDeps();
      const camera = deps.camera;
      if (!camera) {
        throw new BomcadNativeError(
          "CAMERA_UNAVAILABLE",
          "Android camera plugin (@capacitor/camera) is unavailable.",
        );
      }

      const requestedQuality =
        typeof options?.quality === "number" && Number.isFinite(options.quality)
          ? options.quality
          : DEFAULT_JPEG_QUALITY;
      const clampedQuality = Math.min(1.0, Math.max(0.1, requestedQuality));
      const jpegQualityPercent = Math.round(clampedQuality * 100);

      const requestedDim =
        typeof options?.maxDimension === "number" && Number.isFinite(options.maxDimension)
          ? Math.trunc(options.maxDimension)
          : DEFAULT_MAX_PHOTO_DIMENSION;
      const clampedDim = Math.min(4096, Math.max(256, requestedDim));

      const sourceMap: Record<BomcadReceiptPhotoSource, "CAMERA" | "PHOTOS" | "PROMPT"> = {
        camera: "CAMERA",
        library: "PHOTOS",
        prompt: "PROMPT",
      };
      const source = sourceMap[options?.source ?? "prompt"] ?? "PROMPT";

      let photo: { base64String?: string; format?: string };
      try {
        photo = await camera.getPhoto({
          quality: jpegQualityPercent,
          allowEditing: false,
          resultType: "base64",
          source,
          correctOrientation: true,
          width: clampedDim,
          height: clampedDim,
        });
      } catch (err) {
        const msg = err instanceof Error ? err.message : String(err);
        if (/cancel/i.test(msg)) {
          throw new BomcadNativeError("CANCELLED", "Receipt photo capture was cancelled.");
        }
        throw new BomcadNativeError("CAPTURE_FAILED", msg || "Receipt photo capture failed.");
      }

      if (!photo.base64String) {
        throw new BomcadNativeError("INVALID_JPEG_DATA", "Camera returned no image data.");
      }

      const inspected = inspectCleanBase64JPEG(photo.base64String);
      const now = deps.now ? deps.now() : new Date();

      return {
        filename: formatReceiptFilename(now),
        mimeType: "image/jpeg",
        base64: inspected.base64,
        byteLength: inspected.byteLength,
        width: inspected.width,
        height: inspected.height,
        capturedAt: now.toISOString(),
      };
    },
  });
}

export interface InstallBridgeWindow {
  bomcadNative?: BomcadNativeBridge;
  location?: { hash: string };
  document?: {
    documentElement?: {
      setAttribute: (name: string, value: string) => void;
    };
  };
  dispatchEvent?: (event: Event) => boolean;
}

/**
 * Installs `window.bomcadNative` on Android WebView, marks `<html data-native-shell="android">`,
 * wires `bomcad://` deep links via `@capacitor/app`, and dispatches `bomcad:native-ready`.
 */
export function installBomcadNativeBridge(
  targetWindow: InstallBridgeWindow = (globalThis as unknown as InstallBridgeWindow),
  deps?: AndroidBridgeDependencies,
): BomcadNativeBridge {
  const bridge = createAndroidNativeBridge(deps);

  try {
    Object.defineProperty(targetWindow, "bomcadNative", {
      value: bridge,
      writable: false,
      configurable: true,
      enumerable: true,
    });
  } catch {
    targetWindow.bomcadNative = bridge;
  }

  targetWindow.document?.documentElement?.setAttribute("data-native-shell", "android");

  const wireAppDeepLinks = (appPlugin?: AppPluginAdapter) => {
    if (!appPlugin?.addListener) return;
    void appPlugin.addListener("appUrlOpen", (event) => {
      const hash = parseBomcadDeepLinkHash(event.url);
      if (hash && targetWindow.location) {
        targetWindow.location.hash = hash;
      }
    });
  };

  if (deps?.app) {
    wireAppDeepLinks(deps.app);
  } else if (!deps) {
    void loadRuntimePlugins().then((loaded) => wireAppDeepLinks(loaded.app));
  }

  if (typeof targetWindow.dispatchEvent === "function" && typeof CustomEvent === "function") {
    targetWindow.dispatchEvent(
      new CustomEvent("bomcad:native-ready", {
        detail: { platform: "android", bridgeVersion: BRIDGE_VERSION },
      }),
    );
  }

  return bridge;
}
