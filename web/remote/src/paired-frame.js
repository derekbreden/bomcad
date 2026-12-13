import "../../viewer/bomcad-viewer.js";
import { allowsRevisions } from "./application.js";

// The frame has an opaque origin and no network or storage privileges. The
// parent gives this instance one private channel after loading the static bundle.
window.addEventListener("message", async event => {
  if (event.source !== parent || !event.ports[0]) return;
  const port = event.ports[0];
  const { area, projectName, theme, scope, partId } = event.data;
  const pending = new Map();
  let activeCleanup = null;
  port.onmessage = ({ data }) => {
    const reply = pending.get(data.id);
    if (!reply) return;
    pending.delete(data.id);
    reply(data);
  };
  const showToast = (message, tone = "") => {
    const note = document.createElement("div");
    note.className = tone ? `toast toast-${tone}` : "toast";
    note.textContent = message;
    document.getElementById("toast-region")?.append(note);
    setTimeout(() => note.remove(), 4000);
  };
  const fail = (error, status = 403) => Response.json({ ok: false, error }, { status });
  window.fetch = async (path, options = {}) => {
    if (area === "revisions") {
      if (typeof path !== "string" || !/^\/api\/engineering\/revisions(?:\?|$)/.test(path)) {
        return fail("This action is unavailable in Revision Requests.");
      }
    } else if (path === "/api/health") {
      return Response.json({ ok: true, data: {
        workspace_name: projectName, companies: scope.available_companies ?? scope.companies, status: "ok",
      }});
    }
    if (typeof path !== "string" || !path.startsWith("/api/")) return fail("This file is unavailable over the paired connection.");
    const method = options.method || "GET";
    const id = crypto.randomUUID();
    const body = options.body ? JSON.parse(options.body) : {};
    if (options.signal?.aborted) throw options.signal.reason;
    const data = await new Promise((resolve, reject) => {
      const onAbort = () => {
        clearTimeout(timer);
        pending.delete(id);
        reject(options.signal.reason ?? new DOMException("Aborted", "AbortError"));
      };
      const timer = setTimeout(() => {
        options.signal?.removeEventListener?.("abort", onAbort);
        pending.delete(id);
        resolve({ error: "The Mac did not reply. Refresh and check the record before retrying." });
      }, 60000);
      options.signal?.addEventListener?.("abort", onAbort, { once: true });
      pending.set(id, value => {
        clearTimeout(timer);
        options.signal?.removeEventListener?.("abort", onAbort);
        resolve(value);
      });
      port.postMessage({ method, path, body, request_id: id, id });
    });
    if (options.signal?.aborted) throw options.signal.reason;
    if (data.error) return fail(data.error);
    const { status, body_base64, content_type, body: envelope } = data.reply;
    if (body_base64) {
      const bytes = Uint8Array.from(atob(body_base64), x => x.charCodeAt(0));
      return new Response(bytes, { status, headers: { "Content-Type": content_type } });
    }
    return Response.json(envelope, { status });
  };

  const back = () => {
    if (typeof activeCleanup === "function") {
      try { activeCleanup(); } catch { /* noop */ }
      activeCleanup = null;
    }
    port.postMessage({ back: true });
  };
  const close = document.createElement("button");
  close.className = "chrome-button";
  close.textContent = "Done";
  close.setAttribute("aria-label", "Return to Engineering");
  close.onclick = back;
  document.querySelector(".toolbar").append(close);
  // All local page links stay in this frame. Server download URLs must never
  // resolve to the public relay origin.
  document.addEventListener("click", async event => {
    const link = event.target.closest("a[href]");
    if (!link) return;
    const href = link.getAttribute("href");
    if (href.startsWith("#") || href.startsWith("blob:")) return;
    event.preventDefault();
    event.stopPropagation();
    if (area !== "revisions" && /^\/api\/(?:books\/invoice\/[^/]+\/pdf|docs\/pdf\/)/.test(href)) {
      try {
        const response = await fetch(href);
        if (response.ok && response.headers.get("content-type")?.startsWith("application/pdf")) {
          const url = URL.createObjectURL(await response.blob());
          const download = document.createElement("a");
          download.href = url;
          download.download = "Bomcad.pdf";
          download.click();
          setTimeout(() => URL.revokeObjectURL(url), 60000);
          return;
        }
      } catch { /* Show the unavailable message below. */ }
    }
    showToast("The Mac has not shared this file.");
  }, true);

  if (area === "revisions") {
    if (!allowsRevisions(scope)) {
      back();
      return;
    }
    const resolvedTheme = theme === "dark" ? "dark" : "light";
    document.documentElement.dataset.theme = resolvedTheme;
    document.documentElement.dataset.density = "comfortable";
    document.documentElement.style.colorScheme = resolvedTheme;
    document.body.dataset.route = "revisions";
    const areaNameEl = document.getElementById("area-name");
    if (areaNameEl) areaNameEl.textContent = "Engineering";
    const sourceEl = document.getElementById("compact-source");
    if (sourceEl) sourceEl.textContent = projectName || "";
    const areaMenu = document.getElementById("area-menu");
    if (areaMenu) {
      areaMenu.open = false;
      areaMenu.addEventListener("toggle", () => { if (areaMenu.open) areaMenu.open = false; });
    }
    const stage = document.getElementById("main-stage");
    if (!stage) return;
    stage.dataset.activeRoute = "revisions";
    const [{ BomcadApiClient }, { renderRevisions }] = await Promise.all([
      import("../../erp/lib/api.js"),
      import("../../erp/views/revisions.js"),
    ]);
    const role = scope.operations || "engineer";
    const api = new BomcadApiClient({ getRole: () => role });
    const target = typeof partId === "string" && partId.trim() ? { id: partId.trim() } : null;
    const revCtx = { api, role, toast: showToast };
    let renderTicket = 0;
    const mountRevisions = async () => {
      const ticket = ++renderTicket;
      if (typeof activeCleanup === "function") {
        try { activeCleanup(); } catch { /* noop */ }
        activeCleanup = null;
      }
      try {
        const cleanup = await renderRevisions(stage, revCtx, () => renderTicket !== ticket, target);
        if (renderTicket !== ticket) {
          if (typeof cleanup === "function") cleanup();
          return;
        }
        if (typeof cleanup === "function") activeCleanup = cleanup;
      } catch (err) {
        if (renderTicket !== ticket) return;
        const msg = document.createElement("div");
        msg.className = "banner banner-error";
        msg.setAttribute("role", "alert");
        msg.textContent = `Could not open revision requests. ${err?.message || err}`;
        stage.replaceChildren(msg);
      }
    };
    document.getElementById("refresh-btn")?.addEventListener("click", () => { void mountRevisions(); });
    await mountRevisions();
    return;
  }

  window.bomcadPaired = { scope, theme, back, hash: area === "books" ? "#books" : "#overview" };
  document.getElementById("open-engineering").addEventListener("click", e => {
    e.preventDefault();
    back();
  });
  for (const name of ["operations", "books"]) {
    document.getElementById("open-" + name).hidden = !scope[name];
  }
  document.getElementById("access-menu").hidden = true;
  document.querySelector(".activity-panel").hidden = true;
  await import("../../erp/app.js");
}, { once: true });
