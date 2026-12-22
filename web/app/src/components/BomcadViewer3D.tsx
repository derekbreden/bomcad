/**
 * React wrapper for `<bomcad-viewer>` (`/viewer/bomcad-viewer.js`).
 *
 * - Local `.mesh`, `.glb`, and `.stl` files decode directly in-browser via `el.loadBytes(bytes, { name })`.
 * - `.step`, `.stp`, `.3mf`, `.gltf`, and `.obj` files convert server-side through `/api/.../cad/models/{fileId}`.
 * - Authenticated `/api/...` model URLs fetch converted `.mesh` bytes via `bomcadApi.fetchBinary(...)`
 *   (sending HttpOnly cookies + Bearer Authorization) and feed `el.loadBytes(...)` directly so Tauri
 *   WebViews and Bearer-token sessions never hit 401 inside `<bomcad-viewer>`.
 * - Public non-`/api/` URLs still pass through the `src` attribute directly.
 * - Safely detects WebGL2 & browser runtime so Vitest / jsdom / headless software environments render
 *   a clean non-crashing fallback.
 */

import React, { useEffect, useMemo, useRef, useState } from "react";
import { bomcadApi } from "../api/client";
import { workbenchAsset } from "../lib/workbenchAsset";
import type { ThemeMode } from "../types/domain";

export interface BomcadViewerBounds {
  min: [number, number, number];
  max: [number, number, number];
}

export interface ModelDimension {
  kind: "edge" | "gap" | "radius" | "diameter";
  solid: string;
  mm: number;
  points: [[number, number, number], [number, number, number]];
}

export interface BomcadViewerFeatureRef {
  id?: string;
  label?: string;
  key?: string;
}

export interface BomcadViewerPickGeometry {
  kind?: "plane" | "cylinder" | "curved" | "straight" | "arc" | "circle" | "curve" | "click" | string;
  n?: [number, number, number];
  thru?: [number, number, number];
  r?: number;
  d?: number;
  radius?: number;
  diameter?: number;
  axis?: [number, number, number];
  dir?: [number, number, number];
  center?: [number, number, number];
  near?: [number, number, number];
  a?: [number, number, number];
  b?: [number, number, number];
  length?: number;
  circumference?: number;
  area?: number;
  point?: [number, number, number];
  [key: string]: unknown;
}

export interface BomcadViewerLoadDetail {
  digest?: string;
  solids?: string[];
  triangles?: number;
  bounds?: BomcadViewerBounds;
  format?: string;
}

export interface BomcadViewerSelectDetail {
  solid: string | null;
  index?: number;
  triangles?: number;
  bounds?: BomcadViewerBounds;
}

export interface BomcadViewerPickDetail {
  text: string;
  pick?: BomcadViewerPickGeometry;
  request?: Record<string, unknown>;
  solid?: string | null;
  face?: number | [number, number] | null;
  sources?: Array<Record<string, unknown>> | null;
  features?: Array<string | BomcadViewerFeatureRef>;
  point?: [number, number, number];
  digest?: string;
}

export interface ModelLayer {
  name: string;
  label: string;
  color?: number;
  opacity?: number;
}

export interface BomcadViewerElement extends HTMLElement {
  showMeasurement?: (points?: number[][]) => void;
  showLayers?: (layers: ModelLayer[] | null, points?: number[][]) => void;
  mode: "select" | "pick" | "measure";
  readonly digest?: string;
  readonly pick?: BomcadViewerPickDetail | null;
  loadBytes?: (
    bytes: Uint8Array | ArrayBuffer,
    options?: { file?: string; name?: string; inputUnit?: "mm" | "m" | "in"; keepView?: boolean },
  ) => Promise<void> | void;
  showMoveDirection?: (name: string | undefined, axis: number | undefined) => void;
  select?: (name: string | null) => void;
  xray?: (names: string[]) => void;
  only?: (names: string[]) => void;
  isolate?: (name: string | null) => void;
  highlight?: (names: string[]) => void;
  clear?: () => void;
  frame?: (names?: string[]) => void;
  find?: (text: string, opts?: { az?: number; el?: number }) => unknown;
  snapshot?: () => string;
}

export interface BomcadViewer3DProps {
  /** Direct model URL (e.g. `/api/tenants/{tenant}/cad/models/{fileId}`). */
  src?: string;
  /** Convenience tenant slug used with `fileId` when `src` is not passed directly. */
  tenant?: string;
  /** Convenience uploaded file id resolved to `/api/tenants/{tenant}/cad/models/{fileId}`. */
  fileId?: string;
  /** Local binary bytes for immediate `.mesh` / `.glb` / `.stl` preview via `loadBytes`. */
  bytes?: Uint8Array | ArrayBuffer | null;
  /** Original filename used for local format detection and pick `file:` label. */
  fileName?: string;
  inputUnit?: "mm" | "m" | "in";
  /** Interaction mode (`"select"` or `"pick"`). Default `"select"`. */
  mode?: BomcadViewerElement["mode"];
  /** Color theme forwarded to `<bomcad-viewer theme="...">`. */
  theme?: ThemeMode | "auto";
  /** Optional solid name to highlight/select programmatically. */
  selectedSolid?: string | null;
  moveDirection?: { solid: string; axis: number };
  keepView?: boolean;
  /** Only this solid is visible. Pass null to restore the surrounding solids. */
  isolatedSolid?: string | null;
  /** When true, switches non-selected solids (or all solids) to x-ray inspection mode. */
  xray?: boolean;
  /** When true, hides `<bomcad-viewer>`'s built-in floating toolbar & sha256 info strip. */
  hideBuiltinToolbar?: boolean;
  /** When true, renders transparent background so host studio lighting shows through cleanly. */
  transparent?: boolean;
  /** Incrementing signal that frames the full 3D scene in the camera. */
  frameSignal?: number;
  layers?: ModelLayer[];
  measuredPoints?: number[][];
  onMeasure?: (reading: { dimension?: ModelDimension; hint?: string }) => void;
  frameParts?: string[];
  /** Optional viewport height (default `"420px"`). */
  height?: number | string;
  className?: string;
  /** Custom fallback rendered when WebGL2 is unavailable (e.g. jsdom / Vitest / legacy browser). */
  fallback?: React.ReactNode;
  onLoad?: (detail: BomcadViewerLoadDetail) => void;
  onSelectSolid?: (detail: BomcadViewerSelectDetail) => void;
  /** Emitted with canonical pick text when the user clicks a face, edge, or part in pick mode. */
  onPick?: (pickText: string, detail: BomcadViewerPickDetail) => void;
  /** Full-detail pick alias for Engineering views. */
  onPickFaceEdge?: (detail: BomcadViewerPickDetail) => void;
  onError?: (message: string, detail?: { message?: string; src?: string }) => void;
}

const VIEWER_SCRIPT = "viewer/bomcad-viewer.js";
const VIEWER_SCRIPT_URLS = [workbenchAsset(VIEWER_SCRIPT), "/" + VIEWER_SCRIPT];
let viewerModuleLoadPromise: Promise<void> | null = null;

/** File picker accept list for user-facing 3D CAD model uploads. */
export const CAD_MODEL_FILE_ACCEPT = ".step,.stp,.3mf,.glb,.gltf,.stl,.obj";

/** File picker accept list for 3D CAD models plus 2D PDF drawings. */
export const CAD_AND_DRAWING_FILE_ACCEPT = ".step,.stp,.3mf,.glb,.gltf,.stl,.obj,.pdf";

/** File picker accept list for PDM Vault uploads (drawings and 3D CAD models). */
export const PDM_VAULT_FILE_ACCEPT = ".pdf,.step,.stp,.3mf,.glb,.gltf,.stl,.obj,.dxf";

/**
 * `.mesh`, `.glb`, and `.stl` decode directly in `<bomcad-viewer>.loadBytes()`.
 */
export function isLocalDirectCadFormat(filename?: string | null): boolean {
  if (!filename) return false;
  const lower = filename.trim().toLowerCase();
  return lower.endsWith(".mesh") || lower.endsWith(".glb") || lower.endsWith(".stl");
}

/**
 * `.step`, `.stp`, `.3mf`, `.gltf`, and `.obj` convert server-side to `.mesh` for viewing.
 */
export function requiresServerCadConversion(filename?: string | null): boolean {
  if (!filename) return false;
  const lower = filename.trim().toLowerCase();
  return (
    lower.endsWith(".step") ||
    lower.endsWith(".stp") ||
    lower.endsWith(".3mf") ||
    lower.endsWith(".gltf") ||
    lower.endsWith(".obj")
  );
}

function isAuthenticatedApiUrl(url?: string): boolean {
  if (!url) return false;
  const trimmed = url.trim();
  if (!trimmed) return false;
  if (trimmed.startsWith("/api/")) return true;
  try {
    const origin =
      typeof window !== "undefined" && window.location.origin && window.location.origin !== "null"
        ? window.location.origin
        : "http://localhost";
    const parsed = new URL(trimmed, origin);
    return parsed.pathname.startsWith("/api/");
  } catch {
    return trimmed.includes("/api/");
  }
}

function isFlatMeshBytes(bytes: Uint8Array): boolean {
  if (bytes.byteLength < 6) return false;
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  const headLen = view.getUint32(0, true);
  return headLen >= 2 && 4 + headLen <= bytes.byteLength && bytes[4] === 0x7b;
}

function resolveLoadBytesName(rawName: string | undefined, bytes: Uint8Array): string {
  const cleaned = rawName?.trim();
  if (!cleaned) return "model.mesh";
  // Server `/cad/models/{id}` always serves converted flat `.mesh` payloads; prevent
  // `scene-file.js` from forcing STL parsing when the original upload ended in `.stl`.
  if (isFlatMeshBytes(bytes) && /\.stl$/i.test(cleaned)) {
    return cleaned.replace(/\.stl$/i, ".mesh");
  }
  return cleaned;
}

function normalizeVec3(raw: unknown): [number, number, number] | undefined {
  if (!Array.isArray(raw) || raw.length < 3) return undefined;
  const x = Number(raw[0]);
  const y = Number(raw[1]);
  const z = Number(raw[2]);
  if (!Number.isFinite(x) || !Number.isFinite(y) || !Number.isFinite(z)) return undefined;
  return [x, y, z];
}

function normalizeBounds(raw: unknown): BomcadViewerBounds | undefined {
  if (!raw || typeof raw !== "object") return undefined;
  const rec = raw as { min?: unknown; max?: unknown };
  const min = normalizeVec3(rec.min);
  const max = normalizeVec3(rec.max);
  if (!min || !max) return undefined;
  return { min, max };
}

function readDocumentTheme(): ThemeMode {
  if (typeof document !== "undefined" && document.documentElement.dataset.theme === "dark") {
    return "dark";
  }
  return "light";
}

function ensureToolbarStyleRule(): void {
  if (typeof document === "undefined") return;
  if (document.querySelector('style[data-bomcad-viewer-host-style="true"]')) return;
  const style = document.createElement("style");
  style.dataset.bomcadViewerHostStyle = "true";
  style.textContent = `
    bomcad-viewer[data-hide-toolbar="true"]::part(toolbar),
    bomcad-viewer[data-hide-toolbar="true"]::part(info) { display: none !important; }
  `;
  document.head.appendChild(style);
}

/**
 * Safely checks whether the current runtime supports WebGL2 without triggering jsdom warnings.
 */
export function supportsWebGL2(): boolean {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return false;
  }
  const ua = typeof navigator !== "undefined" ? navigator.userAgent : "";
  if (/jsdom/i.test(ua)) {
    return false;
  }
  if (typeof window.WebGL2RenderingContext === "undefined") {
    return false;
  }
  try {
    const canvas = document.createElement("canvas");
    const ctx = canvas.getContext("webgl2");
    return Boolean(ctx);
  } catch {
    return false;
  }
}

function ensureViewerScriptLoaded(): Promise<void> {
  if (typeof window === "undefined" || typeof document === "undefined") {
    return Promise.resolve();
  }
  if (typeof customElements !== "undefined" && customElements.get("bomcad-viewer")) {
    return Promise.resolve();
  }
  if (viewerModuleLoadPromise) {
    return viewerModuleLoadPromise;
  }

  viewerModuleLoadPromise = new Promise<void>((resolve, reject) => {
    const existing = document.querySelector<HTMLScriptElement>(
      `script[data-bomcad-viewer="true"]`,
    );
    if (existing) {
      if (typeof customElements !== "undefined" && customElements.get("bomcad-viewer")) {
        resolve();
        return;
      }
      existing.addEventListener("load", () => resolve(), { once: true });
      existing.addEventListener(
        "error",
        () => reject(new Error("Unable to load the 3D viewer module.")),
        { once: true },
      );
      return;
    }

    const tryLoad = (idx: number) => {
      const url = VIEWER_SCRIPT_URLS[idx];
      const script = document.createElement("script");
      script.type = "module";
      script.src = url;
      script.dataset.bomcadViewer = "true";
      script.onload = () => {
        if (typeof customElements !== "undefined" && typeof customElements.whenDefined === "function") {
          void customElements
            .whenDefined("bomcad-viewer")
            .then(() => resolve())
            .catch(() => resolve());
        } else {
          resolve();
        }
      };
      script.onerror = () => {
        script.remove();
        if (idx + 1 < VIEWER_SCRIPT_URLS.length) {
          tryLoad(idx + 1);
        } else {
          viewerModuleLoadPromise = null;
          reject(new Error("Unable to load the 3D viewer module."));
        }
      };
      document.head.appendChild(script);
    };

    tryLoad(0);
  });

  return viewerModuleLoadPromise;
}

export function BomcadViewer3D({
  src,
  tenant,
  fileId,
  bytes,
  fileName,
  inputUnit,
  mode = "select",
  theme = "auto",
  selectedSolid,
  moveDirection,
  keepView = false,
  isolatedSolid,
  xray = false,
  hideBuiltinToolbar = false,
  transparent = false,
  frameSignal,
  layers,
  measuredPoints,
  onMeasure,
  frameParts,
  height = 420,
  className,
  fallback,
  onLoad,
  onSelectSolid,
  onPick,
  onPickFaceEdge,
  onError,
}: BomcadViewer3DProps) {
  const webglReady = useMemo(() => supportsWebGL2(), []);
  const viewerRef = useRef<BomcadViewerElement | null>(null);
  const hadSelectionOrXrayRef = useRef(false);
  const [scriptReady, setScriptReady] = useState<boolean>(
    () => typeof customElements !== "undefined" && Boolean(customElements.get("bomcad-viewer")),
  );
  const [scriptError, setScriptError] = useState<string | null>(null);
  const [loadingRemote, setLoadingRemote] = useState<boolean>(false);
  const [loadedSolids, setLoadedSolids] = useState<string[]>([]);
  const [documentTheme, setDocumentTheme] = useState<ThemeMode>(readDocumentTheme);

  useEffect(() => {
    if (theme !== "auto" || typeof document === "undefined") return;
    setDocumentTheme(readDocumentTheme());
    if (typeof MutationObserver === "undefined") return;
    const observer = new MutationObserver(() => {
      setDocumentTheme(readDocumentTheme());
    });
    observer.observe(document.documentElement, {
      attributes: true,
      attributeFilter: ["data-theme"],
    });
    return () => observer.disconnect();
  }, [theme]);

  const resolvedTheme: ThemeMode = theme === "auto" ? documentTheme : theme;

  const resolvedSrc = useMemo(() => {
    if (src && src.trim().length > 0) return src.trim();
    if (tenant && fileId) return bomcadApi.getCadModelUrl(tenant, fileId);
    return undefined;
  }, [src, tenant, fileId]);

  const useLocalBytes = Boolean(
    bytes && (!fileName || isLocalDirectCadFormat(fileName)) && !requiresServerCadConversion(fileName),
  );
  const useAuthenticatedFetch = Boolean(
    !useLocalBytes && resolvedSrc && isAuthenticatedApiUrl(resolvedSrc),
  );
  const hasModelSource = Boolean(useLocalBytes || resolvedSrc);
  const movingSolid = moveDirection?.solid;
  const moveAxis = moveDirection?.axis;

  // Store latest callbacks in refs so DOM event listeners never churn on re-renders.
  const callbacksRef = useRef({ onLoad, onSelectSolid, onPick, onPickFaceEdge, onMeasure, onError });
  callbacksRef.current = { onLoad, onSelectSolid, onPick, onPickFaceEdge, onMeasure, onError };

  useEffect(() => {
    if (!webglReady) return;
    ensureToolbarStyleRule();
    let cancelled = false;
    ensureViewerScriptLoaded()
      .then(() => {
        if (!cancelled) {
          setScriptReady(true);
          setScriptError(null);
        }
      })
      .catch((err) => {
        if (!cancelled) {
          const message = err instanceof Error ? err.message : "Unable to load the 3D viewer module.";
          setScriptError(message);
          callbacksRef.current.onError?.(message, { message, src: VIEWER_SCRIPT_URLS[0] });
        }
      });
    return () => {
      cancelled = true;
    };
  }, [webglReady]);

  // Attach `<bomcad-viewer>` custom events.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady) return;

    const handleLoad = (ev: Event) => {
      const raw = ((ev as CustomEvent<Record<string, unknown>>).detail ?? {}) as Record<string, unknown>;
      const solids = Array.isArray(raw.solids)
        ? raw.solids.map((s) => String(s)).filter((s) => s.length > 0)
        : undefined;
      if (solids) {
        setLoadedSolids(solids);
      }
      const detail: BomcadViewerLoadDetail = {
        digest: typeof raw.digest === "string" ? raw.digest : undefined,
        solids,
        triangles: typeof raw.triangles === "number" && Number.isFinite(raw.triangles) ? raw.triangles : undefined,
        bounds: normalizeBounds(raw.bounds),
        format: typeof raw.format === "string" ? raw.format : undefined,
      };
      callbacksRef.current.onLoad?.(detail);
    };

    const handleSelect = (ev: Event) => {
      const raw = ((ev as CustomEvent<Record<string, unknown>>).detail ?? {}) as Record<string, unknown>;
      const detail: BomcadViewerSelectDetail = {
        solid: typeof raw.solid === "string" && raw.solid.trim().length > 0 ? raw.solid : null,
        index: typeof raw.index === "number" ? raw.index : undefined,
        triangles: typeof raw.triangles === "number" && Number.isFinite(raw.triangles) ? raw.triangles : undefined,
        bounds: normalizeBounds(raw.bounds),
      };
      callbacksRef.current.onSelectSolid?.(detail);
    };

    const handlePick = (ev: Event) => {
      const raw = ((ev as CustomEvent<Record<string, unknown>>).detail ?? {}) as Record<string, unknown>;
      const pickObj =
        raw.pick && typeof raw.pick === "object" ? (raw.pick as BomcadViewerPickGeometry) : undefined;
      const point = normalizeVec3(raw.point) ?? normalizeVec3(pickObj?.point);
      const rawFace = raw.face;
      let normalizedFace: number | [number, number] | null = null;
      if (Array.isArray(rawFace) && rawFace.length >= 2) {
        normalizedFace = [Number(rawFace[0]), Number(rawFace[1])];
      } else if (typeof rawFace === "number" && Number.isFinite(rawFace)) {
        normalizedFace = rawFace >= 0 ? rawFace : null;
      }
      const rawFeatures = Array.isArray(raw.features)
        ? (raw.features as Array<string | BomcadViewerFeatureRef>)
        : undefined;

      const detail: BomcadViewerPickDetail = {
        text: typeof raw.text === "string" ? raw.text : "",
        pick: pickObj,
        request:
          raw.request && typeof raw.request === "object"
            ? (raw.request as Record<string, unknown>)
            : undefined,
        solid: typeof raw.solid === "string" ? raw.solid : null,
        face: normalizedFace,
        sources: Array.isArray(raw.sources) ? (raw.sources as Array<Record<string, unknown>>) : null,
        features: rawFeatures,
        point,
        digest: typeof raw.digest === "string" ? raw.digest : undefined,
      };
      callbacksRef.current.onPick?.(detail.text, detail);
      callbacksRef.current.onPickFaceEdge?.(detail);
    };

    const handleError = (ev: Event) => {
      const detail = ((ev as CustomEvent<{ message?: string; src?: string }>).detail ?? {}) as {
        message?: string;
        src?: string;
      };
      const message = detail.message ?? "Unable to load 3D CAD model.";
      callbacksRef.current.onError?.(message, detail);
    };

    const handleMeasure = (ev: Event) => callbacksRef.current.onMeasure?.((ev as CustomEvent).detail);
    el.addEventListener("measure", handleMeasure);
    el.addEventListener("load", handleLoad);
    el.addEventListener("select", handleSelect);
    el.addEventListener("pick", handlePick);
    el.addEventListener("error", handleError);

    return () => {
      el.removeEventListener("measure", handleMeasure);
      el.removeEventListener("load", handleLoad);
      el.removeEventListener("select", handleSelect);
      el.removeEventListener("pick", handlePick);
      el.removeEventListener("error", handleError);
    };
  }, [webglReady, scriptReady]);

  // Sync mode attribute / property cleanly.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady) return;
    el.setAttribute("mode", mode);
    if ("mode" in el) {
      try {
        el.mode = mode;
      } catch {
        // Ignore if custom element upgrade has not completed yet.
      }
    }
  }, [mode, webglReady, scriptReady]);

  // Trigger camera frame when requested by host toolbar.
  useEffect(() => {
    if (!frameSignal) return;
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady) return;
    if (typeof el.frame === "function") {
      el.frame();
    }
  }, [frameSignal, webglReady, scriptReady]);

  // Load local binary bytes (`.mesh` / `.glb` / `.stl`) via `el.loadBytes`.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady || !useLocalBytes || !bytes) return;
    let cancelled = false;

    const load = async () => {
      if (typeof el.loadBytes !== "function" && typeof customElements !== "undefined") {
        await customElements.whenDefined("bomcad-viewer");
      }
      if (cancelled || typeof el.loadBytes !== "function") return;
      const u8 = bytes instanceof Uint8Array ? bytes : new Uint8Array(bytes);
      const safeName = resolveLoadBytesName(fileName, u8);
      await el.loadBytes(u8, { name: safeName, file: safeName, inputUnit, keepView });
    };

    void load().catch((err: unknown) => {
      if (cancelled) return;
      const message = err instanceof Error ? err.message : "Unable to read 3D CAD file.";
      callbacksRef.current.onError?.(message, { message });
    });

    return () => {
      cancelled = true;
    };
  }, [bytes, fileName, inputUnit, keepView, scriptReady, useLocalBytes, webglReady]);

  useEffect(() => {
    if (webglReady && scriptReady) viewerRef.current?.showMoveDirection?.(movingSolid, moveAxis);
  }, [movingSolid, moveAxis, webglReady, scriptReady]);

  // Authenticated binary fetch for `/api/...` CAD model endpoints so Bearer & Tauri sessions work cleanly.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady || !useAuthenticatedFetch || !resolvedSrc) {
      setLoadingRemote(false);
      return;
    }
    let cancelled = false;
    setLoadingRemote(true);

    const loadAuthenticated = async () => {
      const buffer = await bomcadApi.fetchBinary(resolvedSrc);
      if (cancelled) return;
      if (typeof el.loadBytes !== "function" && typeof customElements !== "undefined") {
        await customElements.whenDefined("bomcad-viewer");
      }
      if (cancelled || typeof el.loadBytes !== "function") return;
      const u8 = new Uint8Array(buffer);
      const safeName = resolveLoadBytesName(fileName, u8);
      await el.loadBytes(u8, { name: safeName, file: safeName });
      if (!cancelled) {
        setLoadingRemote(false);
      }
    };

    void loadAuthenticated().catch((err: unknown) => {
      if (cancelled) return;
      setLoadingRemote(false);
      const rawMsg = err instanceof Error ? err.message : String(err);
      const cleanMsg =
        /401|403|unauth/i.test(rawMsg)
          ? "Sign in to load this 3D model."
          : rawMsg || "Unable to load 3D CAD model.";
      callbacksRef.current.onError?.(cleanMsg, { message: cleanMsg, src: resolvedSrc });
    });

    return () => {
      cancelled = true;
    };
  }, [resolvedSrc, fileName, scriptReady, useAuthenticatedFetch, webglReady]);

  // Sync programmatic solid selection and x-ray inspection state without clearing picks on initial load.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady) return;
    if (selectedSolid && typeof el.select === "function") {
      hadSelectionOrXrayRef.current = true;
      el.select(selectedSolid);
    } else if (!selectedSolid && !xray && hadSelectionOrXrayRef.current && typeof el.clear === "function") {
      hadSelectionOrXrayRef.current = false;
      el.clear();
    }
    if (xray) {
      hadSelectionOrXrayRef.current = true;
      if (selectedSolid && typeof el.only === "function") {
        el.only([selectedSolid]);
      } else if (loadedSolids.length > 0 && typeof el.xray === "function") {
        el.xray(loadedSolids);
      }
    }
    if (isolatedSolid !== undefined) el.isolate?.(isolatedSolid);
  }, [selectedSolid, isolatedSolid, xray, loadedSolids, webglReady, scriptReady]);

  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady || !loadedSolids.length) return;
    if (layers) el.showLayers?.(layers, measuredPoints);
    else if (measuredPoints) el.showMeasurement?.(measuredPoints);
  }, [layers, measuredPoints, loadedSolids, webglReady, scriptReady]);

  useEffect(() => {
    if (frameParts && loadedSolids.length) viewerRef.current?.frame?.(frameParts);
  }, [frameParts, loadedSolids]);

  const styleHeight = typeof height === "number" ? `${height}px` : height;

  if (!webglReady || scriptError) {
    if (fallback !== undefined) {
      return <>{fallback}</>;
    }
    return (
      <div
        className={className}
        data-testid="bomcad-viewer-fallback"
        style={{
          height: styleHeight,
          display: "flex",
          flexDirection: "column",
          alignItems: "center",
          justifyContent: "center",
          gap: "8px",
          padding: "20px",
          border: "1px solid var(--border-hairline)",
          borderRadius: "var(--radius-md)",
          background: "var(--bg-panel)",
          color: "var(--text-secondary)",
          textAlign: "center",
        }}
      >
        <strong style={{ color: "var(--text-primary)", fontSize: "13px" }}>
          {scriptError ? "3D Viewer Unavailable" : "Interactive 3D Viewport Unavailable"}
        </strong>
        <span style={{ fontSize: "12px", maxWidth: "420px" }}>
          {scriptError
            ? scriptError
            : "This browser environment does not support WebGL2. Switch to Schematic View or open in a WebGL2-capable browser."}
        </span>
      </div>
    );
  }

  return (
    <div
      style={{
        position: "relative",
        width: "100%",
        height: styleHeight,
        overflow: "hidden",
      }}
    >
      {React.createElement("bomcad-viewer", {
        ref: (node: BomcadViewerElement | null) => {
          viewerRef.current = node;
        },
        className,
        src: !useLocalBytes && !useAuthenticatedFetch ? resolvedSrc : undefined,
        file: fileName,
        measure: onMeasure ? "" : undefined,
        mode,
        theme: resolvedTheme,
        transparent: transparent ? "" : undefined,
        "data-hide-toolbar": hideBuiltinToolbar || !hasModelSource ? "true" : undefined,
        "data-testid": "bomcad-viewer-3d",
        style: {
          display: "block",
          width: "100%",
          height: "100%",
        },
      })}
      {loadingRemote && (
        <div
          data-testid="bomcad-viewer-loading"
          style={{
            position: "absolute",
            inset: 0,
            display: "flex",
            alignItems: "center",
            justifyContent: "center",
            background: "color-mix(in srgb, var(--bg-panel) 72%, transparent)",
            color: "var(--text-secondary)",
            fontSize: "13px",
            fontWeight: 500,
            pointerEvents: "none",
          }}
        >
          Loading 3D geometry…
        </div>
      )}
    </div>
  );
}
