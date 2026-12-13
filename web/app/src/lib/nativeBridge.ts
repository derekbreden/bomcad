/**
 * Safe typed wrapper for:
 * - `window.bomcadNative` (iOS WKWebView & Android Capacitor v6 camera receipt + Apple Vision OCR + barcode scan)
 * - `window.__BOMCAD_NATIVE__` (macOS native shell actions)
 *
 * All calls fail-safe gracefully in standard desktop/mobile browsers so browser UI falls back
 * to `<input type="file">` and standard download links without throwing.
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
  mimeType: "image/jpeg" | string;
  /** Clean single-line RFC 4648 base64 JPEG payload (no `data:` prefix, no CR/LF). */
  base64: string;
  byteLength: number;
  width: number;
  height: number;
  /** Optional on-device Apple Vision / ML Kit extracted OCR text. */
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
  platform: "ios" | "android" | string;
  isNative: boolean;
  bridgeVersion: string;
  appVersion: string;
  osVersion: string;
  deviceModel: string;
  offlinePersistentStorage: boolean;
  capabilities: BomcadPlatformCapabilities;
  supportedBarcodeFormats: BomcadBarcodeFormat[];
}

export interface BomcadNativeBridge {
  readonly platform: "ios" | "android" | string;
  readonly bridgeVersion: string;
  getPlatformInfo(): Promise<BomcadPlatformInfo>;
  scanBarcode(options?: BomcadBarcodeScanOptions): Promise<BomcadBarcodeScanResult>;
  captureReceiptPhoto(options?: BomcadReceiptPhotoOptions): Promise<BomcadReceiptPhotoResult>;
}

export interface MacNativeBridge {
  readonly platform?: "macos" | string;
  readonly version?: string;
  openExternalUrl?: (url: string) => Promise<void> | void;
  revealInFinder?: (path: string) => Promise<void> | void;
  openCadInMacApp?: (
    target: string,
    options?: { pick?: string; view?: string; tenant?: string },
  ) => Promise<void> | void;
  saveFileDialog?: (args: {
    filename: string;
    mimeType: string;
    base64: string;
  }) => Promise<{ savedPath?: string; cancelled?: boolean }>;
  notify?: (title: string, body?: string) => Promise<void> | void;
  postAction?: (action: string, payload?: Record<string, unknown>) => Promise<unknown> | void;
}

declare global {
  interface Window {
    bomcadNative?: BomcadNativeBridge;
    __BOMCAD_NATIVE__?: MacNativeBridge;
  }
}

export function getNativeBridge(): BomcadNativeBridge | null {
  if (typeof window === "undefined") return null;
  const bridge = window.bomcadNative;
  if (
    bridge &&
    typeof bridge.captureReceiptPhoto === "function" &&
    typeof bridge.scanBarcode === "function"
  ) {
    return bridge;
  }
  return null;
}

export function getMacNativeBridge(): MacNativeBridge | null {
  if (typeof window === "undefined") return null;
  return window.__BOMCAD_NATIVE__ ?? null;
}

export function isNativeMobileShell(): boolean {
  return getNativeBridge() !== null;
}

export function isMacNativeShell(): boolean {
  return getMacNativeBridge() !== null;
}

export function hasNativeReceiptCamera(): boolean {
  return typeof getNativeBridge()?.captureReceiptPhoto === "function";
}

export function hasNativeBarcodeScanner(): boolean {
  return typeof getNativeBridge()?.scanBarcode === "function";
}

export async function getNativePlatformInfo(): Promise<BomcadPlatformInfo | null> {
  const bridge = getNativeBridge();
  if (!bridge || typeof bridge.getPlatformInfo !== "function") {
    return null;
  }
  try {
    return await bridge.getPlatformInfo();
  } catch {
    return null;
  }
}

/**
 * Triggers native iOS/Android receipt camera capture (with optional Apple Vision OCR).
 * Returns `null` when running in a standard web browser so callers fall back to file input.
 */
export async function captureReceiptNative(
  options?: BomcadReceiptPhotoOptions,
): Promise<BomcadReceiptPhotoResult | null> {
  const bridge = getNativeBridge();
  if (!bridge) return null;
  return await bridge.captureReceiptPhoto({
    source: options?.source ?? "prompt",
    quality: options?.quality ?? 0.8,
    maxDimension: options?.maxDimension ?? 2048,
  });
}

/**
 * Triggers native iOS/Android warehouse barcode & CNC traveler QR scanner.
 * Returns `null` when running in a standard web browser so callers fall back to text entry.
 */
export async function scanBarcodeNative(
  options?: BomcadBarcodeScanOptions,
): Promise<BomcadBarcodeScanResult | null> {
  const bridge = getNativeBridge();
  if (!bridge) return null;
  return await bridge.scanBarcode({
    prompt: options?.prompt,
    formats: options?.formats ?? [...DEFAULT_WAREHOUSE_BARCODE_FORMATS],
  });
}

/**
 * Hands off a heavy 3D CAD file or model URL to Bomcad for Mac when hosted inside the macOS app.
 * Returns `true` if handled natively, `false` in plain browser contexts.
 */
export async function openCadInMacAppNative(
  target: string,
  options?: { pick?: string; view?: string; tenant?: string },
): Promise<boolean> {
  const mac = getMacNativeBridge();
  if (!mac) return false;
  if (typeof mac.openCadInMacApp === "function") {
    await mac.openCadInMacApp(target, options);
    return true;
  }
  if (typeof mac.postAction === "function") {
    await mac.postAction("open_cad", { target, ...options });
    return true;
  }
  return false;
}

/**
 * Dispatches an arbitrary macOS native bridge action when `window.__BOMCAD_NATIVE__` is mounted.
 * Returns `false` gracefully in standard browser sessions.
 */
export async function triggerMacNativeAction(
  action: string,
  payload?: Record<string, unknown>,
): Promise<boolean> {
  const mac = getMacNativeBridge();
  if (!mac || typeof mac.postAction !== "function") return false;
  await mac.postAction(action, payload);
  return true;
}
