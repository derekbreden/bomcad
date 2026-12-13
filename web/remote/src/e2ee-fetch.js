// Binary-safe E2EE Fetch Transport Shim for Bomcad Paired Remote Access.
//
// Intercepts `/api/v2/*` (and optional legacy `/api/*`) HTTP requests and tunnels them
// over the audited P-256 ECDH + AES-256-GCM relay channel (or an isolated MessagePort).
// Binary payloads (PDFs, CPA `.zip` exports, receipts, images, 3D meshes) travel as raw
// base64-encoded bytes and are reconstructed as exact `Uint8Array` Responses — NEVER
// passed through UTF-8 `.text()` decoding.

export const V2_API_PREFIX = "/api/v2/";
export const SUPPORTED_METHODS = new Set(["GET", "HEAD", "POST", "PUT", "PATCH", "DELETE"]);
const WRITE_METHODS = new Set(["POST", "PUT", "PATCH", "DELETE"]);
const NULL_BODY_STATUSES = new Set([204, 205, 304]);

const SAFE_REQUEST_HEADERS = new Set([
  "accept",
  "content-type",
  "idempotency-key",
  "x-idempotency-key",
  "if-match",
  "if-none-match",
  "x-request-id",
]);

const FORBIDDEN_HEADER_PREFIXES = ["x-bomcad-"];
const FORBIDDEN_HEADERS = new Set(["authorization", "cookie", "host", "origin", "referer"]);

const SAFE_RESPONSE_HEADERS = new Set([
  "content-type",
  "content-disposition",
  "etag",
  "cache-control",
  "x-request-id",
  "x-bomcad-export-sha256",
  "x-bomcad-basis",
]);

const BINARY_MEDIA_TYPES = new Set([
  "application/pdf",
  "application/zip",
  "application/x-zip-compressed",
  "application/gzip",
  "application/x-gzip",
  "application/octet-stream",
  "application/vnd.sqlite3",
  "application/x-sqlite3",
  "model/gltf-binary",
  "model/stl",
]);

const BINARY_MEDIA_PREFIXES = ["image/", "model/", "audio/", "video/", "font/"];

const BASE64_RE = /^[A-Za-z0-9+/]*={0,2}$/;

/**
 * Returns true when `contentType` represents a binary payload that must never be
 * decoded or re-encoded as UTF-8 text (PDFs, CPA `.zip` exports, receipts, meshes).
 */
export function isBinaryContentType(contentType) {
  const media = String(contentType || "")
    .split(";")[0]
    .trim()
    .toLowerCase();
  if (!media) return false;
  if (BINARY_MEDIA_TYPES.has(media)) return true;
  return BINARY_MEDIA_PREFIXES.some((prefix) => media.startsWith(prefix));
}

/**
 * Chunked binary-safe Base64 encoder (`Uint8Array` / `ArrayBuffer` -> standard base64).
 */
export function encodeBase64(input) {
  let bytes;
  if (input instanceof Uint8Array) {
    bytes = input;
  } else if (input instanceof ArrayBuffer) {
    bytes = new Uint8Array(input);
  } else if (ArrayBuffer.isView(input)) {
    bytes = new Uint8Array(input.buffer, input.byteOffset, input.byteLength);
  } else {
    throw new TypeError("encodeBase64 expects a Uint8Array, ArrayBuffer, or ArrayBufferView");
  }

  if (typeof Buffer === "function" && typeof Buffer.from === "function") {
    return Buffer.from(bytes.buffer, bytes.byteOffset, bytes.byteLength).toString("base64");
  }

  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return btoa(binary);
}

/**
 * Strict binary-safe Base64 decoder (standard base64 -> exact `Uint8Array`).
 * Never passes binary data through UTF-8 string decoding.
 */
export function decodeBase64(encoded) {
  if (typeof encoded !== "string") {
    throw new TypeError("decodeBase64 expects a base64 string");
  }
  const clean = encoded.replace(/[\r\n\s]+/g, "");
  if (clean.length === 0) return new Uint8Array(0);
  if (clean.length % 4 !== 0 || !BASE64_RE.test(clean)) {
    throw new Error("Invalid base64 payload in E2EE response");
  }

  if (typeof Buffer === "function" && typeof Buffer.from === "function") {
    const buf = Buffer.from(clean, "base64");
    return new Uint8Array(buf.buffer, buf.byteOffset, buf.byteLength);
  }

  const binary = atob(clean);
  const out = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) {
    out[i] = binary.charCodeAt(i);
  }
  return out;
}

function hasControlChars(str) {
  for (let i = 0; i < str.length; i++) {
    const code = str.charCodeAt(i);
    if (code <= 0x1f || code === 0x7f) return true;
  }
  return false;
}

/**
 * Validates and normalizes an incoming fetch URL/Request into a safe relative API path.
 * Returns `null` when the URL is outside the intercepted API prefix.
 * Throws on path traversal, external origin spoofing, or malformed API URLs.
 */
export function normalizeApiPath(input, { allowLegacyApi = false } = {}) {
  let rawUrl;
  if (typeof input === "string") {
    rawUrl = input;
  } else if (input instanceof URL) {
    rawUrl = input.toString();
  } else if (input && typeof input === "object" && typeof input.url === "string") {
    rawUrl = input.url;
  } else {
    return null;
  }

  const trimmed = rawUrl.trim();
  if (!trimmed || hasControlChars(trimmed)) {
    throw new Error("Invalid request URL.");
  }

  let relPath = trimmed;
  if (/^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(trimmed) || trimmed.startsWith("//")) {
    let parsed;
    try {
      parsed = new URL(trimmed);
    } catch {
      throw new Error("Malformed request URL.");
    }
    const currentOrigin =
      typeof globalThis.location === "object" &&
      typeof globalThis.location.origin === "string" &&
      globalThis.location.origin !== "null"
        ? globalThis.location.origin
        : null;
    if (!currentOrigin || parsed.origin !== currentOrigin) {
      return null;
    }
    relPath = `${parsed.pathname}${parsed.search}${parsed.hash}`;
  }

  const isV2 = relPath === "/api/v2" || relPath.startsWith(V2_API_PREFIX) || relPath.startsWith("/api/v2?");
  const isLegacy = allowLegacyApi && /^\/api\/[A-Za-z0-9_-]/.test(relPath);
  if (!isV2 && !isLegacy) {
    return null;
  }

  if (relPath.length > 4096 || relPath.includes("#") || relPath.includes("\\")) {
    throw new Error("Disallowed characters in API path.");
  }

  const [pathname, query = ""] = relPath.split("?");
  let decodedPath;
  try {
    decodedPath = decodeURIComponent(pathname);
  } catch {
    throw new Error("Malformed percent-encoding in API path.");
  }
  if (
    decodedPath.includes("\\") ||
    decodedPath.includes("\0") ||
    pathname.split("/").some((seg) => seg === "..") ||
    decodedPath.split("/").some((seg) => seg === "..")
  ) {
    throw new Error("Path traversal is forbidden.");
  }

  return query ? `${pathname}?${query}` : pathname;
}

/**
 * Filters request headers to safe transport metadata and strips any client-forged
 * privilege or host-identity headers (`X-Bomcad-*`, `Cookie`, `Authorization`).
 */
export function sanitizeRequestHeaders(rawHeaders) {
  const out = {};
  if (!rawHeaders) return out;

  const entries =
    typeof Headers !== "undefined" && rawHeaders instanceof Headers
      ? [...rawHeaders.entries()]
      : Array.isArray(rawHeaders)
        ? rawHeaders
        : typeof rawHeaders === "object"
          ? Object.entries(rawHeaders)
          : [];

  for (const [rawKey, rawVal] of entries) {
    const key = String(rawKey || "").trim().toLowerCase();
    if (!key || FORBIDDEN_HEADERS.has(key)) continue;
    if (FORBIDDEN_HEADER_PREFIXES.some((prefix) => key.startsWith(prefix))) continue;
    if (!SAFE_REQUEST_HEADERS.has(key)) continue;
    const val = String(rawVal ?? "").trim();
    if (!val || hasControlChars(val)) continue;
    out[key] = val;
  }
  return out;
}

function isPlainObject(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function makeRequestId() {
  if (typeof globalThis.crypto?.randomUUID === "function") {
    return globalThis.crypto.randomUUID();
  }
  return `req-${Date.now().toString(36)}-${Math.random().toString(36).slice(2, 12)}`;
}

/**
 * Serializes a Fetch request body for E2EE tunneling without corrupting binary uploads
 * (receipts, PDFs, images, `.zip` archives, `.mesh`/`.step` CAD files).
 */
export async function serializeRequestBody(body, contentType = "") {
  if (body === undefined || body === null) {
    return {};
  }

  if (body instanceof Uint8Array || body instanceof ArrayBuffer || ArrayBuffer.isView(body)) {
    return {
      body_base64: encodeBase64(body),
      content_type: contentType || "application/octet-stream",
    };
  }

  if (typeof Blob !== "undefined" && body instanceof Blob) {
    const buf = await body.arrayBuffer();
    return {
      body_base64: encodeBase64(new Uint8Array(buf)),
      content_type: body.type || contentType || "application/octet-stream",
    };
  }

  if (typeof FormData !== "undefined" && body instanceof FormData) {
    const parts = [];
    for (const [name, value] of body.entries()) {
      if (typeof Blob !== "undefined" && value instanceof Blob) {
        const buf = await value.arrayBuffer();
        parts.push({
          name,
          filename: typeof value.name === "string" && value.name ? value.name : "upload.bin",
          content_type: value.type || "application/octet-stream",
          body_base64: encodeBase64(new Uint8Array(buf)),
        });
      } else {
        parts.push({ name, value: String(value) });
      }
    }
    return {
      multipart: parts,
      content_type: "multipart/form-data",
    };
  }

  if (typeof URLSearchParams !== "undefined" && body instanceof URLSearchParams) {
    return {
      body_text: body.toString(),
      content_type: contentType || "application/x-www-form-urlencoded; charset=utf-8",
    };
  }

  if (typeof body === "string") {
    const media = String(contentType || "").split(";")[0].trim().toLowerCase();
    if (isBinaryContentType(media)) {
      const bytes = new Uint8Array(body.length);
      for (let i = 0; i < body.length; i++) bytes[i] = body.charCodeAt(i) & 0xff;
      return { body_base64: encodeBase64(bytes), content_type: contentType };
    }
    if (!media || media === "application/json" || media.endsWith("+json")) {
      try {
        const parsed = JSON.parse(body);
        return { body: parsed, content_type: "application/json" };
      } catch {
        // Fall through to raw text when not JSON.
      }
    }
    return {
      body_text: body,
      content_type: contentType || "text/plain; charset=utf-8",
    };
  }

  if (isPlainObject(body) || Array.isArray(body)) {
    return {
      body,
      content_type: contentType || "application/json",
    };
  }

  throw new TypeError("Unsupported request body type for E2EE transport");
}

/**
 * Reconstructs a standard Fetch `Response` from an E2EE tunnel reply.
 * Binary payloads (`body_base64`, `bytes_base64`, or `Uint8Array`) are passed straight
 * into `new Response(uint8Array, ...)` with zero UTF-8 text conversion.
 */
export function buildFetchResponse(reply) {
  if (!reply || typeof reply !== "object") {
    return Response.json(
      { ok: false, error: { code: "bad_gateway", message: "Empty response from paired host." } },
      { status: 502 },
    );
  }

  const rawStatus = Number(reply.status);
  const status = Number.isInteger(rawStatus) && rawStatus >= 200 && rawStatus <= 599 ? rawStatus : 200;

  const headers = new Headers();
  if (reply.headers && typeof reply.headers === "object") {
    for (const [k, v] of Object.entries(reply.headers)) {
      const key = String(k || "").trim().toLowerCase();
      if (!SAFE_RESPONSE_HEADERS.has(key)) continue;
      if (v !== undefined && v !== null && !hasControlChars(String(v))) {
        headers.set(key, String(v));
      }
    }
  }
  if (reply.content_type && !headers.has("content-type")) {
    headers.set("content-type", String(reply.content_type));
  }
  if (reply.content_disposition && !headers.has("content-disposition")) {
    headers.set("content-disposition", String(reply.content_disposition));
  }
  if (reply.etag && !headers.has("etag")) {
    headers.set("etag", String(reply.etag));
  }

  if (NULL_BODY_STATUSES.has(status)) {
    return new Response(null, { status, headers });
  }

  if (reply.bytes instanceof Uint8Array) {
    if (!headers.has("content-type")) headers.set("content-type", "application/octet-stream");
    return new Response(reply.bytes, { status, headers });
  }

  const b64 = typeof reply.body_base64 === "string"
    ? reply.body_base64
    : typeof reply.bytes_base64 === "string"
      ? reply.bytes_base64
      : null;
  if (b64 !== null) {
    const bytes = decodeBase64(b64);
    if (!headers.has("content-type")) headers.set("content-type", "application/octet-stream");
    return new Response(bytes, { status, headers });
  }

  if (typeof reply.body_text === "string") {
    if (!headers.has("content-type")) headers.set("content-type", "text/plain; charset=utf-8");
    return new Response(reply.body_text, { status, headers });
  }

  if (!headers.has("content-type")) {
    headers.set("content-type", "application/json; charset=utf-8");
  }
  const jsonPayload = reply.body !== undefined ? reply.body : { ok: status < 400 };
  return new Response(JSON.stringify(jsonPayload), { status, headers });
}

function abortError(signal) {
  if (signal?.reason !== undefined) return signal.reason;
  if (typeof DOMException === "function") {
    return new DOMException("The operation was aborted.", "AbortError");
  }
  const err = new Error("The operation was aborted.");
  err.name = "AbortError";
  return err;
}

function withSignalAndTimeout(promiseFactory, { signal, timeoutMs }) {
  if (signal?.aborted) {
    return Promise.reject(abortError(signal));
  }
  return new Promise((resolve, reject) => {
    let settled = false;
    const cleanup = () => {
      if (timer !== null) clearTimeout(timer);
      signal?.removeEventListener?.("abort", onAbort);
    };
    const onAbort = () => {
      if (settled) return;
      settled = true;
      cleanup();
      reject(abortError(signal));
    };
    const timer =
      Number.isFinite(timeoutMs) && timeoutMs > 0
        ? setTimeout(() => {
            if (settled) return;
            settled = true;
            cleanup();
            const err = new Error("Paired host timed out before replying.");
            err.code = "timeout";
            reject(err);
          }, timeoutMs)
        : null;

    signal?.addEventListener?.("abort", onAbort, { once: true });

    Promise.resolve()
      .then(promiseFactory)
      .then(
        (value) => {
          if (settled) return;
          settled = true;
          cleanup();
          resolve(value);
        },
        (err) => {
          if (settled) return;
          settled = true;
          cleanup();
          reject(err);
        },
      );
  });
}

function isUnknownMethodError(err) {
  const code = String(err?.code || "").toLowerCase();
  const msg = String(err?.message || "").toLowerCase();
  return (
    code === "unknown_method" ||
    code === "method_not_found" ||
    code === "unsupported" ||
    msg.includes("unknown method")
  );
}

/**
 * Creates a drop-in Fetch implementation that intercepts `/api/v2/*` (and optional legacy
 * `/api/*`) calls and tunnels them over the encrypted E2EE relay channel (`tunnel.call`).
 */
export function createE2eeFetch({
  tunnel,
  getProject = () => null,
  getTenant = () => null,
  isActive = () => true,
  timeoutMs = 60_000,
  rpcMethod = "api.v2.request",
  allowLegacyApi = false,
  fallbackFetch = null,
} = {}) {
  if (!tunnel || typeof tunnel.call !== "function") {
    throw new TypeError("createE2eeFetch requires a tunnel with a .call(method, params) function");
  }

  return async function e2eeFetch(input, init = {}) {
    const isRequestObj = typeof Request !== "undefined" && input instanceof Request;
    const path = normalizeApiPath(input, { allowLegacyApi });

    if (path === null) {
      if (typeof fallbackFetch === "function") {
        return fallbackFetch(input, init);
      }
      return Response.json(
        { ok: false, error: { code: "forbidden", message: "External network access is blocked over paired E2EE." } },
        { status: 403 },
      );
    }

    const method = String(init.method || (isRequestObj ? input.method : "GET")).toUpperCase();
    if (!SUPPORTED_METHODS.has(method)) {
      return Response.json(
        { ok: false, error: { code: "method_not_allowed", message: `Unsupported HTTP method ${method}.` } },
        { status: 405 },
      );
    }

    const signal = init.signal || (isRequestObj ? input.signal : undefined);
    if (signal?.aborted) {
      throw abortError(signal);
    }
    if (!isActive()) {
      return Response.json(
        { ok: false, error: { code: "disconnected", message: "Paired connection is no longer active." } },
        { status: 503 },
      );
    }

    const headers = sanitizeRequestHeaders(init.headers ?? (isRequestObj ? input.headers : undefined));
    let rawBody = init.body;
    if (rawBody === undefined && isRequestObj && method !== "GET" && method !== "HEAD") {
      // Read Request body as raw ArrayBuffer so binary uploads (PDF/receipt/ZIP) are never corrupted.
      const ab = await input.clone().arrayBuffer();
      if (ab.byteLength > 0) {
        const ct = headers["content-type"] || "";
        if (isBinaryContentType(ct)) {
          rawBody = new Uint8Array(ab);
        } else {
          rawBody = new TextDecoder().decode(ab);
        }
      }
    }

    const serialized =
      method === "GET" || method === "HEAD"
        ? {}
        : await serializeRequestBody(rawBody, headers["content-type"] || "");

    const project = typeof getProject === "function" ? getProject() : null;
    const tenant = typeof getTenant === "function" ? getTenant() : null;

    const payload = {
      method,
      path,
      ...(Object.keys(headers).length ? { headers } : {}),
      ...(typeof project === "string" && project.trim() ? { project: project.trim() } : {}),
      ...(typeof tenant === "string" && tenant.trim() ? { tenant: tenant.trim() } : {}),
      ...serialized,
    };

    if (WRITE_METHODS.has(method)) {
      payload.request_id = headers["idempotency-key"] || headers["x-idempotency-key"] || makeRequestId();
    }

    const isV2Path = path === "/api/v2" || path.startsWith(V2_API_PREFIX) || path.startsWith("/api/v2?");
    const targetRpc = isV2Path ? rpcMethod : "app.request";

    try {
      const reply = await withSignalAndTimeout(
        async () => {
          try {
            return await tunnel.call(targetRpc, payload);
          } catch (err) {
            // Backwards-compatible fallback for older hosts that only expose `app.request`.
            if (targetRpc === "api.v2.request" && isUnknownMethodError(err) && !WRITE_METHODS.has(method)) {
              const fallbackPayload = {
                method,
                path,
                ...(payload.project ? { project: payload.project } : {}),
                ...(payload.tenant ? { tenant: payload.tenant } : {}),
              };
              return await tunnel.call("app.request", fallbackPayload);
            }
            throw err;
          }
        },
        { signal, timeoutMs },
      );

      if (signal?.aborted) throw abortError(signal);
      if (!isActive()) {
        return Response.json(
          { ok: false, error: { code: "disconnected", message: "Access changed during this request." } },
          { status: 503 },
        );
      }

      return buildFetchResponse(reply);
    } catch (err) {
      if (err?.name === "AbortError") throw err;
      const status = err?.code === "timeout" ? 504 : err?.code === "forbidden" ? 403 : 502;
      return Response.json(
        {
          ok: false,
          error: {
            code: err?.code || "tunnel_error",
            message: err?.message || "Paired host did not complete this request.",
          },
        },
        { status },
      );
    }
  };
}

/**
 * Creates a binary-safe Fetch implementation for an opaque-origin sandboxed iframe,
 * tunneling `/api/v2/*` (and optional legacy `/api/*`) calls over a private `MessagePort`.
 */
export function createPortE2eeFetch(
  port,
  { allowLegacyApi = true, timeoutMs = 60_000, healthHandler = null } = {},
) {
  const pending = new Map();

  port.onmessage = ({ data }) => {
    if (!data || !data.id) return;
    const resolve = pending.get(data.id);
    if (!resolve) return;
    pending.delete(data.id);
    resolve(data);
  };

  return async function portE2eeFetch(input, init = {}) {
    const isRequestObj = typeof Request !== "undefined" && input instanceof Request;
    const rawPath = typeof input === "string" ? input : input?.url;
    if (typeof healthHandler === "function" && (rawPath === "/api/health" || rawPath === "/api/v2/health")) {
      const handled = healthHandler(rawPath);
      if (handled) return handled;
    }

    let path;
    try {
      path = normalizeApiPath(input, { allowLegacyApi });
    } catch (err) {
      return Response.json(
        { ok: false, error: { code: "bad_request", message: err.message } },
        { status: 400 },
      );
    }

    if (path === null) {
      return Response.json(
        { ok: false, error: { code: "forbidden", message: "This file is unavailable over the paired connection." } },
        { status: 403 },
      );
    }

    const method = String(init.method || (isRequestObj ? input.method : "GET")).toUpperCase();
    if (!SUPPORTED_METHODS.has(method)) {
      return Response.json(
        { ok: false, error: { code: "method_not_allowed", message: `Unsupported HTTP method ${method}.` } },
        { status: 405 },
      );
    }

    const signal = init.signal || (isRequestObj ? input.signal : undefined);
    if (signal?.aborted) {
      throw abortError(signal);
    }

    const headers = sanitizeRequestHeaders(init.headers ?? (isRequestObj ? input.headers : undefined));
    let rawBody = init.body;
    if (rawBody === undefined && isRequestObj && method !== "GET" && method !== "HEAD") {
      const ab = await input.clone().arrayBuffer();
      if (ab.byteLength > 0) {
        rawBody = isBinaryContentType(headers["content-type"] || "")
          ? new Uint8Array(ab)
          : new TextDecoder().decode(ab);
      }
    }

    const serialized =
      method === "GET" || method === "HEAD"
        ? {}
        : await serializeRequestBody(rawBody, headers["content-type"] || "");

    const id = makeRequestId();
    const msg = {
      id,
      method,
      path,
      ...(Object.keys(headers).length ? { headers } : {}),
      ...(WRITE_METHODS.has(method) ? { request_id: headers["idempotency-key"] || id } : {}),
      ...serialized,
    };

    try {
      const data = await withSignalAndTimeout(
        () =>
          new Promise((resolve) => {
            pending.set(id, resolve);
            port.postMessage(msg);
          }),
        { signal, timeoutMs },
      );

      if (signal?.aborted) throw abortError(signal);
      if (data?.error) {
        return Response.json(
          { ok: false, error: typeof data.error === "string" ? data.error : data.error.message || "Request denied." },
          { status: Number(data.status) || 403 },
        );
      }
      return buildFetchResponse(data.reply);
    } catch (err) {
      pending.delete(id);
      if (err?.name === "AbortError") throw err;
      return Response.json(
        {
          ok: false,
          error:
            err?.code === "timeout"
              ? "The paired host did not reply. Refresh and check the record before retrying."
              : err?.message || "Paired request failed.",
        },
        { status: err?.code === "timeout" ? 504 : 502 },
      );
    }
  };
}

/**
 * Installs the E2EE `/api/v2/*` fetch shim on `target` (default `globalThis`) and returns
 * an `uninstall()` cleanup function restoring the previous `fetch`.
 */
export function installE2eeFetch(target = globalThis, options = {}) {
  const prevFetch = typeof target.fetch === "function" ? target.fetch.bind(target) : null;
  const shimmed = createE2eeFetch({
    ...options,
    fallbackFetch: options.fallbackFetch !== undefined ? options.fallbackFetch : prevFetch,
  });
  target.fetch = shimmed;
  return function uninstallE2eeFetch() {
    if (target.fetch === shimmed) {
      if (prevFetch) target.fetch = prevFetch;
      else delete target.fetch;
    }
  };
}
