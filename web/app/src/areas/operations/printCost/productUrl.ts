import { materialSpecFor, normalizeMaterialCode } from "./printMaterials";

export interface ParsedProductUrl {
  url: string;
  canonicalUrl: string;
  title?: string;
  vendor?: string;
  price?: number;
  currency?: string;
  spoolGrams?: number;
  material?: string;
  color?: string;
  imageUrl?: string;
  source: "server" | "url-slug";
}

interface StoreRule {
  hostMatch: RegExp;
  vendor: string;
}

const KNOWN_STORES: readonly StoreRule[] = [
  { hostMatch: /(^|\.)bambulab\.com$/i, vendor: "Bambu Lab" },
  { hostMatch: /(^|\.)polymaker\.com$/i, vendor: "Polymaker" },
  { hostMatch: /(^|\.)prusa3d\.com$/i, vendor: "Prusament" },
  { hostMatch: /(^|\.)overture3d\.com$/i, vendor: "Overture" },
  { hostMatch: /(^|\.)esun3d\.(com|net)$/i, vendor: "eSUN" },
  { hostMatch: /(^|\.)sunlu\.com$/i, vendor: "Sunlu" },
  { hostMatch: /(^|\.)elegoo\.com$/i, vendor: "Elegoo" },
  { hostMatch: /(^|\.)hatchbox3d\.com$/i, vendor: "Hatchbox" },
  { hostMatch: /(^|\.)matterhackers\.com$/i, vendor: "MatterHackers" },
  { hostMatch: /(^|\.)printedsolid\.com$/i, vendor: "Printed Solid" },
  { hostMatch: /(^|\.)microcenter\.com$/i, vendor: "Inland / Micro Center" },
  { hostMatch: /(^|\.)amazon\.[a-z.]+$/i, vendor: "Amazon" },
];

const COLOR_HINTS: ReadonlyArray<[RegExp, string]> = [
  [/\b(matte\s+)?black|charcoal|obsidian|onyx\b/i, "Black"],
  [/\b(jade\s+|matte\s+)?white|ivory|snow\b/i, "White"],
  [/\b(ash\s+|slate\s+|silver\s+)?gr[ae]y\b/i, "Grey"],
  [/\bclear|translucent|transparent|natural\b/i, "Translucent Clear"],
  [/\b(forest\s+|dark\s+|bambu\s+)?green|teal|spruce\b/i, "Green"],
  [/\b(cobalt\s+|navy\s+|royal\s+|sky\s+)?blue\b/i, "Blue"],
  [/\b(crimson\s+|scarlet\s+)?red\b/i, "Red"],
  [/\borange|vermilion\b/i, "Orange"],
  [/\byellow|gold\b/i, "Yellow"],
  [/\bpurple|violet\b/i, "Purple"],
];

function titleCase(raw: string): string {
  return raw
    .split(/\s+/)
    .filter(Boolean)
    .map(word => {
      if (/^(PLA\+?|PETG|PET-GF\d*|PET-CF|PA\d*-CF|ABS|ASA|TPU|PC|HF|CF|GF|RGB|AMS|3D)$/i.test(word)) {
        return word.toUpperCase();
      }
      if (/^\d+(kg|g|mm)$/i.test(word)) return word.toLowerCase();
      return word[0].toUpperCase() + word.slice(1).toLowerCase();
    })
    .join(" ");
}

export function inferSpoolGrams(text: string): number | undefined {
  const kg = text.match(/\b(\d+(?:\.\d+)?)\s*kg\b/i);
  if (kg) {
    const g = Math.round(Number(kg[1]) * 1000);
    if (g >= 100 && g <= 10000) return g;
  }
  const grams = text.match(/\b(250|500|750|1000|2000|3000|5000)\s*g\b/i);
  if (grams) return Number(grams[1]);
  return undefined;
}

export function inferColorHint(text: string): string | undefined {
  for (const [pattern, name] of COLOR_HINTS) {
    if (pattern.test(text)) return name;
  }
  return undefined;
}

export function normalizeProductUrlInput(raw: string): URL | null {
  const trimmed = raw.trim();
  if (!trimmed) return null;
  const candidate = /^https?:\/\//i.test(trimmed) ? trimmed : `https://${trimmed}`;
  try {
    const parsed = new URL(candidate);
    if (parsed.protocol !== "http:" && parsed.protocol !== "https:") return null;
    if (!parsed.hostname || !parsed.hostname.includes(".")) return null;
    return parsed;
  } catch {
    return null;
  }
}

/**
 * Extracts vendor, product name, polymer tag, spool weight, and color directly from a product URL
 * with zero network access so URL pasting works offline and on static hosting.
 */
export function parseProductUrlOffline(raw: string): ParsedProductUrl | null {
  const url = normalizeProductUrlInput(raw);
  if (!url) return null;
  const matchedStore = KNOWN_STORES.find(rule => rule.hostMatch.test(url.hostname));
  const fallbackVendor = url.hostname.replace(/^www\.|^us\.|^eu\.|^store\./i, "").split(".")[0] ?? "";
  const vendor = matchedStore?.vendor ?? (fallbackVendor ? titleCase(fallbackVendor) : undefined);

  const segments = url.pathname
    .split("/")
    .map(seg => decodeURIComponent(seg))
    .filter(seg => seg && !/^(products?|dp|gp|item|p|shop|collections?|en|us|catalog)$/i.test(seg) && !/^B0[A-Z0-9]{8}$/i.test(seg));
  const slugSegment = segments[segments.length - 1] ?? "";
  const cleanedSlug = slugSegment.replace(/\.(html?|php|aspx)$/i, "").replace(/[-_+]+/g, " ").trim();
  const queryText = [url.searchParams.get("variant"), url.searchParams.get("color"), url.searchParams.get("weight")]
    .filter(Boolean)
    .join(" ");
  const combined = `${cleanedSlug} ${queryText}`.trim();

  const materialMatch = combined.match(
    /\b(PA12[\s-]?CF|PETG[\s-]?CF|PLA[\s-]?CF|PET[\s-]?GF\d*|PET[\s-]?CF|PA[\s-]?CF|PLA\+|PETG|PLA|ASA|ABS|TPU|PC)\b/i,
  );
  const material = materialMatch ? normalizeMaterialCode(materialMatch[1]) : undefined;
  const spoolGrams = inferSpoolGrams(combined);
  const color = inferColorHint(combined);
  const title = cleanedSlug ? titleCase(cleanedSlug) : undefined;
  const defaultSpec = material ? materialSpecFor(material) : undefined;

  return {
    url: url.href,
    canonicalUrl: url.href,
    title,
    vendor,
    material,
    spoolGrams: spoolGrams ?? defaultSpec?.defaultSpoolGrams,
    color,
    source: "url-slug",
  };
}

interface ServerProductUrlPayload {
  url?: string;
  canonical_url?: string;
  title?: string | null;
  vendor?: string | null;
  price?: string | number | null;
  currency?: string | null;
  spool_grams?: number | null;
  material?: string | null;
  color?: string | null;
  image_url?: string | null;
}

/**
 * Enriches a filament or component URL. Uses the offline slug parser immediately, then optionally
 * upgrades with live server metadata when running on an authenticated Bomcad server.
 */
export async function resolveProductUrl(
  rawUrl: string,
  options?: { allowServerFetch?: boolean; signal?: AbortSignal },
): Promise<ParsedProductUrl | null> {
  const offline = parseProductUrlOffline(rawUrl);
  if (!offline) return null;
  if (!options?.allowServerFetch || typeof fetch !== "function") return offline;

  try {
    const response = await fetch("/api/integrations/product-url", {
      method: "POST",
      headers: { "Content-Type": "application/json", Accept: "application/json" },
      credentials: "same-origin",
      body: JSON.stringify({ url: offline.url }),
      signal: options.signal,
    });
    if (!response.ok) return offline;
    const envelope = (await response.json()) as { data?: ServerProductUrlPayload } & ServerProductUrlPayload;
    const payload = envelope.data ?? envelope;
    const parsedPrice = payload.price !== undefined && payload.price !== null && payload.price !== ""
      ? Number(payload.price)
      : undefined;
    return {
      url: offline.url,
      canonicalUrl: payload.canonical_url || offline.canonicalUrl,
      title: payload.title || offline.title,
      vendor: payload.vendor || offline.vendor,
      price: parsedPrice && Number.isFinite(parsedPrice) && parsedPrice > 0 ? parsedPrice : undefined,
      currency: payload.currency || "USD",
      spoolGrams: payload.spool_grams && payload.spool_grams >= 100 ? payload.spool_grams : offline.spoolGrams,
      material: payload.material ? normalizeMaterialCode(payload.material) : offline.material,
      color: payload.color || offline.color,
      imageUrl: payload.image_url && /^https?:\/\//i.test(payload.image_url) ? payload.image_url : undefined,
      source: "server",
    };
  } catch {
    return offline;
  }
}
