// The native window owns navigation, project access, confirmations and document panels.
const stage = document.querySelector("main");
const details = document.querySelector("dialog");
const send = message => window.webkit.messageHandlers.operations.postMessage(message);
const route = document.body.dataset.route = location.hash.slice(1);
const pages = {
  "revisions": () => import("./views/revisions.js").then(m => m.renderRevisions),
  "overview": () => import("./views/overview.js").then(m => m.renderOverview),
  "copilots": () => import("./views/copilots.js").then(m => m.renderCopilots),
  "mrp": () => import("./views/mrp.js").then(m => m.renderMrp),
  "ledger": () => import("./views/ledger.js").then(m => m.renderLedger),
  "finance": () => import("./views/finance.js").then(m => m.renderFinance),
  "compliance": () => import("./views/compliance.js").then(m => m.renderCompliance),
  "eto-ecm": () => import("./views/eto_ecm.js").then(m => m.renderEtoEcm),
  "sap-atp": () => import("./views/sap_atp.js").then(m => m.renderSapAtp),
  "mes": () => import("./views/mes.js").then(m => m.renderMes),
  "wms-pm": () => import("./views/wms_pm.js").then(m => m.renderWmsPm),
  "field": () => import("./views/field.js").then(m => m.renderField),
};

// Keep the web client and viewer on the in-process transport, including binary CAD meshes.
window.fetch = async (input, options = {}) => {
  const url = new URL(input, location.href);
  if (url.protocol !== location.protocol || url.host !== location.host) {
    throw new Error("Only files in this workspace are available.");
  }
  if (options.signal?.aborted) {
    throw new DOMException("The request was aborted.", "AbortError");
  }
  try {
    const reply = await send({
      type: "request", path: url.pathname + url.search,
      method: options.method || "GET", body: options.body || "",
    });
    const headers = { "Content-Type": reply.contentType };
    if (reply.odataVersion) headers["OData-Version"] = reply.odataVersion;
    return new Response(Uint8Array.fromBase64(reply.body), {status: reply.status, headers});
  } catch (error) {
    return Response.json({ok: false, error: error.message}, {status: 400});
  }
};

function toast(message, tone = "") {
  const item = document.createElement("div");
  item.className = "toast toast-" + tone;
  item.textContent = message;
  document.querySelector("#toast-region").append(item);
  setTimeout(() => item.remove(), 4000);
}

function openCodeDrawer({title, subtitle, content}) {
  details.querySelector("h3").textContent = title;
  details.querySelector("#detail-subtitle").textContent = subtitle;
  details.querySelector("pre").textContent = content;
  details.showModal();
}
details.querySelector("button").onclick = () => details.close();

const showPDF = (path, save = false) =>
  send({type: save ? "savePDF" : "previewPDF", path}).catch(e => toast(e.message, "danger"));

function openDrawer({title, subtitle, rawText}) {
  if (rawText.startsWith("/api/docs/pdf/")) {
    showPDF(rawText);
    return;
  }
  openCodeDrawer({title, subtitle, content: ""});
  const body = details.querySelector("pre");
  for (const line of rawText.split("\n")) {
    const [name, path] = line.split(": /api/docs/pdf/");
    if (!path) continue;
    const button = document.createElement("button");
    button.className = "btn btn-subtle";
    button.textContent = name;
    button.onclick = () => showPDF("/api/docs/pdf/" + path);
    body.append(button, "\n");
  }
}

stage.addEventListener("click", event => {
  const part = event.target.closest("[data-part-360]");
  if (part) {
    event.preventDefault();
    send({type: "part", id: part.getAttribute("data-part-360")}).catch(e => toast(e.message, "danger"));
  }
  const pdf = event.target.closest('a[href^="/api/docs/pdf/"]');
  if (pdf) {
    event.preventDefault();
    showPDF(pdf.getAttribute("href"), pdf.hasAttribute("download"));
  }
});

try {
  const [{BomcadApiClient}, {syncAllViewerThemes}, render] = await Promise.all([
    import("./lib/api.js"), import("./lib/ui.js"), pages[route](),
    ["mes", "field", "eto-ecm"].includes(route) ? import("./viewer/bomcad-viewer.js") : undefined,
  ]);
  const root = document.documentElement;
  const params = new URLSearchParams(location.search);
  window.setDisplay = (theme, density) => {
    root.dataset.theme = theme;
    root.dataset.density = density;
    syncAllViewerThemes(theme);
  };
  window.setDisplay(params.get("theme"), params.get("density"));
  const {role, entity, part} = await send({type: "context"});
  if (route === "revisions" && !part) {
    throw new Error("No part selected for revision requests.");
  }
  const api = new BomcadApiClient({getRole: () => role});
  const companies = ["finance", "ledger"].includes(route) ? (await api.overview()).companies : [];
  const cleanup = await render(stage, {
    api, role, entity, companies,
    get theme() { return root.dataset.theme; },
    navigate: target => send({type: "navigate", route: target}),
    toast, openCodeDrawer, openDrawer,
  }, () => false, part ? {id: part} : undefined);
  if (typeof cleanup === "function") {
    window.addEventListener("pagehide", cleanup, {once: true});
  }
  stage.dataset.ready = route;
} catch (error) {
  stage.textContent = "Couldn’t open this page. " + error.message;
  stage.setAttribute("role", "alert");
}
