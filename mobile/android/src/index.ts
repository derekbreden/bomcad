export {
  BRIDGE_VERSION,
  BomcadNativeError,
  DEFAULT_JPEG_QUALITY,
  DEFAULT_MAX_PHOTO_DIMENSION,
  DEFAULT_WAREHOUSE_BARCODE_FORMATS,
  MAX_RECEIPT_PHOTO_BYTES,
  createAndroidNativeBridge,
  formatReceiptFilename,
  inspectCleanBase64JPEG,
  installBomcadNativeBridge,
  normalizeScannedFormat,
  parseBomcadDeepLinkHash,
  toMLKitFormats,
} from "./native-bridge.js";

export type {
  AndroidBridgeDependencies,
  AppPluginAdapter,
  BarcodeScannerPluginAdapter,
  BomcadBarcodeFormat,
  BomcadBarcodeScanOptions,
  BomcadBarcodeScanResult,
  BomcadNativeBridge,
  BomcadPlatformCapabilities,
  BomcadPlatformInfo,
  BomcadReceiptPhotoOptions,
  BomcadReceiptPhotoResult,
  BomcadReceiptPhotoSource,
  CameraPluginAdapter,
  HapticsPluginAdapter,
  InspectedJpeg,
  InstallBridgeWindow,
} from "./native-bridge.js";

export {
  PAIRED_RELAY_URL,
  ServerPolicyError,
  authorizeServerConnection,
  isLocalNetworkHost,
  isLoopbackHost,
  validateServerURL,
} from "./server-policy.js";

export type { ServerTransportClass, ValidatedServerURL } from "./server-policy.js";
