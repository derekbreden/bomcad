/**
 * React wrapper for `<bomcad-viewer>` (`/viewer/bomcad-viewer.js`).
 *
 * Per C15:
 * - Local `.mesh`, `.glb`, `.stl` files load immediately in-browser via `el.loadBytes(bytes, { name })`.
 * - `.step`, `.stp`, `.3mf` and persisted remote files load via `src="/api/v2/tenants/{tenant}/cad/models/{fileId}"`.
 * - Safely detects WebGL2 & browser runtime so Vitest / jsdom / headless software environments render
 *   a clean non-crashing fallback.
 */

import React, { useEffect, useMemo, useRef, useState } from "react";
import { bomcadApi } from "../api/client";
import type { ThemeMode } from "../types/domain";

export interface BomcadViewerLoadDetail {
  digest?: string;
  solids?: string[];
  triangles?: number;
  bounds?: { min: [number, number, number]; max: [number, number, number] };
  format?: string;
}

export interface BomcadViewerSelectDetail {
  solid: string | null;
  index?: number;
  triangles?: number;
  bounds?: { min: [number, number, number]; max: [number, number, number] };
}

export interface BomcadViewerPickDetail {
  text: string;
  pick?: Record<string, unknown>;
  request?: Record<string, unknown>;
  solid?: string | null;
  face?: number | [number, number] | null;
  sources?: Array<Record<string, unknown>> | null;
  features?: string[];
  point?: [number, number, number];
  digest?: string;
}

export interface BomcadViewerElement extends HTMLElement {
  mode: "select" | "pick";
  readonly digest?: string;
  readonly pick?: BomcadViewerPickDetail | null;
  loadBytes?: (
    bytes: Uint8Array | ArrayBuffer,
    options?: { file?: string; name?: string },
  ) => Promise<void> | void;
  select?: (name: string | null) => void;
  xray?: (names: string[]) => void;
  only?: (names: string[]) => void;
  highlight?: (names: string[]) => void;
  clear?: () => void;
  frame?: (names?: string[]) => void;
  find?: (text: string, opts?: { az?: number; el?: number }) => unknown;
  snapshot?: () => string;
}

export interface BomcadViewer3DProps {
  /** Direct model URL (e.g. `/api/v2/tenants/{tenant}/cad/models/{fileId}`). */
  src?: string;
  /** Convenience tenant slug used with `fileId` when `src` is not passed directly. */
  tenant?: string;
  /** Convenience uploaded file id resolved to `/api/v2/tenants/{tenant}/cad/models/{fileId}`. */
  fileId?: string;
  /** Local binary bytes for immediate `.mesh` / `.glb` / `.stl` preview via `loadBytes`. */
  bytes?: Uint8Array | ArrayBuffer | null;
  /** Original filename used for local format detection and pick `file:` label. */
  fileName?: string;
  /** Interaction mode (`"select"` or `"pick"`). Default `"select"`. */
  mode?: "select" | "pick";
  /** Color theme forwarded to `<bomcad-viewer theme="...">`. */
  theme?: ThemeMode | "auto";
  /** Optional solid name to highlight/select programmatically. */
  selectedSolid?: string | null;
  /** When true, switches non-selected solids (or all solids) to x-ray inspection mode. */
  xray?: boolean;
  /** Optional viewport height (default `"420px"`). */
  height?: number | string;
  className?: string;
  /** Custom fallback rendered when WebGL2 is unavailable (e.g. jsdom / Vitest / legacy browser). */
  fallback?: React.ReactNode;
  onLoad?: (detail: BomcadViewerLoadDetail) => void;
  onSelectSolid?: (detail: BomcadViewerSelectDetail) => void;
  /** Emitted with canonical pick text when the user clicks a face, edge, or part in pick mode. */
  onPick?: (pickText: string, detail: BomcadViewerPickDetail) => void;
  /** Full-detail pick alias for Wave 2 Engineering views. */
  onPickFaceEdge?: (detail: BomcadViewerPickDetail) => void;
  onError?: (message: string, detail?: { message?: string; src?: string }) => void;
}

const VIEWER_SCRIPT_URL = "/viewer/bomcad-viewer.js";
let viewerModuleLoadPromise: Promise<void> | null = null;

/**
 * Per C15: `.mesh`, `.glb`, and `.stl` decode directly in `<bomcad-viewer>.loadBytes()`.
 */
export function isLocalDirectCadFormat(filename?: string | null): boolean {
  if (!filename) return false;
  const lower = filename.trim().toLowerCase();
  return lower.endsWith(".mesh") || lower.endsWith(".glb") || lower.endsWith(".stl");
}

/**
 * Per C15: `.step`, `.stp`, and `.3mf` require server-side conversion via
 * `GET /api/v2/tenants/{tenant}/cad/models/{fileId}`.
 */
export function requiresServerCadConversion(filename?: string | null): boolean {
  if (!filename) return false;
  const lower = filename.trim().toLowerCase();
  return lower.endsWith(".step") || lower.endsWith(".stp") || lower.endsWith(".3mf");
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
      `script[data-bomcad-viewer="true"], script[src="${VIEWER_SCRIPT_URL}"]`,
    );
    if (existing) {
      if (typeof customElements !== "undefined" && customElements.get("bomcad-viewer")) {
        resolve();
        return;
      }
      existing.addEventListener("load", () => resolve(), { once: true });
      existing.addEventListener(
        "error",
        () => reject(new Error(`Failed loading ${VIEWER_SCRIPT_URL}`)),
        { once: true },
      );
      return;
    }

    const script = document.createElement("script");
    script.type = "module";
    script.src = VIEWER_SCRIPT_URL;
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
      viewerModuleLoadPromise = null;
      reject(new Error(`Failed loading ${VIEWER_SCRIPT_URL}`));
    };
    document.head.appendChild(script);
  });

  return viewerModuleLoadPromise;
}

export function BomcadViewer3D({
  src,
  tenant,
  fileId,
  bytes,
  fileName,
  mode = "select",
  theme = "auto",
  selectedSolid,
  xray = false,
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
  const [scriptReady, setScriptReady] = useState<boolean>(
    () => typeof customElements !== "undefined" && Boolean(customElements.get("bomcad-viewer")),
  );
  const [scriptError, setScriptError] = useState<string | null>(null);
  const [loadedSolids, setLoadedSolids] = useState<string[]>([]);

  const resolvedSrc = useMemo(() => {
    if (src && src.trim().length > 0) return src.trim();
    if (tenant && fileId) return bomcadApi.getCadModelUrl(tenant, fileId);
    return undefined;
  }, [src, tenant, fileId]);

  const useLocalBytes = Boolean(
    bytes && (!fileName || isLocalDirectCadFormat(fileName)) && !requiresServerCadConversion(fileName),
  );

  // Store latest callbacks in refs so DOM event listeners never churn on re-renders.
  const callbacksRef = useRef({ onLoad, onSelectSolid, onPick, onPickFaceEdge, onError });
  callbacksRef.current = { onLoad, onSelectSolid, onPick, onPickFaceEdge, onError };

  useEffect(() => {
    if (!webglReady) return;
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
          const message = err instanceof Error ? err.message : String(err);
          setScriptError(message);
          callbacksRef.current.onError?.(message, { message, src: VIEWER_SCRIPT_URL });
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
      const detail = ((ev as CustomEvent<BomcadViewerLoadDetail>).detail ??
        {}) as BomcadViewerLoadDetail;
      if (Array.isArray(detail.solids)) {
        setLoadedSolids(detail.solids);
      }
      callbacksRef.current.onLoad?.(detail);
    };

    const handleSelect = (ev: Event) => {
      const detail = ((ev as CustomEvent<BomcadViewerSelectDetail>).detail ?? {
        solid: null,
      }) as BomcadViewerSelectDetail;
      callbacksRef.current.onSelectSolid?.(detail);
    };

    const handlePick = (ev: Event) => {
      const detail = ((ev as CustomEvent<BomcadViewerPickDetail>).detail ?? {
        text: "",
      }) as BomcadViewerPickDetail;
      const pickText = typeof detail.text === "string" ? detail.text : "";
      callbacksRef.current.onPick?.(pickText, detail);
      callbacksRef.current.onPickFaceEdge?.(detail);
    };

    const handleError = (ev: Event) => {
      const detail = ((ev as CustomEvent<{ message?: string; src?: string }>).detail ?? {}) as {
        message?: string;
        src?: string;
      };
      const message = detail.message ?? "Unable to load 3D CAD model";
      callbacksRef.current.onError?.(message, detail);
    };

    el.addEventListener("load", handleLoad);
    el.addEventListener("select", handleSelect);
    el.addEventListener("pick", handlePick);
    el.addEventListener("error", handleError);

    return () => {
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

  // Load local binary bytes (`.mesh` / `.glb` / `.stl`) via `el.loadBytes`.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady || !useLocalBytes || !bytes) return;
    if (typeof el.loadBytes !== "function") return;
    try {
      const result = el.loadBytes(bytes, {
        name: fileName,
        file: fileName,
      });
      if (result && typeof (result as Promise<void>).catch === "function") {
        void (result as Promise<void>).catch((err: unknown) => {
          const message = err instanceof Error ? err.message : String(err);
          callbacksRef.current.onError?.(message, { message });
        });
      }
    } catch (err) {
      const message = err instanceof Error ? err.message : String(err);
      callbacksRef.current.onError?.(message, { message });
    }
  }, [bytes, fileName, scriptReady, useLocalBytes, webglReady]);

  // Sync programmatic solid selection and x-ray inspection state.
  useEffect(() => {
    const el = viewerRef.current;
    if (!el || !webglReady || !scriptReady) return;
    if (selectedSolid && typeof el.select === "function") {
      el.select(selectedSolid);
    } else if (!selectedSolid && typeof el.clear === "function") {
      el.clear();
    }
    if (xray) {
      if (selectedSolid && typeof el.only === "function") {
        el.only([selectedSolid]);
      } else if (loadedSolids.length > 0 && typeof el.xray === "function") {
        el.xray(loadedSolids);
      }
    }
  }, [selectedSolid, xray, loadedSolids, webglReady, scriptReady]);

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
          {scriptError ? "3D Viewer Module Unavailable" : "WebGL2 3D Viewport Unavailable"}
        </strong>
        <span style={{ fontSize: "12px", maxWidth: "420px" }}>
          {scriptError
            ? scriptError
            : "This browser or test environment does not expose WebGL2. Switch to schematic inspection or open in a WebGL2 browser."}
        </span>
      </div>
    );
  }

  return React.createElement("bomcad-viewer", {
    ref: (node: BomcadViewerElement | null) => {
      viewerRef.current = node;
    },
    className,
    src: !useLocalBytes ? resolvedSrc : undefined,
    file: fileName,
    mode,
    theme,
    "data-testid": "bomcad-viewer-3d",
    style: {
      display: "block",
      width: "100%",
      height: styleHeight,
    },
  });
}
