// Pure formatting, schema normalization, escaping, and XML syntax-highlighting helpers.
// Zero hardcoded business numbers — only renders values supplied by live backend JSON.

const CURRENCY_SYMBOLS = {
  USD: "$",
  EUR: "€",
  MXN: "MX$",
  BRL: "R$",
  INR: "₹",
  GBP: "£",
  CAD: "CA$",
  CHF: "CHF ",
  JPY: "¥",
  CNY: "¥",
};

const ACCOUNT_NAMES = {
  "1100": "Cash & Cash Equivalents",
  "1200": "Accounts Receivable",
  "1250": "Intercompany Receivable",
  "1300": "Raw Material Inventory",
  "1310": "Work-in-Process Inventory",
  "1320": "Finished Goods Inventory",
  "1330": "Project Q-Stock Inventory",
  "1340": "Quarantine Inventory",
  "1390": "Intercompany In-Transit",
  "1410": "Input VAT / Tax Receivable",
  "2100": "Accounts Payable",
  "2110": "GR/IR Clearing",
  "2200": "Sales Tax / Output VAT Payable",
  "2220": "Withholding Tax Payable",
  "2300": "Intercompany Payable",
  "2400": "Deferred Revenue",
  "3000": "Common Stock",
  "3100": "Retained Earnings",
  "3200": "CTA FX Translation",
  "4000": "Product Revenue",
  "4050": "Intercompany Revenue",
  "4100": "ETO Project Revenue",
  "4200": "Spare Parts Revenue",
  "5000": "Cost of Goods Sold",
  "5050": "Intercompany COGS",
  "5100": "Purchase Price Variance",
  "5110": "Mfg Usage Variance",
  "5120": "Scrap / Cycle-Count Variance",
  "5200": "Direct Labor Applied",
  "5210": "Machine Overhead Applied",
  "5300": "Payroll Expense",
  "6100": "FX Realized Gain / Loss",
  "6110": "FX Unrealized Gain / Loss",
};

export function accountLabel(code) {
  const key = String(code ?? "");
  return ACCOUNT_NAMES[key] || key;
}

export function esc(value) {
  if (value === null || value === undefined) return "";
  return String(value)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

/**
 * Parses Rust Decimal strings, Money objects `{amount, currency}`, or JS numbers into a finite float.
 */
export function toNum(val, fallback = NaN) {
  if (val === null || val === undefined || val === "") return fallback;
  if (typeof val === "number") return Number.isFinite(val) ? val : fallback;
  if (typeof val === "object" && "amount" in val) return toNum(val.amount, fallback);
  if (typeof val === "object" && "value" in val) return toNum(val.value, fallback);
  const n = Number(String(val).replaceAll(",", "").trim());
  return Number.isFinite(n) ? n : fallback;
}

export function extractCurrency(val, fallback = "") {
  if (val && typeof val === "object" && typeof val.currency === "string") return val.currency;
  return fallback || "";
}

export function fmtMoney(val, currency = "", { signed = false, digits = 2 } = {}) {
  if (val === null || val === undefined || val === "") return "—";
  const ccy = extractCurrency(val, currency);
  const n = toNum(val);
  if (!Number.isFinite(n)) return esc(String(val));
  const minor = ccy === "JPY" ? 0 : digits;
  const abs = Math.abs(n).toLocaleString("en-US", {
    minimumFractionDigits: minor,
    maximumFractionDigits: minor,
  });
  const sym = CURRENCY_SYMBOLS[ccy] ?? "";
  const sign = n < 0 ? "-" : signed && n > 0 ? "+" : "";
  if (sym) {
    return ccy && !["USD", "EUR", "GBP"].includes(ccy)
      ? `${sign}${sym}${abs}`
      : `${sign}${sym}${abs}${ccy ? ` ${ccy}` : ""}`;
  }
  return ccy ? `${sign}${abs} ${ccy}` : `${sign}${abs}`;
}

export function fmtNum(val, digits = 2) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  return n.toLocaleString("en-US", {
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  });
}

export function fmtQty(val, unit = "") {
  if (val === null || val === undefined) return "—";
  if (typeof val === "object" && "value" in val) {
    const u = val.unit || unit;
    return fmtQty(val.value, u);
  }
  const n = toNum(val);
  if (!Number.isFinite(n)) return esc(String(val));
  const isInt = Math.abs(n - Math.round(n)) < 1e-6;
  const formatted = n.toLocaleString("en-US", {
    minimumFractionDigits: isInt ? 0 : 2,
    maximumFractionDigits: isInt ? 0 : 4,
  });
  return unit ? `${formatted} ${unit}` : formatted;
}

export function fmtPct(val, digits = 1) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  return `${n.toFixed(digits)}%`;
}

export function fmtMm(val, digits = 2) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  const sign = n > 0 ? "+" : "";
  return `${sign}${n.toFixed(digits)} mm`;
}

export function fmtMm3(val, digits = 1) {
  const n = toNum(val);
  if (!Number.isFinite(n)) return "—";
  return `${n.toLocaleString("en-US", { minimumFractionDigits: digits, maximumFractionDigits: digits })} mm³`;
}

export function fmtDate(val) {
  if (!val) return "—";
  const s = String(val);
  if (/^\d{4}-\d{2}-\d{2}$/.test(s)) return s;
  if (s.includes("T")) return s.slice(0, 19).replace("T", " ");
  return s;
}

export function fmtRelativeTime(val) {
  if (!val) return "";
  const ts = Date.parse(val);
  if (!Number.isFinite(ts)) return String(val);
  return new Date(ts).toISOString().slice(11, 19) + "Z";
}

export function fmtBytes(bytes) {
  const n = toNum(bytes);
  if (!Number.isFinite(n) || n < 0) return "—";
  if (n < 1024) return `${Math.round(n)} B`;
  if (n < 1024 * 1024) return `${(n / 1024).toFixed(1)} KB`;
  return `${(n / (1024 * 1024)).toFixed(2)} MB`;
}

export function fmtClockSeconds(totalSeconds) {
  const s = Math.max(0, Math.floor(Number(totalSeconds) || 0));
  const hrs = Math.floor(s / 3600);
  const mins = Math.floor((s % 3600) / 60);
  const secs = s % 60;
  return [hrs, mins, secs].map((v) => String(v).padStart(2, "0")).join(":");
}

const ENUM_LABELS = {
  saps4hana: "SAP S/4HANA",
  s4hana: "SAP S/4HANA",
  sapbusinessone: "SAP Business One",
  businessone: "SAP Business One",
  arap: "IC AR / AP",
  revenuecogs: "IC Revenue / COGS",
  pendingapproval: "Pending Approval",
  invoicethreewaymatch: "Invoice 3-Way Match",
  invoicematch: "Invoice 3-Way Match",
  shortagesubstitute: "Shortage + 3D Fit",
  shortagereschedule: "Shortage + 3D Fit",
  shortage: "Shortage + 3D Fit",
  sapdirtydatarepair: "SAP Data Repair",
  saprepair: "SAP Data Repair",
  intercompanysto: "Intercompany STO",
  cncmill: "CNC Mill",
  printer3d: "3D Printer",
  scheduledpm: "Scheduled PM",
  noninterchangeable: "Non-Interchangeable",
  dropin: "Drop-In",
  adapterkitrequired: "Adapter Kit Required",
  salesorder: "Sales Order",
  purchaseorder: "Purchase Order",
  workorder: "Work Order",
  localstock: "Local Stock",
  blockedbyncr: "Blocked by NCR",
};

/**
 * Formats Rust snake_case, PascalCase, or tagged-enum serde values into readable labels.
 */
export function fmtEnum(val) {
  if (val === null || val === undefined) return "—";
  if (typeof val === "string") {
    const trimmed = val.trim();
    if (!trimmed) return "—";
    const key = trimmed.replace(/[^a-zA-Z0-9]/g, "").toLowerCase();
    if (ENUM_LABELS[key]) return ENUM_LABELS[key];
    return trimmed
      .replace(/([a-z0-9])([A-Z])/g, "$1 $2")
      .replace(/([A-Z]+)([A-Z][a-z])/g, "$1 $2")
      .replaceAll("_", " ")
      .replace(/\s+/g, " ")
      .trim()
      .replace(/\b\w/g, (c) => c.toUpperCase());
  }
  if (typeof val === "object") {
    if ("kind" in val) {
      const k = fmtEnum(val.kind);
      const extra = val.wbs_id || val.kit_part || val.value || val.source_plant;
      return extra ? `${k} (${extra})` : k;
    }
    const keys = Object.keys(val);
    if (keys.length === 1) {
      const k = keys[0];
      const inner = val[k];
      if (inner === null || inner === undefined) return fmtEnum(k);
      if (typeof inner === "object") {
        const sub = Object.values(inner).filter((v) => v !== null && v !== undefined).join(", ");
        return sub ? `${fmtEnum(k)} (${sub})` : fmtEnum(k);
      }
      return `${fmtEnum(k)}: ${inner}`;
    }
  }
  return String(val);
}

/**
 * Normalizes a CharacteristicValue (either plain primitive or `{kind, value}` serde enum).
 */
export function unwrapCharValue(v) {
  if (v && typeof v === "object" && "kind" in v && "value" in v) {
    if (v.kind === "int" || v.kind === "decimal") {
      const n = Number(v.value);
      return Number.isFinite(n) ? n : v.value;
    }
    return v.value;
  }
  return v;
}

/**
 * Normalizes a StockBucket serde enum `{kind: "unrestricted"}` | `{kind: "project_q_stock", wbs_id: "..."}` | string.
 */
export function stockBucketKind(bucket) {
  if (!bucket) return "unrestricted";
  if (typeof bucket === "string") return bucket.toLowerCase();
  if (typeof bucket === "object") {
    if (bucket.kind) return String(bucket.kind).toLowerCase();
    const k = Object.keys(bucket)[0];
    if (k) return k.toLowerCase();
  }
  return "unrestricted";
}

export function stockBucketLabel(bucket) {
  const kind = stockBucketKind(bucket);
  const wbs = bucket && typeof bucket === "object" ? (bucket.wbs_id || bucket.project_q_stock) : null;
  if (kind.includes("q_stock")) return wbs ? `Q-Stock (${wbs})` : "Project Q-Stock";
  if (kind.includes("quarantine")) return "Quarantine";
  if (kind.includes("transit")) return "In-Transit";
  if (kind.includes("blocked")) return "Blocked";
  return "Unrestricted";
}

/**
 * Pick first defined non-null property from an object across candidate keys.
 */
export function pick(obj, ...keys) {
  if (!obj || typeof obj !== "object") return undefined;
  for (const k of keys) {
    if (obj[k] !== undefined && obj[k] !== null) return obj[k];
  }
  return undefined;
}

/**
 * Ensures any mesh path is properly rooted at `/cad/...` or passed through if already absolute/URL.
 */
export function resolveMeshUrl(path) {
  if (!path) return "";
  const s = String(path).trim();
  if (!s) return "";
  if (s.startsWith("http://") || s.startsWith("https://") || s.startsWith("/")) return s;
  if (s.startsWith("cad/")) return `/${s}`;
  return `/cad/${s}`;
}

/**
 * Safe lightweight syntax highlighter for XML and JSON compliance artifacts.
 */
export function highlightArtifact(text, contentType = "application/xml") {
  const raw = String(text ?? "");
  const trimmed = raw.trim();
  if (contentType.includes("json") || trimmed.startsWith("{") || trimmed.startsWith("[")) {
    let pretty = raw;
    try {
      pretty = JSON.stringify(JSON.parse(raw), null, 2);
    } catch {
      // Keep raw.
    }
    return esc(pretty)
      .replace(/(&quot;[^&]*?&quot;)(\s*:)/g, '<span class="xml-attr">$1</span>$2')
      .replace(/(:\s*)(&quot;[^&]*?&quot;)/g, '$1<span class="xml-val">$2</span>')
      .replace(/(:\s*)(-?\d+(?:\.\d+)?|\btrue\b|\bfalse\b|\bnull\b)/g, '$1<span class="xml-tag">$2</span>');
  }

  // Plain text / EDI / FEC / CSV fallback
  const escaped = esc(raw);
  if (!contentType.includes("xml") && !trimmed.startsWith("<")) {
    return escaped;
  }

  // XML highlight
  return escaped
    .replace(/(&lt;!--[\s\S]*?--&gt;)/g, '<span class="xml-comment">$1</span>')
    .replace(/(&lt;\?[\s\S]*?\?&gt;)/g, '<span class="xml-pi">$1</span>')
    .replace(/(&lt;\/?)([\w:.-]+)([\s\S]*?)(\/?&gt;)/g, (_m, open, tag, attrs, close) => {
      const hiAttrs = attrs.replace(
        /(\s+)([\w:.-]+)(=)(&quot;[^&]*?&quot;)/g,
        '$1<span class="xml-attr">$2</span>$3<span class="xml-val">$4</span>',
      );
      return `<span class="xml-tag">${open}${tag}</span>${hiAttrs}<span class="xml-tag">${close}</span>`;
    });
}
