// Paired application access and sandboxed workspace host over the E2EE relay channel.
//
// Supports both project-scoped grants and standalone host/tenant grants so Operations
// and Books (and `/api/v2/*` tenants) work without requiring an open CAD project on the host.
// Neither the sandboxed frame nor its MessageChannel ever receives pairing keys or raw tunnel credentials.

import {
  SUPPORTED_METHODS,
  V2_API_PREFIX,
  normalizeApiPath,
  sanitizeRequestHeaders,
} from "./e2ee-fetch.js";

const REQUEST_ID_RE = /^[A-Za-z0-9_.-]{8,128}$/;
const WRITE_METHODS = new Set(["POST", "PUT", "PATCH", "DELETE"]);

function isPlainObject(value) {
  if (!value || typeof value !== "object" || Array.isArray(value)) return false;
  const proto = Object.getPrototypeOf(value);
  return proto === Object.prototype || proto === null;
}

function isValidRequestId(id) {
  return typeof id === "string" && REQUEST_ID_RE.test(id) && !id.includes("..");
}

function normalizeTenantList(raw) {
  const list = Array.isArray(raw) ? raw : [];
  const seen = new Set();
  const out = [];
  for (const item of list) {
    if (typeof item === "string") {
      const slug = item.trim();
      if (!slug || seen.has(slug)) continue;
      seen.add(slug);
      out.push({ slug, name: slug, areas: ["engineering", "operations", "books"] });
      continue;
    }
    if (!item || typeof item !== "object") continue;
    const slug = String(item.slug || item.id || "").trim();
    if (!slug || seen.has(slug)) continue;
    seen.add(slug);
    const rawAreas = Array.isArray(item.areas) ? item.areas : ["engineering", "operations", "books"];
    const areas = [...new Set(rawAreas.map((a) => String(a || "").trim().toLowerCase()).filter((a) =>
      ["engineering", "operations", "books"].includes(a)
    ))];
    out.push({
      slug,
      name: String(item.display_name || item.name || slug),
      areas: areas.length ? areas : ["engineering", "operations", "books"],
    });
  }
  return out;
}

function isV2Path(path) {
  return typeof path === "string" && (path === "/api/v2" || path.startsWith(V2_API_PREFIX) || path.startsWith("/api/v2?"));
}

/**
 * Validates and forwards a single API request from the sandboxed workspace frame
 * over the E2EE tunnel. Enforces strict path/method/payload checks and fails closed
 * if access disconnects or changes mid-flight.
 */
export async function pairedRequest(tunnel, project, request, active, { standalone = false, tenant = null } = {}) {
  if (!active()) throw new Error("This connection is no longer active.");
  if (!request || typeof request !== "object") throw new Error("Invalid operation.");

  const { method, path, body, body_base64, body_text, multipart, content_type, headers, request_id } = request;
  if (typeof method !== "string") throw new Error("Unavailable on this connection.");

  const v2 = isV2Path(path);
  let normalizedPath;
  try {
    normalizedPath = normalizeApiPath(path, { allowLegacyApi: true });
  } catch {
    throw new Error("Unavailable on this connection.");
  }
  if (!normalizedPath) throw new Error("Unavailable on this connection.");

  if (v2) {
    if (!SUPPORTED_METHODS.has(method)) {
      throw new Error("Unavailable on this connection.");
    }
  } else {
    if (!["GET", "POST"].includes(method)) {
      throw new Error("Unavailable on this connection.");
    }
    if (!standalone) {
      if (typeof project !== "string" || !project.trim()) {
        throw new Error("Invalid operation.");
      }
    } else if (project !== null && project !== undefined && (typeof project !== "string" || !project.trim())) {
      throw new Error("Invalid operation.");
    }
  }

  const params = { method, path: normalizedPath };
  if (typeof project === "string" && project.trim()) {
    params.project = project.trim();
  }
  if (v2 && typeof tenant === "string" && tenant.trim()) {
    params.tenant = tenant.trim();
  }

  const safeHeaders = sanitizeRequestHeaders(headers);
  if (v2 && Object.keys(safeHeaders).length > 0) {
    params.headers = safeHeaders;
  }

  if (WRITE_METHODS.has(method)) {
    if (!isValidRequestId(request_id)) throw new Error("Invalid operation.");
    params.request_id = request_id;

    if (typeof body_base64 === "string") {
      if (!v2) throw new Error("Invalid operation.");
      params.body_base64 = body_base64;
      if (typeof content_type === "string" && content_type.trim()) {
        params.content_type = content_type.trim();
      }
    } else if (Array.isArray(multipart)) {
      if (!v2) throw new Error("Invalid operation.");
      params.multipart = multipart;
      params.content_type = "multipart/form-data";
    } else if (typeof body_text === "string") {
      if (!v2) throw new Error("Invalid operation.");
      params.body_text = body_text;
      if (typeof content_type === "string" && content_type.trim()) {
        params.content_type = content_type.trim();
      }
    } else if (v2 && body === undefined) {
      // Allow bodyless DELETE/POST actions on /api/v2/*
    } else {
      if (!isPlainObject(body)) throw new Error("Invalid operation.");
      params.body = body;
    }
  }

  const rpcMethod = v2 ? "api.v2.request" : "app.request";
  const result = await tunnel.call(rpcMethod, params);
  if (!active()) throw new Error("Access changed during this request.");
  return result;
}

function resolveWorkspaceHtml(preferUnifiedV2) {
  // Reference each esbuild `define` macro at most once so large HTML bundles are never duplicated.
  let unifiedRaw = "";
  try {
    unifiedRaw = PAIRED_WEB_APP_HTML;
  } catch {
    unifiedRaw = "";
  }
  let legacyRaw = "";
  try {
    legacyRaw = PAIRED_WORKSPACE_HTML;
  } catch {
    legacyRaw = "";
  }
  const unified = typeof unifiedRaw === "string" && unifiedRaw.trim() ? unifiedRaw : "";
  const legacy = typeof legacyRaw === "string" && legacyRaw.trim() ? legacyRaw : "";
  if (preferUnifiedV2 && unified) return unified;
  return legacy || unified || "<!doctype html>";
}

function buildScope(grant, v2Tenants = []) {
  const tenants = normalizeTenantList(grant?.tenants?.length ? grant.tenants : v2Tenants);
  const hasV2 = Boolean(grant?.v2 || tenants.length > 0);
  const operations = grant?.operations || (hasV2 && tenants.some((t) => t.areas.includes("operations")) ? "tenant" : null);
  const books = grant?.books && (grant?.vault || hasV2)
    ? grant.books
    : hasV2 && tenants.some((t) => t.areas.includes("books"))
      ? "tenant"
      : null;

  if (!operations && !books && tenants.length === 0) {
    return null;
  }

  return {
    ...(grant && typeof grant === "object" ? grant : {}),
    operations,
    books,
    vault: grant?.vault || null,
    tenants,
    activeTenant: grant?.active_tenant || tenants[0]?.slug || null,
    v2: hasV2,
  };
}

export function applicationAccess(tunnel, current, onChange) {
  let scope = null;
  let grantedProject = null;
  let standaloneGrant = false;
  let generation = 0;
  let mounted = null;

  function reset() {
    generation++;
    scope = null;
    grantedProject = null;
    standaloneGrant = false;
    mounted?.close();
    mounted = null;
    onChange(null);
  }

  async function probeV2Tenants() {
    try {
      const res = await tunnel.call("api.v2.request", {
        method: "GET",
        path: "/api/v2/tenants",
      });
      if (!res || Number(res.status) >= 400) return [];
      const data = res.body?.data ?? res.body;
      const list = Array.isArray(data?.tenants) ? data.tenants : Array.isArray(data) ? data : [];
      return normalizeTenantList(list);
    } catch {
      return [];
    }
  }

  async function refresh() {
    reset();
    const project = current();
    const ticket = generation;

    let grant = null;
    let isStandalone = false;

    if (project) {
      try {
        grant = await tunnel.call("app.access", { project });
      } catch {
        // Older or standalone hosts may not bind grants to a CAD project handle.
      }
      if (generation !== ticket || current() !== project) return;
    } else {
      // Standalone mode: query host-level Operations / Books grants without requiring an open CAD project.
      try {
        grant = await tunnel.call("app.access", {});
        if (grant && typeof grant === "object") isStandalone = true;
      } catch {
        // Host may expose /api/v2/tenants directly even without legacy app.access({}).
      }
      if (generation !== ticket || current() !== project) return;
    }

    let v2Tenants = normalizeTenantList(grant?.tenants);
    if (v2Tenants.length === 0 && !project) {
      v2Tenants = await probeV2Tenants();
      if (generation !== ticket || current() !== project) return;
      if (v2Tenants.length > 0) isStandalone = true;
    }

    const resolved = buildScope(grant, v2Tenants);
    if (!resolved) return;

    scope = resolved;
    grantedProject = project || null;
    standaloneGrant = !project || isStandalone || Boolean(resolved.v2 && !project);
    onChange(scope);
  }

  function open(host, area, projectNameOrOpts, themeArg, tenantArg) {
    const project = current();
    if (!scope) return;
    // Never reuse a project-bound grant for a different project.
    if (grantedProject !== null && project !== grantedProject) return;
    if (!["engineering", "operations", "books"].includes(area)) return;
    if (area === "engineering" && !scope.v2) return;
    if (area !== "engineering" && !scope[area]) return;

    const opts =
      projectNameOrOpts && typeof projectNameOrOpts === "object"
        ? projectNameOrOpts
        : { projectName: projectNameOrOpts, theme: themeArg, tenant: tenantArg };

    const projectName = opts.projectName || "";
    const hostName = opts.hostName || "Host";
    const theme = opts.theme || "light";
    const selectedTenant =
      (typeof opts.tenant === "string" && opts.tenant.trim()) ||
      scope.activeTenant ||
      scope.tenants?.[0]?.slug ||
      null;

    mounted?.close();
    const ticket = generation;
    const frame = document.createElement("iframe");
    frame.title =
      area === "books"
        ? "Bomcad · Books"
        : area === "operations"
          ? "Bomcad · Operations"
          : "Bomcad · Paired workspace";
    frame.setAttribute("sandbox", "allow-scripts allow-downloads");
    frame.className = "bc-paired-work";

    const { port1, port2 } = new MessageChannel();
    const active = () =>
      ticket === generation &&
      (grantedProject === null || current() === grantedProject) &&
      frame.isConnected;

    function close() {
      port1.close();
      frame.remove();
      host.inert = false;
      mounted = null;
    }

    mounted = { close };
    port1.onmessage = async ({ data }) => {
      if (!active()) return;
      if (data?.back) return close();
      try {
        const reply = await pairedRequest(tunnel, grantedProject, data, active, {
          standalone: standaloneGrant || grantedProject === null,
          tenant: selectedTenant,
        });
        if (active()) port1.postMessage({ id: data.id, reply });
      } catch (err) {
        if (active()) port1.postMessage({ id: data.id, error: err.message });
      }
    };

    frame.addEventListener(
      "load",
      () => {
        if (active()) {
          frame.contentWindow.postMessage(
            {
              area,
              tenant: selectedTenant,
              projectName,
              hostName,
              theme,
              scope,
            },
            "*",
            [port2],
          );
        }
      },
      { once: true },
    );

    frame.srcdoc = resolveWorkspaceHtml(Boolean(scope.v2));
    host.inert = true;
    host.parentNode.appendChild(frame);
  }

  return {
    refresh,
    reset,
    open,
    get scope() {
      return scope;
    },
  };
}
