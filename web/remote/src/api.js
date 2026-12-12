// Pure API helpers, URL builders, sanitizers, formatters, normalizers, and asset caching
// for the Bomcad Remote PWA. Kept DOM-free so every function is directly unit-testable.

const SAFE_PROJECT_RE = /^[A-Za-z0-9._-]{1,64}$/;
const SAFE_BASENAME_RE = /^[^/\\\0]+$/;

export function sanitizeProjectHandle(project) {
  const s = String(project ?? "").trim();
  if (!s || !SAFE_PROJECT_RE.test(s)) {
    throw new Error(`Invalid project handle: ${JSON.stringify(project)}`);
  }
  return s;
}

export function sanitizeBasename(pathOrName) {
  const raw = String(pathOrName ?? "").trim();
  if (!raw) throw new Error("Empty asset filename");
  const base = raw.split(/[\\/]/).pop() || "";
  if (!base || base === "." || base === ".." || !SAFE_BASENAME_RE.test(base) || base.includes("..")) {
    throw new Error(`Unsafe asset basename: ${JSON.stringify(pathOrName)}`);
  }
  return base;
}

export function clampInt(value, min, max, fallback) {
  const n = Number(value);
  if (!Number.isFinite(n)) return fallback;
  return Math.max(min, Math.min(max, Math.round(n)));
}

/**
 * Strips null, undefined, and empty strings from RPC parameter objects so
 * crates/service Request::text_or never rejects absent optional keys.
 */
export function cleanParams(params = {}) {
  const out = {};
  for (const [key, val] of Object.entries(params)) {
    if (val === undefined || val === null) continue;
    if (typeof val === "string" && val.trim() === "") continue;
    out[key] = val;
  }
  return out;
}

export function serializeView(view) {
  if (!view || typeof view !== "object" || Array.isArray(view)) {
    throw new Error("View must be a JSON object");
  }
  const clean = {};
  for (const [k, v] of Object.entries(view)) {
    if (v === undefined || v === null) continue;
    if (typeof v === "string" && v === "") continue;
    clean[k] = v;
  }
  if (!clean.view) throw new Error("View object must specify 'view'");
  return JSON.stringify(clean);
}

export function buildSceneUrl(project, view) {
  const p = sanitizeProjectHandle(project);
  const v = serializeView(view);
  return `/api/scene?project=${encodeURIComponent(p)}&view=${encodeURIComponent(v)}`;
}

export function buildRenderUrl(project, view, width = 1000, height = 750) {
  const p = sanitizeProjectHandle(project);
  const v = serializeView(view);
  const w = clampInt(width, 160, 2400, 1000);
  const h = clampInt(height, 120, 2400, 750);
  return `/api/render?project=${encodeURIComponent(p)}&view=${encodeURIComponent(v)}&w=${w}&h=${h}`;
}

export function buildThumbUrl(project, name, px = 320) {
  const p = sanitizeProjectHandle(project);
  const n = String(name ?? "").trim();
  if (!n) throw new Error("Thumbnail name is required");
  const size = clampInt(px, 64, 1024, 320);
  return `/api/thumb?project=${encodeURIComponent(p)}&name=${encodeURIComponent(n)}&px=${size}`;
}

export function buildGuideUrl(project, name) {
  const p = sanitizeProjectHandle(project);
  const n = String(name ?? "").trim();
  if (!n || n.includes("\0") || n.split(/[\\/]/).includes("..")) {
    throw new Error(`Unsafe guide name: ${JSON.stringify(name)}`);
  }
  return `/api/guide?project=${encodeURIComponent(p)}&name=${encodeURIComponent(n)}`;
}

export function buildChangePicUrl(project, changeId, fileOrPath) {
  const p = sanitizeProjectHandle(project);
  const id = String(changeId ?? "").trim();
  if (!id || id.includes("/") || id.includes("\\") || id.includes("..")) {
    throw new Error(`Unsafe change id: ${JSON.stringify(changeId)}`);
  }
  const file = sanitizeBasename(fileOrPath);
  return `/api/change-pic?project=${encodeURIComponent(p)}&change=${encodeURIComponent(id)}&file=${encodeURIComponent(file)}`;
}

/**
 * Inspects downloaded scene bytes so <bomcad-viewer> decodes flat .mesh / .glb / .stl
 * cleanly even if a part's source name ends in .stl while the engine served .mesh bytes.
 */
export function sniffSceneFilename(bytes, fallbackName = "model.mesh") {
  const safeFallback = String(fallbackName || "model.mesh").split(/[\\/]/).pop() || "model.mesh";
  const stem = safeFallback.replace(/\.[^.]+$/, "") || "model";
  if (bytes && bytes.length >= 4) {
    const dv = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
    // glTF binary magic: "glTF" (0x46546c67 little-endian)
    if (dv.getUint32(0, true) === 0x46546c67) {
      return `${stem}.glb`;
    }
    // Flat .mesh scene file: [headLen u32 LE][JSON starting with '{']
    const headLen = dv.getUint32(0, true);
    if (headLen >= 2 && 4 + headLen <= bytes.length && bytes[4] === 0x7b) {
      return `${stem}.mesh`;
    }
  }
  return safeFallback;
}

// --- Formatting helpers ---

export function finiteNumber(value) {
  if (value === null || value === undefined || value === "") return null;
  const n = Number(value);
  return Number.isFinite(n) ? n : null;
}

export function formatDuration(seconds) {
  const n = finiteNumber(seconds);
  if (n === null || n < 0) return "—";
  const s = Math.round(n);
  if (s < 60) return `${s}s`;
  const totalMin = Math.round(s / 60);
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  if (h === 0) return `${m}m`;
  if (m === 0) return `${h}h`;
  return `${h}h ${m}m`;
}

export function formatMinutes(minutes) {
  const n = finiteNumber(minutes);
  if (n === null || n < 0) return "—";
  if (n === 0) return "0m";
  if (n < 1) return `${Math.round(n * 60)}s`;
  const totalMin = Math.round(n);
  const h = Math.floor(totalMin / 60);
  const m = totalMin % 60;
  if (h === 0) return `${m}m`;
  if (m === 0) return `${h}h`;
  return `${h}h ${m}m`;
}

export function formatCurrency(usd) {
  const n = finiteNumber(usd);
  if (n === null) return "—";
  return new Intl.NumberFormat("en-US", {
    style: "currency",
    currency: "USD",
    minimumFractionDigits: 2,
    maximumFractionDigits: 2,
  }).format(n);
}

export function formatMm(mm, decimals = 3) {
  const n = finiteNumber(mm);
  if (n === null) return "—";
  const fixed = n.toFixed(decimals).replace(/\.?0+$/, "");
  return `${fixed === "-0" ? "0" : fixed} mm`;
}

export function formatMm3(mm3) {
  const n = finiteNumber(mm3);
  if (n === null) return "—";
  if (n === 0) return "0 mm³";
  if (Math.abs(n) < 0.01) return `${n.toFixed(4).replace(/\.?0+$/, "")} mm³`;
  if (Math.abs(n) < 10) return `${n.toFixed(2).replace(/\.?0+$/, "")} mm³`;
  return `${n.toFixed(1).replace(/\.?0+$/, "")} mm³`;
}

export function formatGrams(g) {
  const n = finiteNumber(g);
  if (n === null || n < 0) return "—";
  if (n >= 1000) return `${(n / 1000).toFixed(2).replace(/\.?0+$/, "")} kg`;
  if (n >= 100) return `${Math.round(n)} g`;
  return `${n.toFixed(1).replace(/\.?0+$/, "")} g`;
}

export function formatQty(q, unit = "") {
  const n = finiteNumber(q);
  if (n === null) return "—";
  const num = Number.isInteger(n) ? String(n) : n.toFixed(3).replace(/\.?0+$/, "");
  if (!unit || unit === "ea") return num;
  return `${num} ${unit}`;
}

export function formatBytes(bytes) {
  const n = finiteNumber(bytes);
  if (n === null || n < 0) return "—";
  const units = ["B", "KB", "MB", "GB"];
  let v = n;
  let u = 0;
  while (v >= 1000 && u < units.length - 1) {
    v /= 1000;
    u++;
  }
  return u === 0 ? `${Math.round(v)} B` : `${v < 10 ? v.toFixed(1) : Math.round(v)} ${units[u]}`;
}

export function formatTimestamp(value) {
  if (value === null || value === undefined || value === "") return "—";
  let date;
  if (typeof value === "number") {
    // Unix seconds vs milliseconds
    date = new Date(value > 1e12 ? value : value * 1000);
  } else {
    date = new Date(String(value));
  }
  if (Number.isNaN(date.getTime())) return String(value);
  return date.toLocaleString(undefined, {
    month: "short",
    day: "numeric",
    hour: "numeric",
    minute: "2-digit",
  });
}

export function summarizePick(detail) {
  if (!detail) return "";
  const solid = detail.solid || "solid";
  const p = detail.pick;
  if (!p) return solid;
  switch (p.kind) {
    case "plane":
      return `${solid} · plane`;
    case "cylinder":
      return `${solid} · cyl r=${Number(p.r).toFixed(3)} mm`;
    case "curved":
      return `${solid} · curved face`;
    case "circle":
      return `${solid} · circle Ø${Number(p.d).toFixed(3)} mm`;
    case "arc":
      return `${solid} · arc r=${Number(p.r).toFixed(3)} mm`;
    case "straight":
      return `${solid} · edge ${Number(p.length).toFixed(3)} mm`;
    case "click":
      return `${solid} · point`;
    default:
      return `${solid} · ${p.kind}`;
  }
}

// --- Data Normalizers ---

export function normalizeProjects(response) {
  const list = Array.isArray(response?.projects) ? response.projects : [];
  const projects = list
    .filter((p) => p && (p.project || p.handle))
    .map((p) => {
      const handle = p.project || p.handle;
      const counts = p.counts || {};
      const standing = p.standing || {};
      return {
        handle,
        id: p.id || handle,
        name: p.name || p.id || handle,
        root: p.root || "",
        places: Array.isArray(p.places) ? p.places : [],
        problems: Array.isArray(p.problems) ? p.problems : [],
        counts: {
          parts: Number(counts.parts) || 0,
          with_model: Number(counts.with_model) || 0,
          with_print: Number(counts.with_print) || 0,
          fits: Number(counts.fits) || 0,
          rules: Number(counts.rules) || 0,
          changes: Number(counts.changes) || 0,
          guides: Number(counts.guides) || 0,
          files: Number(counts.files) || 0,
        },
        standing: {
          checks: Number(standing.checks) || 0,
          pass: Number(standing.pass) || 0,
          fail: Number(standing.fail) || 0,
          unmeasured: Number(standing.unmeasured) || 0,
          measuring: Number(standing.measuring) || 0,
          not_measured: Number(standing.not_measured) || 0,
          failing: Array.isArray(standing.failing) ? standing.failing : [],
        },
      };
    });
  return {
    projects,
    active: response?.active || null,
    hostName: response?.host_name || response?.hostName || "",
  };
}

export function normalizeParts(response) {
  const rawSections = Array.isArray(response?.sections) ? response.sections : [];
  const sections = rawSections
    .map((sec) => ({
      title: String(sec?.title || "Parts"),
      items: (Array.isArray(sec?.items) ? sec.items : []).map((it) => ({
        name: String(it?.name || ""),
        title: String(it?.title || it?.name || ""),
        subtitle: it?.subtitle ? String(it.subtitle) : "",
        kind: String(it?.kind || "other").toLowerCase(),
        views: Array.isArray(it?.views) ? it.views.map(String) : [],
        marks: {
          print: Boolean(it?.marks?.print),
          failing: Boolean(it?.marks?.failing),
          assembly: Boolean(it?.marks?.assembly),
        },
        hasThumb: Boolean(it?.thumb) || (Array.isArray(it?.views) && it.views.includes("3d")),
      })),
    }))
    .filter((s) => s.items.length > 0);
  const all = sections.flatMap((s) => s.items);
  return { sections, all, total: all.length };
}

export function defaultViewForPart(part) {
  if (!part) return { view: "parts" };
  const views = Array.isArray(part.views) ? part.views : [];
  if (views.includes("3d")) return { view: "3d", name: part.name };
  if (views.includes("print")) return { view: "print", name: part.name };
  if (views.includes("fit")) return { view: "fit", name: part.name };
  return { view: "parts", name: part.name };
}

export function normalizePrintSummary(raw) {
  if (!raw || typeof raw !== "object") return null;
  const slice = raw.slice || {};
  let freshness = "unknown";
  if (slice.state === "current" || raw.stale === false) freshness = "current";
  else if (slice.state === "stale" || raw.stale === true) freshness = "stale";
  const isRecording = raw.seconds_source === "recording";
  const layers = Math.max(0, finiteNumber(raw.layers) ?? finiteNumber(raw.stated_layers) ?? 0);
  const seconds = isRecording ? null : finiteNumber(raw.seconds);
  const grams = isRecording ? null : finiteNumber(raw.grams);
  const filaments = Array.isArray(raw.filament) ? raw.filament : [];
  const materials = [...new Set(filaments.map((f) => f?.material).filter(Boolean))];
  const features = Array.isArray(raw.features) ? raw.features : [];
  return {
    plate: Number(raw.plate) || 1,
    plates: Number(raw.plates) || 1,
    layers,
    seconds,
    grams,
    isRecording,
    printer: raw.printer || null,
    nozzle: finiteNumber(raw.nozzle),
    slicer: raw.slicer || null,
    slicedAt: raw.sliced_at || null,
    component: raw.component || null,
    materials,
    filaments,
    features,
    freshness,
    verdict:
      slice.verdict ||
      (freshness === "current"
        ? "Matches the current model"
        : freshness === "stale"
          ? "Older than the model: slice again"
          : "Could not be compared"),
    why: slice.why || "",
    said: slice.said || "",
    next: slice.next || "",
  };
}

export function normalizePrintColor(mode) {
  const m = String(mode || "type").toLowerCase();
  if (m === "feature" || m === "type") return "type";
  if (m === "layer" || m === "height") return "height";
  if (m === "speed") return "speed";
  if (m === "filament") return "filament";
  return "type";
}

export function normalizeFitMeasure(raw) {
  if (!raw || typeof raw !== "object") return null;
  const state = String(raw.state || "unmeasured").toLowerCase();
  const stateMeta = {
    fits: { label: "Fits", tone: "good" },
    tight: { label: "Tight", tone: "warn" },
    cuts: { label: "Cuts", tone: "bad" },
    loose: { label: "Loose", tone: "info" },
    unmeasured: { label: "Unmeasured", tone: "muted" },
  }[state] || { label: state, tone: "muted" };

  let meantText = "Not specified";
  if (Array.isArray(raw.meant) && raw.meant.length === 2) {
    const [lo, hi] = raw.meant;
    if (lo !== null && lo !== undefined && hi !== null && hi !== undefined) {
      meantText = `${formatMm(lo)} to ${formatMm(hi)}`;
    } else if (lo !== null && lo !== undefined) {
      meantText = `≥ ${formatMm(lo)}`;
    }
  }

  return {
    state,
    label: stateMeta.label,
    tone: stateMeta.tone,
    leastMm: raw.least ? finiteNumber(raw.least.mm) : null,
    meant: Array.isArray(raw.meant) ? raw.meant : null,
    meantText,
    interferenceMm3: finiteNumber(raw.interference_mm3) ?? 0,
    travel: raw.travel
      ? {
          freeMm: finiteNumber(raw.travel.free_mm),
          meantMm: finiteNumber(raw.travel.meant_mm),
        }
      : null,
    pull: Array.isArray(raw.pull) ? raw.pull : null,
    summary: String(raw.summary || ""),
    a: String(raw.a || ""),
    b: String(raw.b || ""),
    reasons: Array.isArray(raw.reasons) ? raw.reasons.map(String) : [],
    view: raw.view || null,
  };
}

export function normalizeBuildPlan(raw, isFallbackBom = false) {
  if (!raw || typeof raw !== "object") return null;

  if (isFallbackBom) {
    const ofList = Array.isArray(raw.of) ? raw.of : [];
    const first = ofList[0] || {};
    const quantity = Math.max(1, Number(first.quantity) || 1);
    const makeRows = (arr, kindFallback) =>
      (Array.isArray(arr) ? arr : []).map((r) => ({
        id: String(r.id || ""),
        name: String(r.name || r.id || ""),
        kind: String(r.kind || kindFallback).toLowerCase(),
        assembly: false,
        quantity: r.quantity === null || r.quantity === undefined ? null : Number(r.quantity),
        unit: String(r.unit || "ea"),
        usd: null,
        minutes: null,
        view: r.id ? { view: "parts", name: r.id } : null,
        printable: false,
        usedIn: Array.isArray(r.used_in) ? r.used_in.map((u) => u.name || u.id) : [],
      }));
    const rows = [
      ...makeRows(raw.make, "made"),
      ...makeRows(raw.buy, "bought"),
      ...makeRows(raw.tools, "tool"),
      ...makeRows(raw.other, "other"),
    ];
    return {
      id: first.id || "",
      name: first.name || "Assembly",
      quantity,
      assemblies: ofList.map((a) => ({ id: a.id, name: a.name || a.id, model: false })),
      rows,
      stock: [],
      totalUsd: null,
      unitUsd: null,
      totalMinutes: null,
      hourlyRate: null,
      buildableFromStock: null,
      shortageCount: 0,
      toBuyCount: rows.filter((r) => r.kind === "bought").length,
      missing: 0,
      unpriced: rows.length,
      partial: false,
    };
  }

  const quantity = Math.max(1, Number(raw.quantity) || 1);
  const rows = (Array.isArray(raw.rows) ? raw.rows : []).map((r) => ({
    id: String(r.id || ""),
    name: String(r.name || r.id || ""),
    kind: String(r.kind || "other").toLowerCase(),
    assembly: Boolean(r.assembly),
    quantity: r.quantity === null || r.quantity === undefined ? null : Number(r.quantity),
    unit: String(r.unit || "ea"),
    usd: finiteNumber(r.usd),
    minutes: finiteNumber(r.minutes),
    view: r.view || null,
    printable: Boolean(r.printable),
    usedIn: Array.isArray(r.usedIn) ? r.usedIn.map(String) : [],
  }));

  const stock = (Array.isArray(raw.stock) ? raw.stock : []).map((s) => ({
    id: String(s.id || ""),
    name: String(s.name || s.id || ""),
    unit: String(s.unit || "ea"),
    available: finiteNumber(s.available),
    incoming: finiteNumber(s.incoming) ?? 0,
    estimated: Boolean(s.estimated),
    needed: finiteNumber(s.needed),
    shortage: finiteNumber(s.shortage),
    location: s.location || null,
    url: s.url || null,
  }));

  const totalUsd = finiteNumber(raw.usd);
  const unitUsd = totalUsd !== null ? totalUsd / quantity : null;
  const totalMinutes = finiteNumber(raw.minutes);

  // Estimate buildable units from stock for items with known needed & available > 0
  let buildableFromStock = null;
  const plannedStock = stock.filter((s) => s.needed !== null && s.needed > 0);
  if (plannedStock.length > 0 && plannedStock.every((s) => s.available !== null)) {
    const perUnitCaps = plannedStock.map((s) => {
      const perUnit = s.needed / quantity;
      return perUnit > 0 ? Math.floor(s.available / perUnit) : Infinity;
    });
    const minCap = Math.min(...perUnitCaps);
    buildableFromStock = Number.isFinite(minCap) ? Math.max(0, minCap) : null;
  }

  const shortageItems = stock.filter((s) => s.shortage !== null && s.shortage > 0);
  const toBuyRows = rows.filter((r) => !r.assembly && r.kind === "bought");
  const toBuyCost = toBuyRows.reduce((acc, r) => (r.usd !== null ? acc + r.usd : acc), 0);
  const hasBuyPrices = toBuyRows.some((r) => r.usd !== null);

  return {
    id: String(raw.id || ""),
    name: String(raw.name || raw.id || "Materials"),
    quantity,
    assemblies: Array.isArray(raw.assemblies) ? raw.assemblies : [],
    rows,
    stock,
    totalUsd,
    unitUsd,
    totalMinutes,
    hourlyRate: finiteNumber(raw.hourlyRate),
    buildableFromStock,
    shortageCount: shortageItems.length,
    toBuyCount: shortageItems.length > 0 ? shortageItems.length : toBuyRows.length,
    toBuyUsd: hasBuyPrices ? toBuyCost : null,
    missing: Number(raw.missing) || 0,
    unpriced: Number(raw.unpriced) || 0,
    partial: Boolean(raw.partial),
  };
}

export function normalizeChecks(response) {
  const rawList = Array.isArray(response?.checks) ? response.checks : [];
  const order = { fail: 0, measuring: 1, unmeasured: 2, pass: 3 };
  const checks = rawList
    .map((c) => ({
      id: String(c?.id || ""),
      kind: String(c?.kind || "rule"),
      title: String(c?.title || c?.id || "Check"),
      state: String(c?.state || "unmeasured").toLowerCase(),
      measured: c?.measured ? String(c.measured) : "",
      meant: c?.meant ? String(c.meant) : "",
      reason: c?.reason ? String(c.reason) : "",
      next: c?.next ? String(c.next) : "",
      at: c?.at ?? null,
      evidence: c?.evidence ?? null,
      view: c?.view || null,
      evidenceView: c?.evidence_view || null,
    }))
    .sort((a, b) => (order[a.state] ?? 9) - (order[b.state] ?? 9));

  const counts = {
    total: checks.length,
    pass: 0,
    fail: 0,
    measuring: 0,
    unmeasured: 0,
  };
  for (const c of checks) {
    if (c.state === "pass") counts.pass++;
    else if (c.state === "fail") counts.fail++;
    else if (c.state === "measuring") counts.measuring++;
    else counts.unmeasured++;
  }
  return { checks, counts };
}

export function normalizeChanges(response) {
  const changes = (Array.isArray(response?.changes) ? response.changes : []).map((c) => {
    const pairs = (Array.isArray(c?.pairs) ? c.pairs : []).map((p, idx) => ({
      label: String(p?.label || `Pair ${idx + 1}`),
      number: p?.number ?? idx + 1,
      caption: p?.caption ? String(p.caption) : "",
      before: p?.before ? sanitizeBasenameSafe(p.before) : null,
      after: p?.after ? sanitizeBasenameSafe(p.after) : null,
    }));
    const pictures = (Array.isArray(c?.pictures) ? c.pictures : [])
      .map(sanitizeBasenameSafe)
      .filter(Boolean);
    return {
      id: String(c?.id || ""),
      title: String(c?.title || c?.id || "Change"),
      date: c?.date ? String(c.date) : "",
      commit: c?.commit ? String(c.commit) : "",
      parts: Array.isArray(c?.parts) ? c.parts.map(String) : [],
      body: c?.body ? String(c.body) : "",
      pairs,
      pictures,
      view: c?.view || { view: "change", name: c?.id },
    };
  });

  const onDisk = (Array.isArray(response?.on_disk) ? response.on_disk : []).map((d) => ({
    file: String(d?.file || ""),
    name: d?.name ? String(d.name) : String(d?.file || ""),
    modified: d?.modified ?? null,
    previous: Boolean(d?.previous),
  }));

  return { changes, onDisk };
}

function sanitizeBasenameSafe(pathOrName) {
  try {
    return sanitizeBasename(pathOrName);
  } catch {
    return null;
  }
}

export function normalizeGuides(response) {
  const guides = (Array.isArray(response?.guides) ? response.guides : []).map((g) => ({
    name: String(g?.name || ""),
    title: String(g?.title || g?.name || "Guide"),
    summary: g?.summary ? String(g.summary) : "",
    pages: finiteNumber(g?.pages),
    section: String(g?.section || "Guides"),
    parts: Array.isArray(g?.parts) ? g.parts.map(String) : [],
    modified: g?.modified ?? null,
    view: g?.view || { view: "guide", name: g?.name },
  }));

  const shelfMap = new Map();
  for (const g of guides) {
    if (!shelfMap.has(g.section)) shelfMap.set(g.section, []);
    shelfMap.get(g.section).push(g);
  }
  const shelves = [...shelfMap.entries()].map(([title, items]) => ({ title, items }));
  return { guides, shelves, total: guides.length };
}

/**
 * Bounded LRU Object URL cache for images/PDFs streamed over tunnel.getAsset.
 * Automatically revokes evicted or invalidated Blob URLs to prevent memory leaks on iOS/iPadOS.
 */
export class AssetUrlCache {
  constructor(tunnel, maxEntries = 140) {
    this.tunnel = tunnel;
    this.maxEntries = maxEntries;
    this.urls = new Map(); // path -> { url, contentType, etag }
    this.inflight = new Map(); // path -> Promise
  }

  async getUrl(path, { force = false, fallbackType = "application/octet-stream" } = {}) {
    if (!force && this.urls.has(path)) {
      const entry = this.urls.get(path);
      // Refresh LRU position
      this.urls.delete(path);
      this.urls.set(path, entry);
      return entry;
    }
    if (force && this.urls.has(path)) {
      this.revoke(path);
    }
    if (this.inflight.has(path)) {
      return this.inflight.get(path);
    }
    const promise = (async () => {
      try {
        const res = await this.tunnel.getAsset(path);
        const bytes = res.bytes instanceof Uint8Array ? res.bytes : new Uint8Array(res.bytes || []);
        const contentType = res.contentType || fallbackType;
        const blob = new Blob([bytes], { type: contentType });
        const url = URL.createObjectURL(blob);
        const entry = { url, contentType, etag: res.etag || "", size: bytes.length };
        this.#insert(path, entry);
        return entry;
      } finally {
        this.inflight.delete(path);
      }
    })();
    this.inflight.set(path, promise);
    return promise;
  }

  #insert(path, entry) {
    if (this.urls.has(path)) {
      this.revoke(path);
    }
    this.urls.set(path, entry);
    while (this.urls.size > this.maxEntries) {
      const oldestKey = this.urls.keys().next().value;
      this.revoke(oldestKey);
    }
  }

  revoke(path) {
    const entry = this.urls.get(path);
    if (entry) {
      try {
        URL.revokeObjectURL(entry.url);
      } catch {
        // Ignore in non-browser environments
      }
      this.urls.delete(path);
    }
  }

  invalidatePrefix(prefix) {
    for (const key of [...this.urls.keys()]) {
      if (key.startsWith(prefix)) this.revoke(key);
    }
  }

  clear() {
    for (const key of [...this.urls.keys()]) {
      this.revoke(key);
    }
    this.inflight.clear();
  }
}
