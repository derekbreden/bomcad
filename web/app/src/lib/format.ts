/**
 * Canonical Bomcad v2 formatting & binary file utilities.
 * - Exact string-preserving decimal currency formatting (tabular numerals).
 * - Proper binary File -> base64 conversion via ArrayBuffer (NEVER file.text() on PDFs/images!).
 * - Dual inch / millimetre dimension display helpers.
 */

export function paymentTermsLabel(days: number) {
  return days === 0 ? "Due on receipt" : `Net ${countOf(days, "day")}`;
}

export function parseDecimal(value: string | number | null | undefined): number {
  if (value === null || value === undefined || value === "") return 0;
  if (typeof value === "number") return Number.isFinite(value) ? value : 0;
  const cleaned = String(value).replace(/[$,\s]/g, "");
  const n = Number(cleaned);
  return Number.isFinite(n) ? n : 0;
}

const US_GROUPED_NUMBER_RE = /^[+-]?\d{1,3}(?:,\d{3})+(?:\.\d+)?$/;
const PLAIN_DECIMAL_RE = /^[+-]?(?:\d+(?:\.\d+)?|\.\d+)$/;

/**
 * Strictly parses a user-entered decimal string and formats it to `decimals` fractional digits
 * using exact integer decimal rounding (no IEEE-754 drift). Rejects ambiguous comma-decimals
 * (e.g. `"6,75"`) and non-numeric strings by returning `null` instead of silently zeroing.
 */
export function parseStrictDecimalString(
  value: string | number | null | undefined,
  decimals: number,
  opts?: { allowPercent?: boolean },
): string | null {
  if (value === null || value === undefined) return null;
  let raw = String(value).trim();
  if (!raw) return null;
  if (opts?.allowPercent) {
    if (raw.endsWith("%")) raw = raw.slice(0, -1).trim();
  } else if (raw.startsWith("$")) {
    raw = raw.slice(1).trim();
  }
  if (!raw) return null;
  if (raw.includes(",")) {
    if (!US_GROUPED_NUMBER_RE.test(raw)) return null;
    raw = raw.replace(/,/g, "");
  } else if (!PLAIN_DECIMAL_RE.test(raw)) {
    return null;
  }
  const neg = raw.startsWith("-");
  const unsigned = raw.startsWith("-") || raw.startsWith("+") ? raw.slice(1) : raw;
  const [intPartRaw, fracPartRaw = ""] = unsigned.split(".");
  const intPart = intPartRaw || "0";
  const paddedFrac = fracPartRaw.padEnd(decimals + 1, "0");
  const keepFrac = paddedFrac.slice(0, decimals);
  const roundDigit = Number(paddedFrac[decimals] ?? "0");
  let scaled = BigInt(intPart + keepFrac);
  if (roundDigit >= 5) scaled += 1n;
  if (scaled === 0n) {
    return decimals > 0 ? `0.${"0".repeat(decimals)}` : "0";
  }
  const str = scaled.toString().padStart(decimals + 1, "0");
  const out = decimals > 0 ? `${str.slice(0, -decimals)}.${str.slice(-decimals)}` : str;
  return neg ? `-${out}` : out;
}

export function parseStrictDecimal(
  value: string | number | null | undefined,
  opts?: { allowPercent?: boolean },
): number | null {
  const formatted = parseStrictDecimalString(value, 6, opts);
  if (formatted === null) return null;
  const n = Number(formatted);
  return Number.isFinite(n) ? n : null;
}

const ZERO_DECIMAL_CURRENCIES = new Set([
  "JPY",
  "KRW",
  "VND",
  "CLP",
  "HUF",
  "TWD",
  "IDR",
  "ISK",
  "PYG",
  "UGX",
  "RWF",
  "XOF",
  "XAF",
  "XPF",
]);

const THREE_DECIMAL_CURRENCIES = new Set(["BHD", "KWD", "OMR", "JOD", "TND", "LYD", "IQD"]);

export function currencyMinorUnits(currency = "USD"): number {
  const code = currency.toUpperCase();
  if (ZERO_DECIMAL_CURRENCIES.has(code)) return 0;
  if (THREE_DECIMAL_CURRENCIES.has(code)) return 3;
  return 2;
}

export function normalizeZero(value: number, digits = 2): number {
  const eps = 0.5 * Math.pow(10, -digits);
  return Math.abs(value) < eps ? 0 : value;
}

export function formatMoney(
  value: string | number | null | undefined,
  currency = "USD",
  showSign = false,
): string {
  const digits = currencyMinorUnits(currency);
  const num = normalizeZero(parseDecimal(value), digits);
  const absFormatted = new Intl.NumberFormat("en-US", {
    style: "currency",
    currency,
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(Math.abs(num));
  if (num < 0) return `-${absFormatted}`;
  if (showSign && num > 0) return `+${absFormatted}`;
  return absFormatted;
}

/**
 * Formats a signed money figure using a true typographic minus (`\u2212`) for ledger registers.
 */
export function formatSignedMoney(
  value: string | number | null | undefined,
  currency = "USD",
): string {
  const digits = currencyMinorUnits(currency);
  const num = normalizeZero(parseDecimal(value), digits);
  const absFormatted = new Intl.NumberFormat("en-US", {
    style: "currency",
    currency,
    minimumFractionDigits: digits,
    maximumFractionDigits: digits,
  }).format(Math.abs(num));
  if (num < 0) return `\u2212${absFormatted}`;
  if (num > 0) return `+${absFormatted}`;
  return absFormatted;
}

const localDate = (includeYear: boolean) => new Intl.DateTimeFormat("en-US", {
  month: "short", day: "numeric", year: includeYear ? "numeric" : undefined,
});
const shortDate = localDate(false);
const fullDate = localDate(true);

/** Calendar days belong to the record. Only timestamps move with the viewer. */
export function formatShortDate(iso: string | null | undefined, includeYear = false): string {
  if (!iso) return "—";
  const value = iso.trim();
  if (!/^\d{4}-\d\d-\d\d/.test(value)) return iso;
  const date = new Date(value.length === 10 ? `${value}T12:00:00` : value);
  if (!Number.isFinite(date.valueOf())) return iso;
  return (includeYear ? fullDate : shortDate).format(date);
}

const localClock = (seconds: boolean) => new Intl.DateTimeFormat("en-US", {
  hour: "numeric", minute: "2-digit", second: seconds ? "2-digit" : undefined, timeZoneName: "short",
});
const clock = localClock(false);
const preciseClock = localClock(true);

export function formatLocalTimestamp(iso: string | null | undefined, includeSeconds = false): string {
  const value = iso?.trim();
  if (!value) return "—";
  if (/^\d{4}-\d\d-\d\d$/.test(value)) return formatShortDate(value, true);
  const date = new Date(value);
  if (!Number.isFinite(date.valueOf())) return value;
  return `${fullDate.format(date)} · ${(includeSeconds ? preciseClock : clock).format(date)}`;
}

export function formatQty(value: string | number | null | undefined, decimals = 2): string {
  const num = parseDecimal(value);
  return new Intl.NumberFormat("en-US", {
    minimumFractionDigits: decimals,
    maximumFractionDigits: decimals,
  }).format(num);
}

export function formatDualLength(mm: number, mode: "dual" | "mm" | "in" = "dual"): string {
  const inches = mm / 25.4;
  if (mode === "mm") return `${mm.toFixed(2)} mm`;
  if (mode === "in") return `${inches.toFixed(4)} in`;
  return `${inches.toFixed(4)} in (${mm.toFixed(2)} mm)`;
}

/** A count and the noun it counts, singular for exactly one: `countOf(1, "line")` reads "1 line". */
export function countOf(n: number, singular: string, plural = `${singular}s`): string {
  return `${n.toLocaleString("en-US")} ${n === 1 ? singular : plural}`;
}

export function formatPercent(value: number | string | null | undefined, decimals = 1): string {
  return `${parseDecimal(value).toFixed(decimals)}%`;
}

export function validDate(value: unknown): value is string {
  if (typeof value !== "string" || !/^\d{4}-\d\d-\d\d$/.test(value)) return false;
  const date = new Date(value);
  return Number.isFinite(date.valueOf()) && date.toISOString().startsWith(value);
}

export function isoDate(text: string) {
  const value = text.trim();
  const iso = /^(\d{4})-(\d{1,2})-(\d{1,2})$/.exec(value);
  const us = /^(\d{1,2})\/(\d{1,2})\/(\d{2}|\d{4})$/.exec(value);
  const parts = iso ? [iso[1], iso[2], iso[3]] : us ? [us[3].length === 2 ? "20" + us[3] : us[3], us[1], us[2]] : undefined;
  if (!parts) return "";
  const [year, month, day] = parts;
  const date = `${year}-${month.padStart(2, "0")}-${day.padStart(2, "0")}`;
  return validDate(date) ? date : "";
}

export function todayIsoDate(daysAhead = 0): string {
  const today = new Date();
  if (daysAhead) today.setDate(today.getDate() + daysAhead);
  return localIsoDate(today);
}

export function localIsoDate(d: Date): string {
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function yearStartIsoDate(): string {
  return `${new Date().getFullYear()}-01-01`;
}

/**
 * Safely encodes ANY binary File (PDF, PNG, JPEG, OFX, CSV) to standard Base64 using
 * ArrayBuffer + Uint8Array chunking. NEVER calls file.text() on binary payloads!
 */
export async function fileToBase64(file: File): Promise<string> {
  const buffer = await file.arrayBuffer();
  return arrayBufferToBase64(buffer);
}

export function arrayBufferToBase64(buffer: ArrayBuffer): string {
  const bytes = new Uint8Array(buffer);
  const chunkSize = 0x8000;
  let binary = "";
  for (let i = 0; i < bytes.length; i += chunkSize) {
    const slice = bytes.subarray(i, Math.min(i + chunkSize, bytes.length));
    binary += String.fromCharCode(...slice);
  }
  return btoa(binary);
}

export function triggerBlobDownload(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  const a = document.createElement("a");
  a.href = url;
  a.download = filename;
  document.body.appendChild(a);
  a.click();
  a.remove();
  setTimeout(() => {
    if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
      URL.revokeObjectURL(url);
    }
  }, 1000);
}

export function slugifyTenant(input: string): string {
  return input
    .toLowerCase()
    .trim()
    .replace(/[^a-z0-9]+/g, "-")
    .replace(/^-+|-+$/g, "")
    .slice(0, 48);
}
