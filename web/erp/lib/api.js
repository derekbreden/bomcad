// Live HTTP + SSE client for `bomcad serve`.
// Strictly talks to real backend endpoints with X-Bomcad-Role / X-Bomcad-Actor headers.

export const ROLES = [
  { id: "admin", label: "Admin", actor: "workbench-admin" },
  { id: "engineer", label: "Engineer", actor: "workbench-engineer" },
  { id: "planner", label: "Planner", actor: "workbench-planner" },
  { id: "buyer", label: "Buyer", actor: "workbench-buyer" },
  { id: "accountant", label: "Accountant", actor: "workbench-accountant" },
  { id: "sales", label: "Sales", actor: "workbench-sales" },
  { id: "warehouse", label: "Warehouse", actor: "workbench-warehouse" },
  { id: "shop_floor", label: "Shop Floor", actor: "workbench-operator" },
  { id: "quality", label: "Quality", actor: "workbench-quality" },
  { id: "agent", label: "Agent", actor: "workbench-agent" },
];

export class ApiError extends Error {
  constructor(message, { status = 0, endpoint = "", role = "", isUnauthorized = false, raw = null } = {}) {
    super(message);
    this.name = "ApiError";
    this.status = status;
    this.endpoint = endpoint;
    this.role = role;
    this.isUnauthorized = isUnauthorized || status === 401 || status === 403;
    this.raw = raw;
  }
}

export class BomcadApiClient {
  constructor({ baseUrl = "", getRole = () => "admin", getActor = null } = {}) {
    this.baseUrl = baseUrl;
    this.getRole = getRole;
    this.getActor = getActor || (() => `workbench-${this.getRole()}`);
  }

  headers(extra = {}) {
    const role = this.getRole() || "admin";
    const actor = this.getActor() || `workbench-${role}`;
    return {
      Accept: "application/json",
      "X-Bomcad-Role": role,
      "X-Bomcad-Actor": actor,
      ...extra,
    };
  }

  buildUrl(path, query = null) {
    const clean = path.startsWith("http") ? path : `${this.baseUrl}${path}`;
    if (!query) return clean;
    const params = new URLSearchParams();
    for (const [k, v] of Object.entries(query)) {
      if (v !== undefined && v !== null && String(v).trim() !== "") {
        params.set(k, String(v));
      }
    }
    const qs = params.toString();
    return qs ? `${clean}${clean.includes("?") ? "&" : "?"}${qs}` : clean;
  }

  async request(method, path, { query = null, body = undefined, signal = undefined } = {}) {
    const url = this.buildUrl(path, query);
    const role = this.getRole() || "admin";
    const opts = {
      method,
      headers: this.headers(body !== undefined ? { "Content-Type": "application/json" } : {}),
      signal,
    };
    if (body !== undefined) {
      opts.body = JSON.stringify(body);
    }

    let res;
    try {
      res = await fetch(url, opts);
    } catch (networkErr) {
      throw new ApiError(
        `Unable to reach bomcad serve at ${url}: ${networkErr?.message || networkErr}`,
        { status: 0, endpoint: path, role },
      );
    }

    const ct = (res.headers.get("content-type") || "").toLowerCase();
    let parsed = null;
    let rawText = "";
    try {
      if (ct.includes("application/json")) {
        parsed = await res.json();
      } else {
        rawText = await res.text();
        if (rawText.trim().startsWith("{") || rawText.trim().startsWith("[")) {
          parsed = JSON.parse(rawText);
        }
      }
    } catch {
      // Preserve raw text fallback.
    }

    if (parsed && typeof parsed === "object" && "ok" in parsed) {
      if (parsed.ok) {
        return parsed.data;
      }
      const errMsg = parsed.error || `Server error (${res.status}) on ${path}`;
      const unauthorized =
        res.status === 401 ||
        res.status === 403 ||
        /unauthori[sz]ed|forbidden|permission|rbac/i.test(String(errMsg));
      throw new ApiError(String(errMsg), {
        status: res.status,
        endpoint: path,
        role,
        isUnauthorized: unauthorized,
        raw: parsed,
      });
    }

    if (!res.ok) {
      const errMsg =
        (parsed && (parsed.error || parsed.message)) ||
        rawText.trim().slice(0, 300) ||
        `HTTP ${res.status} on ${path}`;
      throw new ApiError(errMsg, {
        status: res.status,
        endpoint: path,
        role,
        isUnauthorized: res.status === 401 || res.status === 403,
        raw: parsed ?? rawText,
      });
    }

    return parsed !== null ? parsed : rawText;
  }

  get(path, query = null, options = {}) {
    return this.request("GET", path, { query, ...options });
  }

  post(path, body = {}, options = {}) {
    return this.request("POST", path, { body, ...options });
  }

  async getArtifactText(path) {
    const url = this.buildUrl(path);
    const role = this.getRole() || "admin";
    const res = await fetch(url, {
      method: "GET",
      headers: this.headers({ Accept: "application/xml, text/xml, application/json, text/plain, */*" }),
    });
    const ct = (res.headers.get("content-type") || "").toLowerCase();
    const text = await res.text();
    if (!res.ok) {
      throw new ApiError(text.slice(0, 280) || `HTTP ${res.status}`, {
        status: res.status,
        endpoint: path,
        role,
      });
    }
    if (ct.includes("application/json")) {
      try {
        const obj = JSON.parse(text);
        if (obj && typeof obj === "object" && "ok" in obj) {
          if (!obj.ok) throw new ApiError(obj.error || "Artifact fetch failed", { status: res.status, endpoint: path, role });
          const d = obj.data;
          if (typeof d === "string") return { content: d, contentType: "application/xml" };
          if (d && typeof d.xml === "string") return { content: d.xml, contentType: "application/xml" };
          if (d && typeof d.content === "string") return { content: d.content, contentType: d.content_type || ct };
          return { content: JSON.stringify(d, null, 2), contentType: "application/json" };
        }
        return { content: JSON.stringify(obj, null, 2), contentType: "application/json" };
      } catch (e) {
        if (e instanceof ApiError) throw e;
      }
    }
    return { content: text, contentType: ct || "application/xml" };
  }

  // --- Typed Endpoint Methods matching docs/architecture/SERVER-API-CONTRACT.md ---

  health() { return this.get("/api/health"); }
  overview() { return this.get("/api/overview"); }
  events(params = {}) { return this.get("/api/events", params); }

  stockLedger(company = "") { return this.get("/api/ledger/stock", { company }); }
  trialBalance(company = "", asOf = "") { return this.get("/api/finance/trial-balance", { company, as_of: asOf }); }
  statements(company = "", from = "", to = "") { return this.get("/api/finance/statements", { company, from, to }); }
  consolidation(reportingCurrency = "USD", from = "", to = "") {
    return this.get("/api/finance/consolidation", { reporting_currency: reportingCurrency, from, to });
  }

  mrpMd04(plant = "") { return this.get("/api/mrp/md04", { plant }); }
  mrpWhatIf(payload) { return this.post("/api/mrp/what-if", payload); }

  workOrders() { return this.get("/api/ops/work-orders"); }
  purchaseOrders() { return this.get("/api/procure/orders"); }
  homesodamachine() { return this.get("/api/procure/homesodamachine"); }

  configuratorFamilies() { return this.get("/api/configurator/families"); }
  configuratorConfigure(payload) { return this.post("/api/configurator/configure", payload); }

  ecos() { return this.get("/api/ecm/ecos"); }
  etoProjects() { return this.get("/api/eto/projects"); }

  salesOrders() { return this.get("/api/sales/orders"); }
  salesAtp(payload) { return this.post("/api/sales/atp", payload); }

  fieldAssets() { return this.get("/api/field/assets"); }
  fieldPickSpare(payload) { return this.post("/api/field/pick-spare", payload); }

  sapAudit() { return this.get("/api/sap/audit"); }

  complianceArtifacts() { return this.get("/api/compliance/artifacts"); }
  complianceArtifactXml(id) { return this.getArtifactText(`/api/compliance/artifact/${encodeURIComponent(id)}/xml`); }
  complianceValidate(payload = {}) { return this.post("/api/compliance/validate", payload); }

  // --- Phase 2 Expansion Endpoints (SERVER-API-CONTRACT.md §4) ---

  // Printable PDFs & Hybrid PDF/A-3b
  docsCatalog() { return this.get("/api/docs/catalog"); }
  docPdfUrl(kind) { return this.buildUrl(`/api/docs/pdf/${encodeURIComponent(kind)}`); }

  // Warehouse Management System (WMS)
  wmsOverview(plant = "") { return this.get("/api/wms/overview", plant ? { plant } : null); }
  wmsPutaway(payload) { return this.post("/api/wms/putaway", payload); }
  wmsScan(payload) { return this.post("/api/wms/scan", payload); }

  // 3D Shop-Floor MES Kiosk
  mesStations(plant = "") { return this.get("/api/mes/stations", plant ? { plant } : null); }
  mesOperation(payload) { return this.post("/api/mes/operation", payload); }
  mesGenealogy(payload) { return this.post("/api/mes/genealogy", payload); }
  mesQa(payload) { return this.post("/api/mes/qa", payload); }

  // Plant Maintenance (PM) & APS Outage Simulation
  maintenanceOverview(plant = "") { return this.get("/api/maintenance/overview", plant ? { plant } : null); }
  maintenanceMeter(payload) { return this.post("/api/maintenance/meter", payload); }
  maintenanceBreakdown(payload) { return this.post("/api/maintenance/breakdown", payload); }

  // Enterprise Wire Protocols (EDI X12, SAP IDoc, Live S/4HANA OData v4)
  wireSamples() { return this.get("/api/wire/samples"); }
  wireParse(payload) { return this.post("/api/wire/parse", payload); }

  async odataQuery(path, query = null) {
    const cleanPath = String(path || "").startsWith("/sap/opu/odata4/bomcad")
      ? String(path)
      : `/sap/opu/odata4/bomcad/${String(path || "").replace(/^\/+/, "")}`;
    const url = this.buildUrl(cleanPath, query);
    const role = this.getRole() || "admin";
    let res;
    try {
      res = await fetch(url, {
        method: "GET",
        headers: this.headers({ Accept: "application/json, application/xml, text/xml, */*" }),
      });
    } catch (networkErr) {
      throw new ApiError(
        `Unable to reach OData endpoint ${url}: ${networkErr?.message || networkErr}`,
        { status: 0, endpoint: cleanPath, role },
      );
    }
    const contentType = (res.headers.get("content-type") || "").toLowerCase();
    const odataVersion = res.headers.get("odata-version") || res.headers.get("OData-Version") || "";
    const rawText = await res.text();
    let data = null;
    if (contentType.includes("json") || rawText.trim().startsWith("{") || rawText.trim().startsWith("[")) {
      try {
        data = JSON.parse(rawText);
      } catch {
        // Keep rawText fallback.
      }
    }
    if (!res.ok) {
      const errMsg =
        data?.error?.message ||
        data?.error ||
        rawText.trim().slice(0, 280) ||
        `HTTP ${res.status} on ${cleanPath}`;
      throw new ApiError(String(errMsg), {
        status: res.status,
        endpoint: cleanPath,
        role,
        isUnauthorized: res.status === 401 || res.status === 403,
        raw: data ?? rawText,
      });
    }
    return {
      status: res.status,
      ok: true,
      url,
      contentType: contentType || (data ? "application/json" : "application/xml"),
      odataVersion,
      data,
      rawText,
    };
  }

  // Agentic Copilots & Human Approval Queue
  copilotsQueue(status = "") { return this.get("/api/copilots/queue", status ? { status } : null); }
  copilotRunShortage(payload = {}) { return this.post("/api/copilots/run/shortage", payload); }
  copilotRunInvoiceMatch(payload = {}) { return this.post("/api/copilots/run/invoice-match", payload); }
  copilotRunSapRepair(payload = {}) { return this.post("/api/copilots/run/sap-repair", payload); }
  copilotApprove(id, payload = {}) {
    return this.post(`/api/copilots/proposals/${encodeURIComponent(id)}/approve`, payload);
  }
  copilotReject(id, payload = {}) {
    return this.post(`/api/copilots/proposals/${encodeURIComponent(id)}/reject`, payload);
  }
  copilotExecute(id, payload = {}) {
    return this.post(`/api/copilots/proposals/${encodeURIComponent(id)}/execute`, payload);
  }

  // --- Wave 10 Deep SAP Interactive Transactions & Material Master 360° ---

  parts(params = {}) { return this.get("/api/parts", params); }
  part360(partId) { return this.get(`/api/parts/${encodeURIComponent(partId)}/360`); }

  financeJournal(params = {}) { return this.get("/api/finance/journal", params); }
  postFinanceJournal(body) { return this.post("/api/finance/journal", body); }
  reverseFinanceJournal(id, body = {}) {
    return this.post(`/api/finance/journal/${encodeURIComponent(id)}/reverse`, body);
  }
  financePeriods(params = {}) { return this.get("/api/finance/periods", params); }

  createPurchaseOrder(body) { return this.post("/api/procure/orders", body); }
  receiveGoods(body) { return this.post("/api/procure/receive", body); }

  executeStoRescue(body) { return this.post("/api/sales/sto-rescue", body); }

  // --- Engineering Agent Revisions (`/api/engineering/revisions`) ---
  engineeringRevisions(part = "", options = {}) {
    const partId = typeof part === "object" && part !== null ? part.id : part;
    const trimmed = partId != null ? String(partId).trim() : "";
    return this.get("/api/engineering/revisions", trimmed ? { part: trimmed } : null, options);
  }
  postEngineeringRevision(body = {}, options = {}) {
    return this.post("/api/engineering/revisions", body, options);
  }

  // --- Portable Per-Customer Small-Business Books (`/api/books/*`) ---
  booksListVaults() { return this.get("/api/books/vaults"); }
  booksOp(op, body = {}) { return this.post(`/api/books/op/${encodeURIComponent(op)}`, body); }
  booksInvoicePdfUrl(vault, invoiceId) {
    return this.buildUrl(`/api/books/invoice/${encodeURIComponent(invoiceId)}/pdf`, { vault });
  }
  booksAttachmentUrl(vault, attachmentId) {
    return this.buildUrl(`/api/books/attachment/${encodeURIComponent(attachmentId)}`, { vault });
  }
  booksVaultDownloadUrl(vault) {
    return this.buildUrl("/api/books/vault/download", { vault });
  }
}

/**
 * Connects to `/api/stream` (SSE) and emits parsed live EventEnvelope payloads.
 */
export function connectEventStream({ url = "/api/stream", onEvent, onStatus }) {
  if (typeof EventSource === "undefined") {
    onStatus?.("unsupported");
    return { close() {} };
  }
  let es = null;
  let closed = false;
  let retryTimer = null;

  const open = () => {
    if (closed) return;
    onStatus?.("connecting");
    try {
      es = new EventSource(url);
    } catch {
      onStatus?.("disconnected");
      return;
    }

    es.onopen = () => onStatus?.("live");
    es.addEventListener("connected", () => onStatus?.("live"));

    const handleRaw = (ev) => {
      if (!ev?.data) return;
      try {
        const parsed = JSON.parse(ev.data);
        onEvent?.(parsed);
      } catch {
        onEvent?.({ event_type: ev.type || "message", raw: ev.data });
      }
    };

    es.onmessage = handleRaw;
    es.addEventListener("event", handleRaw);
    es.addEventListener("erp_event", handleRaw);

    es.onerror = () => {
      onStatus?.("reconnecting");
      if (es && es.readyState === EventSource.CLOSED && !closed) {
        es.close();
        retryTimer = setTimeout(open, 4000);
      }
    };
  };

  open();

  return {
    close() {
      closed = true;
      if (retryTimer) clearTimeout(retryTimer);
      if (es) es.close();
    },
  };
}
