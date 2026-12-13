// Unified native macOS WebKit bridge for Operations and Books (web/app + fallback).
// Runs synchronously before ES module scripts so all /api/v2/* fetches route in-process
// through Swift WebAppBridge -> Rust bomcad-ffi v2_bridge -> bomcad_server::v2::v2_nested_router.
(() => {
  if (window.__BOMCAD_NATIVE_READY__) return;
  window.__BOMCAD_NATIVE_READY__ = true;

  // Provide an explicit absolute /api/v2 base so URL resolution never relies on
  // opaque custom-scheme window.location.origin ("null") in WebKit.
  if (location.protocol && location.host) {
    window.__BOMCAD_API_BASE__ = location.protocol + "//" + location.host + "/api/v2";
  }

  const postNative = (message) => {
    const handlers = window.webkit && window.webkit.messageHandlers;
    const handler = handlers && (handlers.bomcadApp || handlers.operations);
    if (!handler) {
      return Promise.reject(new Error("Native Bomcad bridge is unavailable."));
    }
    return handler.postMessage(message);
  };

  const base64ToBytes = (b64) => {
    if (!b64) return new Uint8Array(0);
    if (typeof Uint8Array.fromBase64 === "function") {
      return Uint8Array.fromBase64(b64);
    }
    const binary = atob(b64);
    const bytes = new Uint8Array(binary.length);
    for (let i = 0; i < binary.length; i += 1) {
      bytes[i] = binary.charCodeAt(i);
    }
    return bytes;
  };

  const bytesToBase64 = (bytes) => {
    if (!bytes || bytes.length === 0) return "";
    if (typeof bytes.toBase64 === "function") {
      return bytes.toBase64();
    }
    let binary = "";
    const chunk = 0x8000;
    for (let i = 0; i < bytes.length; i += chunk) {
      binary += String.fromCharCode.apply(null, bytes.subarray(i, i + chunk));
    }
    return btoa(binary);
  };

  const extractHeaders = (rawHeaders) => {
    const out = {};
    if (!rawHeaders) return out;
    const h = new Headers(rawHeaders);
    h.forEach((value, key) => {
      const lower = key.toLowerCase();
      if (!lower.startsWith("x-bomcad-")) {
        out[key] = value;
      }
    });
    return out;
  };

  const encodeBody = async (rawBody) => {
    if (rawBody == null) return { body: "", bodyBase64: "" };
    if (typeof rawBody === "string") return { body: rawBody, bodyBase64: "" };
    if (rawBody instanceof URLSearchParams) return { body: rawBody.toString(), bodyBase64: "" };
    if (rawBody instanceof ArrayBuffer) {
      return { body: "", bodyBase64: bytesToBase64(new Uint8Array(rawBody)) };
    }
    if (ArrayBuffer.isView(rawBody)) {
      return {
        body: "",
        bodyBase64: bytesToBase64(
          new Uint8Array(rawBody.buffer, rawBody.byteOffset, rawBody.byteLength)
        ),
      };
    }
    if (typeof Blob !== "undefined" && rawBody instanceof Blob) {
      const buf = await rawBody.arrayBuffer();
      return { body: "", bodyBase64: bytesToBase64(new Uint8Array(buf)) };
    }
    return { body: String(rawBody), bodyBase64: "" };
  };

  const originalFetch = window.fetch.bind(window);
  window.fetch = async (input, options = {}) => {
    const isRequest = typeof Request !== "undefined" && input instanceof Request;
    const rawUrl = isRequest ? input.url : String(input instanceof URL ? input.href : input);
    const url = new URL(rawUrl, location.href);

    if (url.protocol !== location.protocol || url.host !== location.host) {
      throw new Error("Only local workspace requests are available in Bomcad.");
    }

    const signal = options.signal || (isRequest ? input.signal : undefined);
    if (signal && signal.aborted) {
      throw new DOMException("The request was aborted.", "AbortError");
    }

    const isV2 = url.pathname === "/api/v2" || url.pathname.startsWith("/api/v2/");
    if (!isV2) {
      return originalFetch(input, options);
    }

    const method = (options.method || (isRequest ? input.method : "GET")).toUpperCase();
    const headers = extractHeaders(options.headers || (isRequest ? input.headers : undefined));
    let rawBody = options.body;
    if (rawBody === undefined && isRequest && method !== "GET" && method !== "HEAD") {
      const clone = input.clone();
      const buf = await clone.arrayBuffer();
      if (buf.byteLength > 0) rawBody = buf;
    }
    const { body, bodyBase64 } = await encodeBody(rawBody);

    const payload = {
      type: "v2Request",
      method,
      path: url.pathname + url.search,
      headers,
      body,
      bodyBase64,
    };

    const reply = await postNative(payload);
    const status = Number(reply.status || 200);
    const respHeaders = new Headers(reply.headers || {});
    if (reply.contentType && !respHeaders.has("Content-Type")) {
      respHeaders.set("Content-Type", reply.contentType);
    }
    if (reply.contentDisposition && !respHeaders.has("Content-Disposition")) {
      respHeaders.set("Content-Disposition", reply.contentDisposition);
    }
    if (reply.sha256 && !respHeaders.has("X-Bomcad-Sha256")) {
      respHeaders.set("X-Bomcad-Sha256", reply.sha256);
    }
    if (reply.odataVersion && !respHeaders.has("OData-Version")) {
      respHeaders.set("OData-Version", reply.odataVersion);
    }

    if (status === 204 || status === 205 || status === 304) {
      return new Response(null, { status, headers: respHeaders });
    }
    const bytes = base64ToBytes(reply.body || "");
    return new Response(bytes, { status, headers: respHeaders });
  };

  const applyDisplay = (theme, density) => {
    const root = document.documentElement;
    const cleanTheme = theme === "dark" ? "dark" : "light";
    const cleanDensity = density === "dense" ? "dense" : "comfortable";
    root.dataset.theme = cleanTheme;
    root.dataset.density = cleanDensity;
    root.classList.toggle("dark", cleanTheme === "dark");
    root.style.colorScheme = cleanTheme;
    try {
      localStorage.setItem("bomcad.theme", cleanTheme);
      localStorage.setItem("bomcad.density", cleanDensity);
    } catch {}
    window.dispatchEvent(
      new CustomEvent("bomcad:display", {
        detail: { theme: cleanTheme, density: cleanDensity },
      })
    );
  };

  const applyRoute = (detail = {}) => {
    const root = document.documentElement;
    if (detail.area) root.dataset.area = detail.area;
    if (detail.tenant) {
      try { localStorage.setItem("bomcad.tenant", detail.tenant); } catch {}
    }
    if (detail.route) {
      root.dataset.route = detail.route;
      const targetHash = "#" + detail.route;
      if (location.hash !== targetHash) {
        location.hash = targetHash;
      }
    }
    window.dispatchEvent(new CustomEvent("bomcad:route", { detail }));
  };

  const params = new URLSearchParams(location.search);
  applyDisplay(params.get("theme") || "light", params.get("density") || "comfortable");
  if (params.get("area")) document.documentElement.dataset.area = params.get("area");
  if (params.get("tenant")) {
    try { localStorage.setItem("bomcad.tenant", params.get("tenant")); } catch {}
  }
  if (location.hash.length > 1) {
    document.documentElement.dataset.route = location.hash.slice(1);
  }

  window.setDisplay = applyDisplay;
  window.setBomcadRoute = applyRoute;

  const nativeApi = {
    host: "macos",
    apiPrefix: "/api/v2",
    getContext: () => postNative({ type: "context" }),
    navigate: (route, area) => postNative({ type: "navigate", route: String(route || ""), area: String(area || "") }),
    openDeepLink: (url) => postNative({ type: "deepLink", url: String(url || "") }),
    openPart: (partId) => postNative({ type: "openPart", partId: String(partId || "") }),
    previewPDF: (base64, title = "Document") =>
      postNative({ type: "previewPDF", body: String(base64 || ""), title: String(title || "Document") }),
    saveDownload: (base64, filename = "download.bin", contentType = "application/octet-stream") =>
      postNative({
        type: "saveDownload",
        body: String(base64 || ""),
        filename: String(filename || "download.bin"),
        contentType: String(contentType || "application/octet-stream"),
      }),
    bytesToBase64,
    base64ToBytes,
  };
  window.__BOMCAD_NATIVE__ = nativeApi;

  const handleDownloadAnchor = async (anchor) => {
    const href = anchor.getAttribute("href") || "";
    const filename = anchor.getAttribute("download") || "download";
    if (!href) return;
    if (href.startsWith("data:")) {
      const comma = href.indexOf(",");
      if (comma > 0) {
        const meta = href.slice(5, comma);
        const contentType = meta.split(";")[0] || "application/octet-stream";
        const body = meta.includes(";base64")
          ? href.slice(comma + 1)
          : bytesToBase64(new TextEncoder().encode(decodeURIComponent(href.slice(comma + 1))));
        await nativeApi.saveDownload(body, filename, contentType);
      }
      return;
    }
    const resp = await window.fetch(href);
    if (!resp.ok) return;
    const contentType = resp.headers.get("Content-Type") || "application/octet-stream";
    const buf = new Uint8Array(await resp.arrayBuffer());
    const b64 = bytesToBase64(buf);
    if (contentType.includes("application/pdf") && !anchor.hasAttribute("download")) {
      await nativeApi.previewPDF(b64, filename);
    } else {
      await nativeApi.saveDownload(b64, filename, contentType);
    }
  };

  document.addEventListener("click", (event) => {
    const deepLink = event.target.closest('a[href^="bomcad:"], [data-bomcad-link]');
    if (deepLink) {
      event.preventDefault();
      const target = deepLink.getAttribute("href") || deepLink.getAttribute("data-bomcad-link");
      if (target) nativeApi.openDeepLink(target).catch(() => {});
      return;
    }
    const partTarget = event.target.closest("[data-part-360], [data-bomcad-part]");
    if (partTarget) {
      event.preventDefault();
      const partId =
        partTarget.getAttribute("data-bomcad-part") || partTarget.getAttribute("data-part-360");
      if (partId) nativeApi.openPart(partId).catch(() => {});
      return;
    }
    const downloadLink = event.target.closest("a[download]");
    if (downloadLink) {
      event.preventDefault();
      handleDownloadAnchor(downloadLink).catch(() => {});
    }
  });
})();
