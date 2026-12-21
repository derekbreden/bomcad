import { readTable, readTableFile, type Table } from "../../../lib/table/table";
import { unzip } from "../../../lib/table/zip";
import { materialSpecFor, normalizeMaterialCode } from "./printMaterials";

export interface ParsedFilamentSlice {
  slotId: string;
  material: string;
  color: string;
  grams: number;
  meters: number;
  trayInfoIdx?: string;
}

export interface ParsedSinglePrintFile {
  kind: "sliced" | "stl-estimate";
  filename: string;
  plateCount: number;
  weightGrams: number;
  durationMinutes: number;
  hours: number;
  mins: number;
  parts: string[];
  material: string;
  color: string;
  filaments: ParsedFilamentSlice[];
  printerModel?: string;
  nozzleMm?: string;
  slicer?: string;
  slicedAt?: string;
  suggestedPricePerKg: number;
  suggestedSpoolGrams: number;
  thumbnailDataUrl?: string;
  dimsMm?: string;
  solidCm3?: number;
  note: string;
}

export interface ImportedSpoolRecord {
  externalId: string;
  brand: string;
  material: string;
  series: string;
  color: string;
  initialGrams: number;
  remainingGrams: number;
  remainPercent: number;
  rfidTag?: string;
  amsSlot?: string;
  pricePerKg?: number;
  updatedAt?: string;
}

export interface ImportedRunRecord {
  filename: string;
  date: string;
  printerName: string;
  printerModel?: string;
  durationMinutes: number;
  grams: number;
  status: "completed" | "failed" | "estimated";
  filaments: Array<{
    material: string;
    color: string;
    grams: number;
    series?: string;
    trayInfoIdx?: string;
  }>;
  parts: string[];
  sourceKind: "3mf" | "gcode" | "csv" | "orca-stats" | "bambu-tasks";
  thumbnailDataUrl?: string;
}

export interface ParsedDropBatch {
  singlePreview?: ParsedSinglePrintFile;
  runs: ImportedRunRecord[];
  spools: ImportedSpoolRecord[];
  warnings: string[];
}

export interface ParsedPartMappingRow {
  pattern: string;
  partId: string;
  partName: string;
  routingOp: string;
  setupMinutes: number;
}

export interface FileLike {
  name: string;
  size: number;
  lastModified?: number;
  arrayBuffer(): Promise<ArrayBuffer>;
  text(): Promise<string>;
  slice(start?: number, end?: number): Blob;
}

const DECODER = new TextDecoder();

function bytesToBase64DataUrl(bytes: Uint8Array, mime: string): string {
  let binary = "";
  const chunk = 0x8000;
  for (let i = 0; i < bytes.length; i += chunk) {
    binary += String.fromCharCode(...bytes.subarray(i, i + chunk));
  }
  return `data:${mime};base64,${btoa(binary)}`;
}

function normalizeHexColor(raw?: string | null, fallback = "#095D56"): string {
  if (!raw) return fallback;
  const cleaned = raw.trim().replace(/^0x/i, "");
  const match = cleaned.match(/^#?([0-9a-f]{6})/i);
  return match ? `#${match[1].toUpperCase()}` : fallback;
}

export function parseDurationSeconds(str?: string | null): number {
  if (!str) return 0;
  const trimmed = str.trim();
  if (/^\d+(?:\.\d+)?$/.test(trimmed)) return Math.round(Number(trimmed));
  const hms = trimmed.match(/^(\d+):(\d{1,2})(?::(\d{1,2}))?$/);
  if (hms) {
    const a = Number(hms[1]);
    const b = Number(hms[2]);
    const c = hms[3] !== undefined ? Number(hms[3]) : 0;
    return hms[3] !== undefined ? a * 3600 + b * 60 + c : a * 3600 + b * 60;
  }
  let secs = 0;
  const d = trimmed.match(/(\d+(?:\.\d+)?)\s*d/i);
  const h = trimmed.match(/(\d+(?:\.\d+)?)\s*h/i);
  const m = trimmed.match(/(\d+(?:\.\d+)?)\s*m(?!s)/i);
  const s = trimmed.match(/(\d+(?:\.\d+)?)\s*s/i);
  if (d) secs += Number(d[1]) * 86400;
  if (h) secs += Number(h[1]) * 3600;
  if (m) secs += Number(m[1]) * 60;
  if (s) secs += Number(s[1]);
  return Math.round(secs);
}

function isoDateFromValue(raw?: unknown, fallbackMs?: number): string {
  if (typeof raw === "string" && raw.trim()) {
    const trimmed = raw.trim();
    const iso = trimmed.match(/(\d{4}-\d{2}-\d{2})/);
    if (iso) return iso[1];
    const parsed = Date.parse(trimmed);
    if (Number.isFinite(parsed)) return new Date(parsed).toISOString().slice(0, 10);
  }
  if (typeof raw === "number" && Number.isFinite(raw) && raw > 1_000_000_000) {
    const ms = raw > 1e12 ? raw : raw * 1000;
    return new Date(ms).toISOString().slice(0, 10);
  }
  if (fallbackMs && Number.isFinite(fallbackMs) && fallbackMs > 0) {
    return new Date(fallbackMs).toISOString().slice(0, 10);
  }
  return new Date().toISOString().slice(0, 10);
}

const BAMBU_MODEL_NAMES: Readonly<Record<string, string>> = {
  C11: "Bambu Lab X1C",
  C12: "Bambu Lab P1S",
  C13: "Bambu Lab X1E",
  "BL-P001": "Bambu Lab X1C",
  "BL-P002": "Bambu Lab P1P",
  N1: "Bambu Lab A1 mini",
  N2S: "Bambu Lab A1",
  O1D: "Bambu Lab H2D",
  O1C: "Bambu Lab H2C",
  O1C2: "Bambu Lab H2C",
};

function friendlyPrinterName(raw?: string | null): string {
  const clean = (raw ?? "").trim();
  if (!clean) return "ImportedPrinter_001";
  return BAMBU_MODEL_NAMES[clean] ?? clean;
}

export function parseGcodeMetadata(text: string): {
  weightGrams: number;
  durationSeconds: number;
  material: string;
  color: string;
  printerModel?: string;
  nozzleMm?: string;
  slicer?: string;
  filaments: ParsedFilamentSlice[];
} {
  let weightGrams = 0;
  const weightPatterns = [
    /;\s*total filament weight\s*\[g\]\s*[:=]\s*([\d.,\s]+)/i,
    /;\s*total filament used\s*\[g\]\s*[:=]\s*([\d.,\s]+)/i,
    /;\s*filament used\s*\[g\]\s*[:=]\s*([\d.,\s]+)/i,
    /;\s*weight\s*[:=]\s*([\d.]+)\s*g/i,
  ];
  let perToolWeights: number[] = [];
  for (const rx of weightPatterns) {
    const match = text.match(rx);
    if (match?.[1]) {
      const nums = match[1].split(/[,\s;]+/).map(Number).filter(n => n > 0 && Number.isFinite(n));
      if (nums.length) {
        perToolWeights = nums;
        weightGrams = nums.reduce((a, b) => a + b, 0);
        break;
      }
    }
  }

  let durationSeconds = 0;
  const timePatterns = [
    /;\s*total estimated time\s*[:=]\s*([^\r\n]+)/i,
    /;\s*estimated printing time[^:=]*[:=]\s*([^\r\n]+)/i,
    /;\s*model printing time[^:=]*[:=]\s*([^\r\n]+)/i,
    /;\s*TIME\s*:\s*(\d+)/i,
  ];
  for (const rx of timePatterns) {
    const match = text.match(rx);
    if (match?.[1]) {
      durationSeconds = parseDurationSeconds(match[1]);
      if (durationSeconds > 0) break;
    }
  }

  const matMatch = text.match(/;\s*filament_type\s*=\s*([^\r\n]+)/i);
  const rawMats = matMatch
    ? matMatch[1].split(/[;,]/).map(s => s.trim()).filter(Boolean)
    : [];
  const colMatch = text.match(/;\s*filament_colour\s*=\s*([^\r\n]+)/i);
  const rawCols = colMatch
    ? colMatch[1].split(/[;,]/).map(s => s.trim()).filter(Boolean)
    : [];

  const material = normalizeMaterialCode(rawMats[0]);
  const spec = materialSpecFor(material);
  if (!weightGrams) {
    const curaMeters = text.match(/;\s*Filament used\s*:\s*([\d.]+)\s*m/i);
    if (curaMeters) {
      const meters = Number(curaMeters[1]);
      if (meters > 0) {
        const cm3 = Math.PI * 0.0875 * 0.0875 * (meters * 100);
        weightGrams = Number((cm3 * spec.densityGcm3).toFixed(2));
      }
    }
  }

  const color = normalizeHexColor(rawCols[0], spec.color);
  const printerMatch = text.match(/;\s*printer_model\s*=\s*([^\r\n]+)/i)
    ?? text.match(/;\s*printer_settings_id\s*=\s*([^\r\n]+)/i);
  const nozzleMatch = text.match(/;\s*nozzle_diameter\s*=\s*([\d.]+)/i);
  const slicerMatch = text.match(/;\s*(?:generated by\s+)?(BambuStudio[^\r\n]*|OrcaSlicer[^\r\n]*|PrusaSlicer[^\r\n]*|Cura_SteamEngine[^\r\n]*)/i);

  const filaments: ParsedFilamentSlice[] = [];
  if (perToolWeights.length > 0) {
    perToolWeights.forEach((grams, index) => {
      const code = normalizeMaterialCode(rawMats[index] ?? material);
      const itemSpec = materialSpecFor(code);
      filaments.push({
        slotId: String(index + 1),
        material: code,
        color: normalizeHexColor(rawCols[index], itemSpec.color),
        grams: Number(grams.toFixed(2)),
        meters: Number(((grams / itemSpec.densityGcm3) / 2.405).toFixed(2)),
      });
    });
  } else if (weightGrams > 0) {
    filaments.push({
      slotId: "1",
      material,
      color,
      grams: Number(weightGrams.toFixed(2)),
      meters: Number(((weightGrams / spec.densityGcm3) / 2.405).toFixed(2)),
    });
  }

  return {
    weightGrams: Number(weightGrams.toFixed(2)),
    durationSeconds,
    material,
    color,
    printerModel: printerMatch?.[1]?.trim(),
    nozzleMm: nozzleMatch?.[1]?.trim(),
    slicer: slicerMatch?.[1]?.trim(),
    filaments,
  };
}

export function parseStlBytes(bytes: Uint8Array, filename: string, fillFactor = 0.35): ParsedSinglePrintFile {
  const view = new DataView(bytes.buffer, bytes.byteOffset, bytes.byteLength);
  let volMm3 = 0;
  let minX = Infinity, minY = Infinity, minZ = Infinity;
  let maxX = -Infinity, maxY = -Infinity, maxZ = -Infinity;
  let tris = 0;

  const accum = (
    x0: number, y0: number, z0: number,
    x1: number, y1: number, z1: number,
    x2: number, y2: number, z2: number,
  ) => {
    volMm3 += (x0 * (y1 * z2 - y2 * z1) - y0 * (x1 * z2 - x2 * z1) + z0 * (x1 * y2 - x2 * y1)) / 6;
    minX = Math.min(minX, x0, x1, x2); maxX = Math.max(maxX, x0, x1, x2);
    minY = Math.min(minY, y0, y1, y2); maxY = Math.max(maxY, y0, y1, y2);
    minZ = Math.min(minZ, z0, z1, z2); maxZ = Math.max(maxZ, z0, z1, z2);
    tris++;
  };

  const declaredTriCount = bytes.length >= 84 ? view.getUint32(80, true) : 0;
  const expectedBinarySize = 84 + declaredTriCount * 50;
  const headerPrefix = DECODER.decode(bytes.subarray(0, Math.min(80, bytes.length))).trimStart();
  const looksBinary = bytes.length >= 84
    && declaredTriCount > 0
    && expectedBinarySize <= bytes.length
    && expectedBinarySize >= bytes.length - 256
    && !(headerPrefix.startsWith("solid") && DECODER.decode(bytes.subarray(0, Math.min(512, bytes.length))).includes("facet normal"));

  if (looksBinary) {
    let off = 84;
    for (let i = 0; i < declaredTriCount; i++) {
      accum(
        view.getFloat32(off + 12, true), view.getFloat32(off + 16, true), view.getFloat32(off + 20, true),
        view.getFloat32(off + 24, true), view.getFloat32(off + 28, true), view.getFloat32(off + 32, true),
        view.getFloat32(off + 36, true), view.getFloat32(off + 40, true), view.getFloat32(off + 44, true),
      );
      off += 50;
    }
  } else {
    const text = DECODER.decode(bytes);
    const re = /vertex\s+([-+\deE.]+)\s+([-+\deE.]+)\s+([-+\deE.]+)/g;
    const verts: number[] = [];
    let match: RegExpExecArray | null;
    while ((match = re.exec(text)) !== null) {
      verts.push(Number(match[1]), Number(match[2]), Number(match[3]));
      if (verts.length === 9) {
        accum(verts[0], verts[1], verts[2], verts[3], verts[4], verts[5], verts[6], verts[7], verts[8]);
        verts.length = 0;
      }
    }
  }

  if (tris === 0) throw new Error("Could not read triangles from this STL file.");
  const solidCm3 = Math.abs(volMm3) / 1000;
  const spec = materialSpecFor("PLA");
  const estGrams = Math.max(1, Number((solidCm3 * fillFactor * spec.densityGcm3).toFixed(1)));
  const estMins = Math.max(10, Math.round((estGrams / 22) * 60));
  const dimsMm = Number.isFinite(minX)
    ? `${Math.round(maxX - minX)} × ${Math.round(maxY - minY)} × ${Math.round(maxZ - minZ)} mm`
    : undefined;
  const partName = filename.replace(/\.stl$/i, "");

  return {
    kind: "stl-estimate",
    filename,
    plateCount: 1,
    weightGrams: estGrams,
    durationMinutes: estMins,
    hours: Math.floor(estMins / 60),
    mins: estMins % 60,
    parts: [partName],
    material: spec.code,
    color: spec.color,
    filaments: [{ slotId: "1", material: spec.code, color: spec.color, grams: estGrams, meters: Number((estGrams / 2.98).toFixed(1)) }],
    suggestedPricePerKg: spec.costPerKgUsd,
    suggestedSpoolGrams: spec.defaultSpoolGrams,
    dimsMm,
    solidCm3: Number(solidCm3.toFixed(1)),
    note: `Estimated from 3D mesh${dimsMm ? ` (${dimsMm})` : ""} — drop a sliced .gcode.3mf for exact slicer weight.`,
  };
}

function parseSliceInfoXml(xml: string): {
  plateCount: number;
  weightGrams: number;
  totalSeconds: number;
  parts: string[];
  filaments: ParsedFilamentSlice[];
  printerModel?: string;
  nozzleMm?: string;
  slicer?: string;
} {
  let plateCount = 0;
  let weightGrams = 0;
  let totalSeconds = 0;
  const parts: string[] = [];
  const filamentsByKey = new Map<string, ParsedFilamentSlice>();
  let printerModel: string | undefined;
  let nozzleMm: string | undefined;
  let slicer: string | undefined;

  if (typeof DOMParser !== "undefined") {
    const doc = new DOMParser().parseFromString(xml, "application/xml");
    const headerItems = Array.from(doc.querySelectorAll("header_item"));
    const clientType = headerItems.find(h => h.getAttribute("key") === "X-BBL-Client-Type")?.getAttribute("value");
    const clientVer = headerItems.find(h => h.getAttribute("key") === "X-BBL-Client-Version")?.getAttribute("value");
    if (clientType || clientVer) slicer = [clientType, clientVer].filter(Boolean).join(" ");

    const plates = Array.from(doc.querySelectorAll("plate"));
    plateCount = plates.length || 1;
    for (const plate of plates) {
      for (const meta of Array.from(plate.querySelectorAll("metadata"))) {
        const key = meta.getAttribute("key");
        const val = meta.getAttribute("value") ?? "";
        if (key === "weight") weightGrams += Number(val) || 0;
        if (key === "prediction") totalSeconds += Number(val) || 0;
        if (key === "printer_model_id" && val && !printerModel) printerModel = val;
        if (key === "nozzle_diameters" && val && !nozzleMm) nozzleMm = val;
      }
      for (const obj of Array.from(plate.querySelectorAll("object"))) {
        if (obj.getAttribute("skipped") !== "true") {
          const name = obj.getAttribute("name");
          if (name) parts.push(name);
        }
      }
      for (const fil of Array.from(plate.querySelectorAll("filament"))) {
        const g = Number(fil.getAttribute("used_g")) || 0;
        const m = Number(fil.getAttribute("used_m")) || 0;
        if (g <= 0 && m <= 0) continue;
        const material = normalizeMaterialCode(fil.getAttribute("type"));
        const spec = materialSpecFor(material);
        const color = normalizeHexColor(fil.getAttribute("color"), spec.color);
        const slotId = fil.getAttribute("id") || String(filamentsByKey.size + 1);
        const trayInfoIdx = fil.getAttribute("tray_info_idx") || undefined;
        const key = `${material}|${color}|${trayInfoIdx ?? ""}`;
        const existing = filamentsByKey.get(key);
        if (existing) {
          existing.grams = Number((existing.grams + g).toFixed(2));
          existing.meters = Number((existing.meters + m).toFixed(2));
        } else {
          filamentsByKey.set(key, {
            slotId,
            material,
            color,
            grams: Number(g.toFixed(2)),
            meters: Number(m.toFixed(2)),
            trayInfoIdx,
          });
        }
      }
    }
  }

  const filaments = Array.from(filamentsByKey.values()).sort((a, b) => b.grams - a.grams);
  if (weightGrams <= 0 && filaments.length > 0) {
    weightGrams = Number(filaments.reduce((sum, f) => sum + f.grams, 0).toFixed(2));
  }

  return {
    plateCount: plateCount || 1,
    weightGrams: Number(weightGrams.toFixed(2)),
    totalSeconds,
    parts,
    filaments,
    printerModel,
    nozzleMm,
    slicer,
  };
}

export async function parse3mfBytes(
  bytes: Uint8Array<ArrayBuffer>,
  filename: string,
): Promise<ParsedSinglePrintFile> {
  const archive = unzip(bytes);
  const readEntry = async (name: string): Promise<Uint8Array | null> => {
    const loader = archive.get(name);
    if (!loader) return null;
    try {
      return await loader();
    } catch {
      return null;
    }
  };

  let printerModel: string | undefined;
  let slicedAt: string | undefined;
  const projectSettingsBytes = await readEntry("Metadata/project_settings.config");
  if (projectSettingsBytes) {
    try {
      const json = JSON.parse(DECODER.decode(projectSettingsBytes)) as Record<string, unknown>;
      if (typeof json.printer_model === "string" && json.printer_model.trim()) {
        printerModel = json.printer_model.trim();
      }
    } catch {
      // Non-JSON slicer config; continue with slice_info.config.
    }
  }

  const modelBytes = await readEntry("3D/3dmodel.model");
  if (modelBytes) {
    const head = DECODER.decode(modelBytes.subarray(0, Math.min(modelBytes.length, 4096)));
    const mod = head.match(/name="ModificationDate"[^>]*>([^<]+)</i) ?? head.match(/name="CreationDate"[^>]*>([^<]+)</i);
    if (mod?.[1]) slicedAt = mod[1].trim();
  }

  let thumbnailDataUrl: string | undefined;
  for (const thumbPath of ["Metadata/plate_1.png", "Metadata/plate_1_small.png", "Metadata/top_1.png"]) {
    const png = await readEntry(thumbPath);
    if (png && png.length > 0) {
      thumbnailDataUrl = bytesToBase64DataUrl(png, "image/png");
      break;
    }
  }

  const sliceInfoBytes = await readEntry("Metadata/slice_info.config");
  if (sliceInfoBytes) {
    const parsed = parseSliceInfoXml(DECODER.decode(sliceInfoBytes));
    const totalMins = Math.max(1, Math.round(parsed.totalSeconds / 60));
    const primary = parsed.filaments[0];
    const material = primary?.material ?? "PLA";
    const spec = materialSpecFor(material);
    const resolvedModel = friendlyPrinterName(printerModel ?? parsed.printerModel);
    return {
      kind: "sliced",
      filename,
      plateCount: parsed.plateCount,
      weightGrams: parsed.weightGrams,
      durationMinutes: totalMins,
      hours: Math.floor(totalMins / 60),
      mins: totalMins % 60,
      parts: parsed.parts.length ? parsed.parts : [filename.replace(/\.gcode\.3mf$|\.3mf$/i, "")],
      material,
      color: primary?.color ?? spec.color,
      filaments: parsed.filaments.length
        ? parsed.filaments
        : [{ slotId: "1", material, color: spec.color, grams: parsed.weightGrams, meters: 0 }],
      printerModel: resolvedModel,
      nozzleMm: parsed.nozzleMm,
      slicer: parsed.slicer,
      slicedAt,
      suggestedPricePerKg: spec.costPerKgUsd,
      suggestedSpoolGrams: spec.defaultSpoolGrams,
      thumbnailDataUrl,
      note: "Exact slicer numbers read offline from .gcode.3mf.",
    };
  }

  // Fallback: inspect embedded plate G-code when slice_info.config is absent.
  const embeddedGcodePath = Array.from(archive.keys()).find(key => /^Metadata\/plate_\d+\.gcode$/i.test(key) || /\.gcode$/i.test(key));
  if (embeddedGcodePath) {
    const gcodeBytes = await readEntry(embeddedGcodePath);
    if (gcodeBytes) {
      const head = DECODER.decode(gcodeBytes.subarray(0, Math.min(gcodeBytes.length, 65536)));
      const tail = gcodeBytes.length > 65536 ? DECODER.decode(gcodeBytes.subarray(gcodeBytes.length - 65536)) : "";
      const parsed = parseGcodeMetadata(`${head}\n${tail}`);
      if (parsed.weightGrams > 0 || parsed.durationSeconds > 0) {
        const totalMins = Math.max(1, Math.round(parsed.durationSeconds / 60));
        const spec = materialSpecFor(parsed.material);
        return {
          kind: "sliced",
          filename,
          plateCount: 1,
          weightGrams: parsed.weightGrams,
          durationMinutes: totalMins,
          hours: Math.floor(totalMins / 60),
          mins: totalMins % 60,
          parts: [filename.replace(/\.gcode\.3mf$|\.3mf$/i, "")],
          material: parsed.material,
          color: parsed.color,
          filaments: parsed.filaments,
          printerModel: friendlyPrinterName(printerModel ?? parsed.printerModel),
          nozzleMm: parsed.nozzleMm,
          slicer: parsed.slicer,
          slicedAt,
          suggestedPricePerKg: spec.costPerKgUsd,
          suggestedSpoolGrams: spec.defaultSpoolGrams,
          thumbnailDataUrl,
          note: "Read offline from embedded G-code inside .3mf.",
        };
      }
    }
  }

  throw new Error("This .3mf has not been sliced yet. Export a .gcode.3mf from Bambu Studio or OrcaSlicer, or drop an .stl for a mesh estimate.");
}

export function parseBambuSpoolsJson(json: unknown): ImportedSpoolRecord[] {
  if (!json || typeof json !== "object") return [];
  const rawList = Array.isArray(json)
    ? json
    : Array.isArray((json as { spools?: unknown[] }).spools)
      ? (json as { spools: unknown[] }).spools
      : [];
  const out: ImportedSpoolRecord[] = [];
  for (const item of rawList) {
    if (!item || typeof item !== "object") continue;
    const row = item as Record<string, unknown>;
    const material = normalizeMaterialCode(String(row.material_type ?? row.material ?? row.type ?? "PLA"));
    const spec = materialSpecFor(material);
    const initialGrams = Math.max(100, Number(row.initial_weight ?? row.spool_weight_g ?? spec.defaultSpoolGrams) || 1000);
    const remainPctRaw = Number(row.remain_percent ?? row.remaining_percent);
    const netWeightRaw = Number(row.net_weight ?? row.remaining_weight);
    const remainingGrams = Number.isFinite(netWeightRaw) && netWeightRaw >= 0
      ? Math.round(netWeightRaw)
      : Number.isFinite(remainPctRaw)
        ? Math.round((initialGrams * Math.max(0, Math.min(100, remainPctRaw))) / 100)
        : initialGrams;
    const remainPercent = Number.isFinite(remainPctRaw) && remainPctRaw >= 0
      ? Math.round(Math.min(100, remainPctRaw))
      : Math.round((remainingGrams / initialGrams) * 100);
    const colorRaw = typeof row.color_code === "string"
      ? row.color_code
      : Array.isArray(row.colors) && typeof row.colors[0] === "string"
        ? row.colors[0]
        : typeof row.color === "string"
          ? row.color
          : undefined;
    const priceVal = Number(row.price ?? row.cost_per_kg ?? row.spool_price);
    const brand = String(row.brand ?? row.vendor ?? "Bambu Lab").trim() || "Bambu Lab";
    const series = String(row.series ?? row.name ?? material).trim() || material;
    out.push({
      externalId: String(row.spool_id ?? row.id ?? `SPL-${out.length + 1}`),
      brand,
      material,
      series,
      color: normalizeHexColor(colorRaw, spec.color),
      initialGrams,
      remainingGrams,
      remainPercent,
      rfidTag: typeof row.tag_uid === "string" && row.tag_uid.trim() ? row.tag_uid.trim() : undefined,
      amsSlot: typeof row.bound_ams_id === "string" && row.bound_ams_id.trim() ? row.bound_ams_id.trim() : undefined,
      pricePerKg: Number.isFinite(priceVal) && priceVal > 0 ? priceVal : undefined,
      updatedAt: typeof row.updated_at === "string" ? row.updated_at : undefined,
    });
  }
  return out;
}

export function parseJsonPrintArchive(json: unknown, filename: string, lastModified?: number): {
  spools: ImportedSpoolRecord[];
  runs: ImportedRunRecord[];
} {
  const spools = parseBambuSpoolsJson(json);
  if (spools.length > 0) return { spools, runs: [] };

  const runs: ImportedRunRecord[] = [];
  if (!json || typeof json !== "object") return { spools, runs };
  const record = json as Record<string, unknown>;

  // Bambu Cloud / Bambuddy tasks JSON (`hits[]` or `tasks[]` or top-level array of task objects)
  const taskList = Array.isArray(json)
    ? json
    : Array.isArray(record.hits)
      ? record.hits
      : Array.isArray(record.tasks)
        ? record.tasks
        : Array.isArray(record.prints)
          ? record.prints
          : null;

  if (taskList && taskList.length > 0) {
    for (const raw of taskList) {
      if (!raw || typeof raw !== "object") continue;
      const item = raw as Record<string, unknown>;
      const title = String(item.designTitle ?? item.title ?? item.filename ?? item.name ?? "").trim();
      const weight = Number(item.weight ?? item.filament_grams ?? item.filament_weight_g ?? 0);
      const costSecs = Number(item.costTime ?? item.duration_seconds ?? item.print_time_seconds ?? 0);
      let durationMins = costSecs > 0 ? Math.max(1, Math.round(costSecs / 60)) : Number(item.duration_minutes ?? 0);
      if (typeof item.startTime === "string" && typeof item.endTime === "string") {
        const diff = (Date.parse(item.endTime) - Date.parse(item.startTime)) / 60000;
        if (Number.isFinite(diff) && diff >= 1 && diff < 60 * 24 * 14) durationMins = Math.round(diff);
      }
      if (!title && weight <= 0 && durationMins <= 0) continue;
      const statusRaw = String(item.status ?? item.result ?? "").toLowerCase();
      const status: ImportedRunRecord["status"] = statusRaw === "3" || statusRaw.includes("fail") || statusRaw.includes("cancel")
        ? "failed"
        : "completed";
      const device = friendlyPrinterName(String(item.deviceName ?? item.printer ?? item.device_name ?? item.deviceId ?? "ImportedPrinterBambu_001"));
      const ams = Array.isArray(item.amsDetailMapping) ? item.amsDetailMapping : [];
      const firstAms = (ams[0] && typeof ams[0] === "object" ? ams[0] : undefined) as Record<string, unknown> | undefined;
      const material = normalizeMaterialCode(String(firstAms?.filamentType ?? item.material ?? item.filament_type ?? "PETG"));
      const spec = materialSpecFor(material);
      const color = normalizeHexColor(String(firstAms?.targetColor ?? item.color ?? ""), spec.color);
      runs.push({
        filename: title || filename,
        date: isoDateFromValue(item.startTime ?? item.created_at ?? item.date, lastModified),
        printerName: device,
        durationMinutes: Math.max(1, Math.round(durationMins || 30)),
        grams: Math.max(1, Number((weight || 45).toFixed(1))),
        status,
        filaments: [{ material, color, grams: Math.max(1, Number((weight || 45).toFixed(1))) }],
        parts: [title || filename],
        sourceKind: "bambu-tasks",
      });
    }
    return { spools, runs };
  }

  // OrcaSlicer `plate_N.statistics.json`
  const estSecs = parseDurationSeconds(String(record.estimated_time ?? record.print_time ?? record.prediction ?? ""));
  const totalG = Number(record.total_filament_weight ?? record.filament_used_g ?? record.weight ?? 0);
  if (estSecs > 0 || totalG > 0) {
    const material = normalizeMaterialCode(String(record.filament_type ?? record.material ?? "PLA"));
    const spec = materialSpecFor(material);
    runs.push({
      filename: String(record.plate_name ?? filename).replace(/\.statistics\.json$/i, ""),
      date: isoDateFromValue(record.timestamp ?? record.date, lastModified),
      printerName: friendlyPrinterName(String(record.printer_model ?? "OrcaPrinter_001")),
      durationMinutes: Math.max(1, Math.round(estSecs / 60) || 60),
      grams: Math.max(1, Number((totalG || 50).toFixed(1))),
      status: "estimated",
      filaments: [{ material, color: spec.color, grams: Math.max(1, Number((totalG || 50).toFixed(1))) }],
      parts: [filename.replace(/\.statistics\.json$/i, "")],
      sourceKind: "orca-stats",
    });
  }

  return { spools, runs };
}

function findColumnIndex(headers: string[], patterns: RegExp[]): number {
  const lowered = headers.map(h => h.trim().toLowerCase());
  for (const rx of patterns) {
    const idx = lowered.findIndex(h => rx.test(h));
    if (idx >= 0) return idx;
  }
  return -1;
}

export function parsePrintLogTable(table: Table, sourceFilename: string): ImportedRunRecord[] {
  if (table.rows.length < 2) return [];
  const headers = table.rows[0];
  const fileCol = findColumnIndex(headers, [/^file/i, /print.*name|job.*name|design|title|model|plate/i, /^name$/i]);
  const printerCol = findColumnIndex(headers, [/printer|machine|device|work.?center/i]);
  const matCol = findColumnIndex(headers, [/material|filament.*type|polymer|filament$/i]);
  const gramsCol = findColumnIndex(headers, [/gram|weight|filament.*used|mass/i]);
  const durCol = findColumnIndex(headers, [/duration|print.?time|elapsed|hours|minutes|seconds|cost.?time/i]);
  const dateCol = findColumnIndex(headers, [/date|started|start.?time|created|timestamp|completed/i]);
  const statusCol = findColumnIndex(headers, [/status|result|outcome|state/i]);
  const colorCol = findColumnIndex(headers, [/color|colour|hex/i]);

  if (fileCol < 0 && gramsCol < 0 && durCol < 0) return [];
  const durHeader = durCol >= 0 ? headers[durCol].toLowerCase() : "";

  const runs: ImportedRunRecord[] = [];
  for (let i = 1; i < table.rows.length; i++) {
    const row = table.rows[i];
    const file = (fileCol >= 0 ? row[fileCol] : "")?.trim() || `${sourceFilename}#${i}`;
    const rawGrams = gramsCol >= 0 ? Number((row[gramsCol] ?? "").replace(/[^\d.]/g, "")) : 0;
    const rawDurCell = durCol >= 0 ? (row[durCol] ?? "").trim() : "";
    let durationMinutes = 0;
    if (rawDurCell) {
      if (/^\d+(?:\.\d+)?$/.test(rawDurCell)) {
        const n = Number(rawDurCell);
        if (durHeader.includes("hour") || durHeader.includes("hr")) durationMinutes = Math.round(n * 60);
        else if (durHeader.includes("sec")) durationMinutes = Math.round(n / 60);
        else durationMinutes = Math.round(n);
      } else {
        durationMinutes = Math.round(parseDurationSeconds(rawDurCell) / 60);
      }
    }
    if (rawGrams <= 0 && durationMinutes <= 0) continue;
    const material = normalizeMaterialCode(matCol >= 0 ? row[matCol] : "PETG");
    const spec = materialSpecFor(material);
    const color = normalizeHexColor(colorCol >= 0 ? row[colorCol] : undefined, spec.color);
    const statusText = (statusCol >= 0 ? row[statusCol] : "").toLowerCase();
    const status: ImportedRunRecord["status"] = statusText.includes("fail") || statusText.includes("cancel") || statusText.includes("abort")
      ? "failed"
      : "completed";
    const grams = Math.max(1, Number((rawGrams || Math.round((durationMinutes / 60) * 24)).toFixed(1)));
    const printerName = friendlyPrinterName(printerCol >= 0 ? row[printerCol] : "ImportedPrinter_001");

    runs.push({
      filename: file,
      date: isoDateFromValue(dateCol >= 0 ? row[dateCol] : undefined),
      printerName,
      durationMinutes: Math.max(1, durationMinutes || Math.round((grams / 24) * 60)),
      grams,
      status,
      filaments: [{ material, color, grams }],
      parts: [file.replace(/\.gcode\.3mf$|\.gcode$|\.3mf$/i, "")],
      sourceKind: "csv",
    });
  }
  return runs;
}

export function parsePartMappingTable(table: Table): ParsedPartMappingRow[] {
  if (table.rows.length === 0) return [];
  const first = table.rows[0].map(c => c.toLowerCase());
  const looksLikeHeader = first.some(c => /file|plate|gcode|pattern|part|sku|item|routing|op|setup/i.test(c));
  const headers = looksLikeHeader ? table.rows[0] : ["filename", "part", "operation", "setup_minutes"];
  const startRow = looksLikeHeader ? 1 : 0;

  const fileCol = Math.max(0, findColumnIndex(headers, [/file|plate|gcode|pattern|job/i]));
  const partCol = findColumnIndex(headers, [/part|sku|item|product/i]);
  const resolvedPartCol = partCol >= 0 ? partCol : (fileCol === 0 ? 1 : 0);
  const nameCol = findColumnIndex(headers, [/desc|label|title|part.?name/i]);
  const opCol = findColumnIndex(headers, [/op|routing|step|operation/i]);
  const setupCol = findColumnIndex(headers, [/setup/i]);

  const out: ParsedPartMappingRow[] = [];
  for (let i = startRow; i < table.rows.length; i++) {
    const row = table.rows[i];
    const pattern = (row[fileCol] ?? "").trim();
    const rawPart = (row[resolvedPartCol] ?? "").trim();
    if (!pattern || !rawPart) continue;
    const [splitId, splitName] = rawPart.includes("·")
      ? rawPart.split("·").map(s => s.trim())
      : [rawPart, (nameCol >= 0 ? row[nameCol] : "")?.trim() || rawPart];
    const routingOp = (opCol >= 0 ? row[opCol] : "")?.trim() || "Op 10 · Print (Run)";
    const setupRaw = setupCol >= 0 ? Number((row[setupCol] ?? "").replace(/[^\d.]/g, "")) : 0;
    out.push({
      pattern,
      partId: splitId,
      partName: splitName || splitId,
      routingOp,
      setupMinutes: Number.isFinite(setupRaw) && setupRaw > 0 ? Math.round(setupRaw) : 0,
    });
  }
  return out;
}

export async function parsePartMappingInput(input: FileLike | string): Promise<ParsedPartMappingRow[]> {
  const table = typeof input === "string" ? readTable(input) : await readTableFile(input);
  return parsePartMappingTable(table);
}

async function parseSingleDropFile(file: FileLike): Promise<ParsedDropBatch> {
  const lower = file.name.toLowerCase();
  const warnings: string[] = [];

  if (lower.endsWith(".stl")) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const single = parseStlBytes(bytes, file.name);
    return { singlePreview: single, runs: [], spools: [], warnings };
  }

  if (lower.endsWith(".gcode")) {
    const head = await file.slice(0, Math.min(file.size, 65536)).text();
    const tail = file.size > 65536 ? await file.slice(Math.max(0, file.size - 65536)).text() : "";
    const parsed = parseGcodeMetadata(`${head}\n${tail}`);
    if (parsed.weightGrams <= 0 && parsed.durationSeconds <= 0) {
      throw new Error(`No filament weight or print time found in ${file.name}.`);
    }
    const totalMins = Math.max(1, Math.round(parsed.durationSeconds / 60));
    const spec = materialSpecFor(parsed.material);
    const singlePreview: ParsedSinglePrintFile = {
      kind: "sliced",
      filename: file.name,
      plateCount: 1,
      weightGrams: parsed.weightGrams || 40,
      durationMinutes: totalMins,
      hours: Math.floor(totalMins / 60),
      mins: totalMins % 60,
      parts: [file.name.replace(/\.gcode$/i, "")],
      material: parsed.material,
      color: parsed.color,
      filaments: parsed.filaments,
      printerModel: friendlyPrinterName(parsed.printerModel),
      nozzleMm: parsed.nozzleMm,
      slicer: parsed.slicer,
      suggestedPricePerKg: spec.costPerKgUsd,
      suggestedSpoolGrams: spec.defaultSpoolGrams,
      note: "Exact slicer numbers read offline from .gcode.",
    };
    const run: ImportedRunRecord = {
      filename: file.name,
      date: isoDateFromValue(undefined, file.lastModified),
      printerName: singlePreview.printerModel ?? "ImportedPrinter_001",
      durationMinutes: totalMins,
      grams: singlePreview.weightGrams,
      status: "estimated",
      filaments: singlePreview.filaments.map(f => ({ material: f.material, color: f.color, grams: f.grams })),
      parts: singlePreview.parts,
      sourceKind: "gcode",
    };
    return { singlePreview, runs: [run], spools: [], warnings };
  }

  if (lower.endsWith(".3mf")) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const single = await parse3mfBytes(bytes, file.name);
    const run: ImportedRunRecord = {
      filename: file.name,
      date: isoDateFromValue(single.slicedAt, file.lastModified),
      printerName: single.printerModel ?? "ImportedPrinterBambu_001",
      printerModel: single.printerModel,
      durationMinutes: single.durationMinutes,
      grams: single.weightGrams,
      status: "estimated",
      filaments: single.filaments.map(f => ({
        material: f.material,
        color: f.color,
        grams: f.grams,
        trayInfoIdx: f.trayInfoIdx,
      })),
      parts: single.parts,
      sourceKind: "3mf",
      thumbnailDataUrl: single.thumbnailDataUrl,
    };
    return { singlePreview: single, runs: [run], spools: [], warnings };
  }

  if (lower.endsWith(".json")) {
    const text = await file.text();
    const parsedJson: unknown = JSON.parse(text);
    const { spools, runs } = parseJsonPrintArchive(parsedJson, file.name, file.lastModified);
    if (spools.length === 0 && runs.length === 0) {
      warnings.push(`Skipped ${file.name}: expected spools.json, Bambu tasks JSON, or OrcaSlicer statistics JSON.`);
    }
    return { runs, spools, warnings };
  }

  if (lower.endsWith(".csv") || lower.endsWith(".tsv") || lower.endsWith(".xlsx") || lower.endsWith(".xlsm")) {
    const table = await readTableFile(file);
    const runs = parsePrintLogTable(table, file.name);
    if (runs.length === 0) {
      warnings.push(`No print-history rows found in ${file.name}. If this is a filename-to-part mapping sheet, open Map filenames.`);
    }
    return { runs, spools: [], warnings };
  }

  if (lower.endsWith(".zip")) {
    const bytes = new Uint8Array(await file.arrayBuffer());
    const archive = unzip(bytes);
    const runs: ImportedRunRecord[] = [];
    const spools: ImportedSpoolRecord[] = [];
    let singlePreview: ParsedSinglePrintFile | undefined;
    for (const [entryPath, loader] of archive.entries()) {
      const base = entryPath.split("/").pop() ?? entryPath;
      if (base.startsWith(".") || entryPath.startsWith("__MACOSX/")) continue;
      if (!/\.(3mf|gcode|json|csv|tsv)$/i.test(base)) continue;
      try {
        const innerBytes = await loader();
        const exactBuffer = innerBytes.buffer.slice(
          innerBytes.byteOffset,
          innerBytes.byteOffset + innerBytes.byteLength,
        ) as ArrayBuffer;
        const innerBlob = new Blob([exactBuffer]);
        const synthetic: FileLike = {
          name: base,
          size: innerBytes.byteLength,
          lastModified: file.lastModified,
          arrayBuffer: async () => exactBuffer,
          text: async () => DECODER.decode(innerBytes),
          slice: (s, e) => innerBlob.slice(s, e),
        };
        const sub = await parseSingleDropFile(synthetic);
        if (!singlePreview && sub.singlePreview) singlePreview = sub.singlePreview;
        runs.push(...sub.runs);
        spools.push(...sub.spools);
        warnings.push(...sub.warnings);
      } catch (err) {
        warnings.push(`${base}: ${err instanceof Error ? err.message : "could not read"}`);
      }
    }
    return { singlePreview, runs, spools, warnings };
  }

  warnings.push(`Unsupported file type: ${file.name}`);
  return { runs: [], spools: [], warnings };
}

export async function parseDroppedFiles(files: readonly FileLike[]): Promise<ParsedDropBatch> {
  const runs: ImportedRunRecord[] = [];
  const spools: ImportedSpoolRecord[] = [];
  const warnings: string[] = [];
  let singlePreview: ParsedSinglePrintFile | undefined;

  for (const file of files) {
    try {
      const res = await parseSingleDropFile(file);
      if (!singlePreview && res.singlePreview) singlePreview = res.singlePreview;
      runs.push(...res.runs);
      spools.push(...res.spools);
      warnings.push(...res.warnings);
    } catch (err) {
      warnings.push(`${file.name}: ${err instanceof Error ? err.message : "could not read file"}`);
    }
  }
  return { singlePreview, runs, spools, warnings };
}
