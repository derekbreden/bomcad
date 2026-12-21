import { formatMoney, formatShortDate, todayIsoDate } from "../../../lib/format";
import { tableCsv } from "../../../lib/table/table";
import type { Sheet } from "../../../kept/sheet";
import { declareKind, type KeptWork } from "../../../kept/work";
import {
  IDEA_PRESETS,
  materialSpecFor,
  normalizeMaterialCode,
  type IdeaPreset,
} from "./printMaterials";
import type {
  ParsedDropBatch,
  ParsedPartMappingRow,
  ParsedSinglePrintFile,
} from "./printParsers";

export type EntryDoor = "start" | "file" | "slicer" | "idea";

export interface SingleFileSummary {
  kind: "sliced" | "stl-estimate";
  filename: string;
  plateCount: number;
  weightGrams: number;
  durationMinutes: number;
  parts: string[];
  material: string;
  color: string;
  printerModel?: string;
  nozzleMm?: string;
  dimsMm?: string;
  solidCm3?: number;
  stlFillFactor?: number;
  note: string;
}

export interface SinglePrintInput {
  door: EntryDoor;
  grams: number;
  hours: number;
  mins: number;
  ideaId: IdeaPreset["id"] | null;
  ideaScale: number;
  material: string;
  spoolPrice: number;
  spoolGrams: number;
  color: string;
  isSpecialtyPrice: boolean;
  watts: number;
  electricRate: number;
  qty: number;
  piecesPerPlate: number;
  extraPlates: number;
  includeLabor: boolean;
  designMins: number;
  setupMins: number;
  finishMins: number;
  hourlyWage: number;
  printerPrice: number;
  weeklyHours: number;
  paybackMonths: number;
  extras: number;
  fileSummary?: SingleFileSummary;
}

export interface SinglePrintCalculation {
  qty: number;
  piecesPerPlate: number;
  extraPlates: number;
  plates: number;
  runs: number;
  surplus: number;
  totalGrams: number;
  totalMins: number;
  handsMins: number;
  printerRatePerHr: number;
  plastic: number;
  power: number;
  labor: number;
  printer: number;
  extras: number;
  total: number;
  perPiece: number;
  spoolRemainingGrams: number;
  spoolsNeeded: number;
  spoolPctUsed: number;
}

export interface PrintShopPrinter {
  id: string;
  name: string;
  model: string;
  machineRatePerHr: number;
  setupRatePerHr: number;
}

export interface PrintShopFilament {
  id: string;
  label: string;
  material: string;
  series: string;
  color: string;
  spoolGrams: number;
  usedGrams: number;
  remainPercent: number;
  pricePerKg: number | null;
  productUrl: string;
  vendor: string;
  productName: string;
  rfidTag?: string;
  amsSlot?: string;
}

export interface PrintShopRun {
  id: string;
  filename: string;
  date: string;
  printerId: string;
  durationMinutes: number;
  grams: number;
  filamentId: string;
  status: "completed" | "failed" | "estimated";
  partId: string;
  partName: string;
  routingOp: string;
  setupMinutes: number;
  sourceKind: "3mf" | "gcode" | "csv" | "orca-stats" | "bambu-tasks" | "sample";
}

export interface PrintFilenameMapping {
  pattern: string;
  partId: string;
  partName: string;
  routingOp: string;
  setupMinutes: number;
}

export interface PrintCostWorkspace {
  shopName: string;
  single: SinglePrintInput;
  printers: PrintShopPrinter[];
  filaments: PrintShopFilament[];
  runs: PrintShopRun[];
  mappings: PrintFilenameMapping[];
}

export interface WeeklyStackBucket {
  weekStart: string;
  label: string;
  runs: number;
  totalHours: number;
  totalGrams: number;
  totalSpend: number;
  topFile: string;
  segments: Array<{
    filamentId: string;
    label: string;
    color: string;
    hours: number;
    grams: number;
    spend: number;
  }>;
}

export interface PolymerSpendSummary {
  material: string;
  grams: number;
  totalSpend: number;
  monthlyAvg: number;
  weeklyAvg: number;
  priced: boolean;
}

export interface MappedPartRollup {
  partId: string;
  partName: string;
  routingOp: string;
  printerName: string;
  runCount: number;
  avgRunMinutes: number;
  setupMinutes: number;
  avgGrams: number;
  materialCost: number;
  machineAndSetupCost: number;
  unitCost: number;
  hasUnpricedFilament: boolean;
  sampleFilename: string;
}

function roundCents(value: number): number {
  return Math.round(Math.max(0, value) * 100) / 100;
}

export function sliderRawToScale(raw: number): number {
  const r = Math.max(-100, Math.min(100, Number(raw) || 0));
  return r <= 0 ? 1 + (r / 100) * 0.5 : 1 + (r / 100) * 1.0;
}

export function scaleToSliderRaw(scale: number): number {
  const s = Math.max(0.5, Math.min(2.0, Number(scale) || 1.0));
  return s <= 1 ? Math.round(((s - 1) / 0.5) * 100) : Math.round((s - 1) * 100);
}

export function calculatePrintCost(input: SinglePrintInput): SinglePrintCalculation {
  const grams = Math.max(0, Number(input.grams) || 0);
  const mins = Math.max(0, (Number(input.hours) || 0) * 60 + (Number(input.mins) || 0));
  const spoolPrice = Math.max(0, Number(input.spoolPrice) || 0);
  const spoolGrams = Math.max(1, Number(input.spoolGrams) || 1000);
  const watts = Math.max(0, Number(input.watts) || 0);
  const electricRate = Math.max(0, Number(input.electricRate) || 0);

  const qty = Math.max(1, Math.round(Number(input.qty) || 1));
  const piecesPerPlate = Math.max(1, Math.round(Number(input.piecesPerPlate) || 1));
  const extraPlates = Math.max(0, Math.round(Number(input.extraPlates) || 0));

  const plates = Math.ceil(qty / piecesPerPlate);
  const runs = plates + extraPlates;
  const surplus = plates * piecesPerPlate - qty;
  const totalGrams = runs * grams;
  const totalMins = runs * mins;

  const plastic = roundCents(totalGrams * (spoolPrice / spoolGrams));
  const power = roundCents((totalMins / 60) * (watts / 1000) * electricRate);

  const handsMins = Math.max(0, Number(input.designMins) || 0)
    + Math.max(0, Number(input.setupMins) || 0) * runs
    + Math.max(0, Number(input.finishMins) || 0) * qty;
  const labor = input.includeLabor
    ? roundCents((handsMins / 60) * Math.max(0, Number(input.hourlyWage) || 0))
    : 0;

  const printerPrice = Math.max(0, Number(input.printerPrice) || 0);
  const weeklyHours = Math.max(1, Number(input.weeklyHours) || 20);
  const paybackMonths = Math.max(1, Number(input.paybackMonths) || 24);
  const printerRatePerHr = printerPrice > 0 ? (printerPrice * 12) / (weeklyHours * 52 * paybackMonths) : 0;
  const printer = printerPrice > 0 ? roundCents((totalMins / 60) * printerRatePerHr) : 0;

  const extras = roundCents(Math.max(0, Number(input.extras) || 0));
  const total = roundCents(plastic + power + labor + printer + extras);
  const perPiece = roundCents(total / qty);
  const spoolRemainingGrams = Math.max(0, Math.round(spoolGrams - totalGrams));
  const spoolsNeeded = totalGrams > 0 ? Math.ceil(totalGrams / spoolGrams) : 0;
  const spoolPctUsed = Math.min(100, Math.round((totalGrams / spoolGrams) * 100));

  return {
    qty,
    piecesPerPlate,
    extraPlates,
    plates,
    runs,
    surplus,
    totalGrams: Number(totalGrams.toFixed(1)),
    totalMins: Math.round(totalMins),
    handsMins: Math.round(handsMins),
    printerRatePerHr,
    plastic,
    power,
    labor,
    printer,
    extras,
    total,
    perPiece,
    spoolRemainingGrams,
    spoolsNeeded,
    spoolPctUsed,
  };
}

export function resolveDoorMaterial(
  single: SinglePrintInput,
  nextDoor: EntryDoor,
): Partial<SinglePrintInput> {
  if (nextDoor !== "file" && single.isSpecialtyPrice) {
    const pla = materialSpecFor("PLA");
    return {
      material: pla.code,
      spoolPrice: pla.costPerKgUsd,
      spoolGrams: pla.defaultSpoolGrams,
      color: pla.color,
      isSpecialtyPrice: false,
    };
  }
  if (nextDoor === "file" && single.fileSummary && single.fileSummary.kind === "sliced") {
    const spec = materialSpecFor(single.fileSummary.material);
    return {
      material: spec.code,
      spoolPrice: spec.costPerKgUsd,
      spoolGrams: spec.defaultSpoolGrams,
      color: single.fileSummary.color || spec.color,
      isSpecialtyPrice: !spec.primarySwatch,
    };
  }
  return {};
}

export function formatDurationMinutes(totalMins: number): string {
  const rounded = Math.max(0, Math.round(totalMins));
  const h = Math.floor(rounded / 60);
  const m = rounded % 60;
  if (h === 0) return `${m}m`;
  if (m === 0) return `${h}h`;
  return `${h}h ${m}m`;
}

export function starterSinglePrint(): SinglePrintInput {
  const pla = materialSpecFor("PLA");
  return {
    door: "start",
    grams: 0,
    hours: 0,
    mins: 0,
    ideaId: null,
    ideaScale: 1,
    material: pla.code,
    spoolPrice: pla.costPerKgUsd,
    spoolGrams: pla.defaultSpoolGrams,
    color: pla.color,
    isSpecialtyPrice: false,
    watts: 100,
    electricRate: 0.15,
    qty: 1,
    piecesPerPlate: 1,
    extraPlates: 0,
    includeLabor: false,
    designMins: 0,
    setupMins: 10,
    finishMins: 5,
    hourlyWage: 18,
    printerPrice: 0,
    weeklyHours: 20,
    paybackMonths: 24,
    extras: 0,
  };
}

export function blankPrintCostWorkspace(): PrintCostWorkspace {
  return {
    shopName: "My Print Shop",
    single: starterSinglePrint(),
    printers: [],
    filaments: [],
    runs: [],
    mappings: [],
  };
}

export function singleHasInput(single: SinglePrintInput): boolean {
  return single.grams > 0 || single.hours > 0 || single.mins > 0;
}

export function singleSummaryFromParsed(parsed: ParsedSinglePrintFile): SingleFileSummary {
  return {
    kind: parsed.kind,
    filename: parsed.filename,
    plateCount: parsed.plateCount,
    weightGrams: parsed.weightGrams,
    durationMinutes: parsed.durationMinutes,
    parts: parsed.parts,
    material: parsed.material,
    color: parsed.color,
    printerModel: parsed.printerModel,
    nozzleMm: parsed.nozzleMm,
    dimsMm: parsed.dimsMm,
    solidCm3: parsed.solidCm3,
    stlFillFactor: parsed.kind === "stl-estimate" ? 0.35 : undefined,
    note: parsed.note,
  };
}

function matchFilenameRule(filename: string, mappings: readonly PrintFilenameMapping[]): PrintFilenameMapping | undefined {
  const lower = filename.toLowerCase();
  const base = lower.replace(/\.gcode\.3mf$|\.gcode$|\.3mf$/i, "");
  return mappings.find(m => {
    const p = m.pattern.trim().toLowerCase();
    if (!p) return false;
    const pBase = p.replace(/\.gcode\.3mf$|\.gcode$|\.3mf$/i, "");
    return lower === p || base === pBase || lower.includes(p) || base.includes(pBase);
  });
}

export function mergeDropBatch(
  workspace: PrintCostWorkspace,
  batch: ParsedDropBatch,
): PrintCostWorkspace {
  const printers = workspace.printers.map(p => ({ ...p }));
  const filaments = workspace.filaments.map(f => ({ ...f }));
  const runs = workspace.runs.map(r => ({ ...r }));
  const mappings = workspace.mappings.map(m => ({ ...m }));

  const ensurePrinter = (nameRaw: string, modelRaw?: string): string => {
    const cleanName = nameRaw.trim() || "ImportedPrinter_001";
    const found = printers.find(p => p.name.toLowerCase() === cleanName.toLowerCase());
    if (found) return found.id;
    const id = `WC-3DP-${String(printers.length + 1).padStart(2, "0")}`;
    printers.push({
      id,
      name: cleanName,
      model: modelRaw?.trim() || cleanName,
      machineRatePerHr: 0.65,
      setupRatePerHr: 25,
    });
    return id;
  };

  const ensureFilament = (specInput: {
    material: string;
    color: string;
    series?: string;
    brand?: string;
    spoolGrams?: number;
    remainPercent?: number;
    pricePerKg?: number | null;
    rfidTag?: string;
    amsSlot?: string;
  }): PrintShopFilament => {
    const mat = normalizeMaterialCode(specInput.material);
    const col = specInput.color.toUpperCase();
    const existing = filaments.find(f =>
      (specInput.rfidTag && f.rfidTag && f.rfidTag === specInput.rfidTag)
      || (f.material === mat && f.color.toUpperCase() === col
        && (!specInput.series || f.series.toLowerCase() === specInput.series.toLowerCase())),
    );
    if (existing) {
      if (specInput.pricePerKg && existing.pricePerKg === null) existing.pricePerKg = specInput.pricePerKg;
      if (specInput.remainPercent !== undefined) existing.remainPercent = specInput.remainPercent;
      if (specInput.rfidTag && !existing.rfidTag) existing.rfidTag = specInput.rfidTag;
      if (specInput.amsSlot && !existing.amsSlot) existing.amsSlot = specInput.amsSlot;
      return existing;
    }
    const idx = filaments.length + 1;
    const id = `FIL-${String(idx).padStart(3, "0")}`;
    const created: PrintShopFilament = {
      id,
      label: `${mat} #${idx}`,
      material: mat,
      series: specInput.series?.trim() || `Auto tag · ${mat}`,
      color: col,
      spoolGrams: specInput.spoolGrams || materialSpecFor(mat).defaultSpoolGrams,
      usedGrams: 0,
      remainPercent: specInput.remainPercent ?? 70,
      pricePerKg: specInput.pricePerKg ?? null,
      productUrl: "",
      vendor: specInput.brand?.trim() || "",
      productName: "",
      rfidTag: specInput.rfidTag,
      amsSlot: specInput.amsSlot,
    };
    filaments.push(created);
    return created;
  };

  for (const sp of batch.spools) {
    const record = ensureFilament({
      material: sp.material,
      color: sp.color,
      series: sp.series,
      brand: sp.brand,
      spoolGrams: sp.initialGrams,
      remainPercent: sp.remainPercent,
      pricePerKg: sp.pricePerKg ?? null,
      rfidTag: sp.rfidTag,
      amsSlot: sp.amsSlot,
    });
    const consumed = Math.max(0, Math.round(sp.initialGrams - sp.remainingGrams));
    if (consumed > record.usedGrams) record.usedGrams = consumed;
  }

  for (const incoming of batch.runs) {
    const printerId = ensurePrinter(incoming.printerName, incoming.printerModel);
    const primaryFil = incoming.filaments[0] ?? {
      material: "PETG",
      color: materialSpecFor("PETG").color,
      grams: incoming.grams,
    };
    const filRecord = ensureFilament({
      material: primaryFil.material,
      color: primaryFil.color,
      series: primaryFil.series ?? (primaryFil.trayInfoIdx ? `${primaryFil.material} (${primaryFil.trayInfoIdx})` : undefined),
    });
    for (const seg of incoming.filaments) {
      const segRec = ensureFilament({ material: seg.material, color: seg.color, series: seg.series });
      segRec.usedGrams = Math.round(segRec.usedGrams + seg.grams);
    }
    const matched = matchFilenameRule(incoming.filename, mappings);
    const runId = `RUN-${String(runs.length + 1).padStart(3, "0")}`;
    runs.unshift({
      id: runId,
      filename: incoming.filename,
      date: incoming.date,
      printerId,
      durationMinutes: incoming.durationMinutes,
      grams: Number(incoming.grams.toFixed(1)),
      filamentId: filRecord.id,
      status: incoming.status,
      partId: matched?.partId ?? "",
      partName: matched?.partName ?? "",
      routingOp: matched?.routingOp ?? "",
      setupMinutes: matched?.setupMinutes ?? 0,
      sourceKind: incoming.sourceKind,
    });
  }

  // If the drop contained only spools.json with zero runs, synthesize a starter printer so the fleet views stay coherent.
  if (printers.length === 0 && filaments.length > 0) {
    ensurePrinter("ImportedPrinterBambu_001", "Bambu Lab");
  }

  return {
    ...workspace,
    printers,
    filaments,
    runs,
    mappings,
  };
}

export function applyFilenameMappings(
  workspace: PrintCostWorkspace,
  rows: readonly ParsedPartMappingRow[],
): { workspace: PrintCostWorkspace; matchedCount: number } {
  const merged = [...workspace.mappings];
  for (const row of rows) {
    const idx = merged.findIndex(m => m.pattern.toLowerCase() === row.pattern.toLowerCase());
    if (idx >= 0) merged[idx] = { ...row };
    else merged.push({ ...row });
  }
  let matchedCount = 0;
  const runs = workspace.runs.map(run => {
    const hit = matchFilenameRule(run.filename, merged);
    if (!hit) return run;
    matchedCount++;
    return {
      ...run,
      partId: hit.partId,
      partName: hit.partName,
      routingOp: hit.routingOp,
      setupMinutes: hit.setupMinutes,
    };
  });
  return {
    workspace: { ...workspace, mappings: merged, runs },
    matchedCount,
  };
}

function mondayOfIsoDate(iso: string): Date {
  const parsed = new Date(`${iso}T12:00:00Z`);
  const safe = Number.isFinite(parsed.getTime()) ? parsed : new Date();
  const day = safe.getUTCDay();
  const diff = (day + 6) % 7;
  safe.setUTCDate(safe.getUTCDate() - diff);
  return safe;
}

function shortMonthDay(date: Date): string {
  const months = ["Jan", "Feb", "Mar", "Apr", "May", "Jun", "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"];
  return `${months[date.getUTCMonth()]} ${date.getUTCDate()}`;
}

export function buildWeeklySeries(
  workspace: PrintCostWorkspace,
  printerIdFilter?: string,
): WeeklyStackBucket[] {
  const filtered = printerIdFilter
    ? workspace.runs.filter(r => r.printerId === printerIdFilter)
    : workspace.runs;

  const latestIso = filtered.reduce((best, r) => (r.date > best ? r.date : best), "");
  const anchorMonday = mondayOfIsoDate(latestIso || todayIsoDate());
  const weeks: WeeklyStackBucket[] = [];
  const byWeek = new Map<string, WeeklyStackBucket>();
  const topFileWeight = new Map<string, { file: string; mins: number }>();

  for (let i = 11; i >= 0; i--) {
    const d = new Date(anchorMonday.getTime());
    d.setUTCDate(d.getUTCDate() - i * 7);
    const key = d.toISOString().slice(0, 10);
    const bucket: WeeklyStackBucket = {
      weekStart: key,
      label: shortMonthDay(d),
      runs: 0,
      totalHours: 0,
      totalGrams: 0,
      totalSpend: 0,
      topFile: "",
      segments: [],
    };
    weeks.push(bucket);
    byWeek.set(key, bucket);
  }

  const filMap = new Map(workspace.filaments.map(f => [f.id, f]));
  for (const run of filtered) {
    const wkKey = mondayOfIsoDate(run.date).toISOString().slice(0, 10);
    const bucket = byWeek.get(wkKey);
    if (!bucket) continue;
    const fil = filMap.get(run.filamentId);
    const hrs = run.durationMinutes / 60;
    const spend = fil?.pricePerKg ? (run.grams / 1000) * fil.pricePerKg : 0;

    bucket.runs += 1;
    bucket.totalHours = Number((bucket.totalHours + hrs).toFixed(2));
    bucket.totalGrams = Number((bucket.totalGrams + run.grams).toFixed(1));
    bucket.totalSpend = Number((bucket.totalSpend + spend).toFixed(2));

    const prevTop = topFileWeight.get(wkKey);
    if (!prevTop || run.durationMinutes > prevTop.mins) {
      topFileWeight.set(wkKey, { file: run.filename, mins: run.durationMinutes });
      bucket.topFile = run.filename;
    }

    const segId = fil?.id ?? "UNLINKED";
    let seg = bucket.segments.find(s => s.filamentId === segId);
    if (!seg) {
      seg = {
        filamentId: segId,
        label: fil?.label ?? "Filament",
        color: fil?.color ?? "#095D56",
        hours: 0,
        grams: 0,
        spend: 0,
      };
      bucket.segments.push(seg);
    }
    seg.hours = Number((seg.hours + hrs).toFixed(2));
    seg.grams = Number((seg.grams + run.grams).toFixed(1));
    seg.spend = Number((seg.spend + spend).toFixed(2));
  }

  // Keep consistent filament stack ordering matching workspace.filaments order.
  const order = new Map(workspace.filaments.map((f, i) => [f.id, i]));
  for (const wk of weeks) {
    wk.segments.sort((a, b) => (order.get(a.filamentId) ?? 99) - (order.get(b.filamentId) ?? 99));
  }
  return weeks;
}

export function summarizePolymerSpend(workspace: PrintCostWorkspace): PolymerSpendSummary[] {
  const map = new Map<string, { grams: number; spend: number; priced: boolean }>();
  const filById = new Map(workspace.filaments.map(f => [f.id, f]));
  for (const run of workspace.runs) {
    const fil = filById.get(run.filamentId);
    const mat = fil?.material ?? "PLA";
    const cur = map.get(mat) ?? { grams: 0, spend: 0, priced: false };
    cur.grams += run.grams;
    if (fil?.pricePerKg && fil.pricePerKg > 0) {
      cur.spend += (run.grams / 1000) * fil.pricePerKg;
      cur.priced = true;
    }
    map.set(mat, cur);
  }
  return Array.from(map.entries())
    .map(([material, entry]) => ({
      material,
      grams: Math.round(entry.grams),
      totalSpend: roundCents(entry.spend),
      monthlyAvg: roundCents(entry.spend / 3),
      weeklyAvg: roundCents(entry.spend / 12),
      priced: entry.priced,
    }))
    .sort((a, b) => b.grams - a.grams);
}

export function buildMappedPartRollups(workspace: PrintCostWorkspace): MappedPartRollup[] {
  const filById = new Map(workspace.filaments.map(f => [f.id, f]));
  const printerById = new Map(workspace.printers.map(p => [p.id, p]));
  const groups = new Map<string, {
    partId: string;
    partName: string;
    routingOp: string;
    printerName: string;
    runCount: number;
    totalRunMins: number;
    setupMinutes: number;
    totalGrams: number;
    totalMatCost: number;
    totalMachCost: number;
    hasUnpriced: boolean;
    sampleFilename: string;
  }>();

  for (const run of workspace.runs) {
    if (!run.partId.trim()) continue;
    const key = `${run.partId.toUpperCase()}::${run.routingOp || "Op 10 · Print (Run)"}`;
    const fil = filById.get(run.filamentId);
    const printer = printerById.get(run.printerId);
    const rate = fil?.pricePerKg ?? materialSpecFor(fil?.material).costPerKgUsd;
    const matCost = (run.grams / 1000) * rate;
    const machCost = (run.durationMinutes / 60) * (printer?.machineRatePerHr ?? 0.65)
      + (run.setupMinutes / 60) * (printer?.setupRatePerHr ?? 25);

    const existing = groups.get(key);
    if (existing) {
      existing.runCount += 1;
      existing.totalRunMins += run.durationMinutes;
      existing.totalGrams += run.grams;
      existing.totalMatCost += matCost;
      existing.totalMachCost += machCost;
      if (fil?.pricePerKg === null) existing.hasUnpriced = true;
    } else {
      groups.set(key, {
        partId: run.partId,
        partName: run.partName || run.partId,
        routingOp: run.routingOp || "Op 10 · Print (Run)",
        printerName: printer?.name ?? "ImportedPrinter_001",
        runCount: 1,
        totalRunMins: run.durationMinutes,
        setupMinutes: run.setupMinutes,
        totalGrams: run.grams,
        totalMatCost: matCost,
        totalMachCost: machCost,
        hasUnpriced: fil?.pricePerKg === null,
        sampleFilename: run.filename,
      });
    }
  }

  return Array.from(groups.values()).map(g => {
    const materialCost = roundCents(g.totalMatCost / g.runCount);
    const machineAndSetupCost = roundCents(g.totalMachCost / g.runCount);
    return {
      partId: g.partId,
      partName: g.partName,
      routingOp: g.routingOp,
      printerName: g.printerName,
      runCount: g.runCount,
      avgRunMinutes: Math.round(g.totalRunMins / g.runCount),
      setupMinutes: g.setupMinutes,
      avgGrams: Number((g.totalGrams / g.runCount).toFixed(1)),
      materialCost,
      machineAndSetupCost,
      unitCost: roundCents(materialCost + machineAndSetupCost),
      hasUnpricedFilament: g.hasUnpriced,
      sampleFilename: g.sampleFilename,
    };
  });
}

export function buildSampleBambuFleetDrop(): PrintCostWorkspace {
  const anchor = mondayOfIsoDate(todayIsoDate());
  const dateOffset = (weeksAgo: number, dayOffset: number): string => {
    const d = new Date(anchor.getTime());
    d.setUTCDate(d.getUTCDate() - weeksAgo * 7 + dayOffset);
    return d.toISOString().slice(0, 10);
  };

  const printers: PrintShopPrinter[] = [
    {
      id: "WC-3DP-01",
      name: "ImportedPrinterBambuH2C_001",
      model: "Bambu Lab H2C",
      machineRatePerHr: 0.65,
      setupRatePerHr: 25,
    },
  ];

  const filaments: PrintShopFilament[] = [
    {
      id: "FIL-001",
      label: "PETG #1",
      material: "PETG",
      series: "Auto tag · PETG Black",
      color: "#334155",
      spoolGrams: 3000,
      usedGrams: 5412,
      remainPercent: 38,
      pricePerKg: null,
      productUrl: "",
      vendor: "",
      productName: "",
      amsSlot: "Ext L",
    },
    {
      id: "FIL-002",
      label: "PETG Clear #2",
      material: "PETG",
      series: "PETG Translucent (GFG01)",
      color: "#095D56",
      spoolGrams: 1000,
      usedGrams: 2745,
      remainPercent: 73,
      pricePerKg: null,
      productUrl: "",
      vendor: "",
      productName: "",
      amsSlot: "AMS A3",
    },
    {
      id: "FIL-003",
      label: "PLA Matte #3",
      material: "PLA",
      series: "PLA Matte · RFID synced",
      color: "#94A3B8",
      spoolGrams: 1000,
      usedGrams: 1715,
      remainPercent: 14,
      pricePerKg: null,
      productUrl: "",
      vendor: "",
      productName: "",
      rfidTag: "AMS-RFID-01",
      amsSlot: "AMS A1",
    },
  ];

  const seedRuns: Array<[number, number, string, number, number, string, "completed" | "failed"]> = [
    [0, 5, "foam-shell-mark2.gcode.3mf", 1194, 1218, "FIL-001", "completed"],
    [0, 3, "lid-top-mark2.gcode.3mf", 252, 310, "FIL-002", "completed"],
    [0, 1, "bracket-set-12.gcode.3mf", 180, 210, "FIL-003", "completed"],
    [1, 4, "planter-batch-8.gcode.3mf", 516, 622, "FIL-001", "completed"],
    [1, 2, "reservoir-clear.gcode.3mf", 408, 495, "FIL-002", "completed"],
    [1, 0, "bracket-set-12.gcode.3mf", 168, 195, "FIL-003", "completed"],
    [2, 5, "foam-shell-mark2.gcode.3mf", 888, 1090, "FIL-001", "completed"],
    [2, 3, "lid-top-mark2.gcode.3mf", 234, 285, "FIL-002", "completed"],
    [2, 1, "cable-clip-24.gcode.3mf", 120, 150, "FIL-003", "completed"],
    [3, 4, "enclosure-front-top.gcode.3mf", 432, 530, "FIL-001", "completed"],
    [3, 2, "reservoir-clear.gcode.3mf", 288, 350, "FIL-002", "completed"],
    [3, 0, "cable-clip-24.gcode.3mf", 96, 115, "FIL-003", "completed"],
    [4, 4, "planter-batch-8.gcode.3mf", 516, 622, "FIL-001", "completed"],
    [4, 2, "lid-top-mark2.gcode.3mf", 144, 180, "FIL-002", "failed"],
    [4, 1, "bracket-set-12.gcode.3mf", 204, 255, "FIL-003", "completed"],
    [5, 5, "foam-shell-draft.gcode.3mf", 684, 840, "FIL-001", "completed"],
    [5, 2, "reservoir-clear.gcode.3mf", 312, 380, "FIL-002", "completed"],
    [5, 0, "cable-clip-24.gcode.3mf", 126, 160, "FIL-003", "completed"],
    [6, 3, "pump-collar-v4.gcode.3mf", 288, 345, "FIL-001", "completed"],
    [6, 1, "lid-top-mark2.gcode.3mf", 84, 105, "FIL-002", "completed"],
    [7, 4, "enclosure-front-top.gcode.3mf", 330, 410, "FIL-001", "completed"],
    [7, 2, "reservoir-clear.gcode.3mf", 216, 265, "FIL-002", "completed"],
    [7, 0, "bracket-set-12.gcode.3mf", 168, 205, "FIL-003", "completed"],
    [8, 5, "enclosure-front-top.gcode.3mf", 552, 690, "FIL-001", "completed"],
    [8, 2, "reservoir-clear.gcode.3mf", 270, 330, "FIL-002", "completed"],
    [8, 0, "cable-clip-24.gcode.3mf", 114, 145, "FIL-003", "completed"],
    [9, 3, "planter-batch-8.gcode.3mf", 228, 270, "FIL-001", "completed"],
    [9, 1, "bracket-set-12.gcode.3mf", 186, 230, "FIL-003", "completed"],
    [10, 4, "pump-collar-v4.gcode.3mf", 384, 460, "FIL-001", "completed"],
    [10, 2, "lid-top-mark2.gcode.3mf", 180, 210, "FIL-002", "completed"],
    [10, 0, "cable-clip-24.gcode.3mf", 132, 165, "FIL-003", "completed"],
    [11, 3, "pump-collar-v4.gcode.3mf", 252, 310, "FIL-001", "completed"],
    [11, 1, "reservoir-clear.gcode.3mf", 126, 155, "FIL-002", "completed"],
  ];

  const runs: PrintShopRun[] = seedRuns.map((row, idx) => ({
    id: `RUN-${String(seedRuns.length - idx).padStart(3, "0")}`,
    filename: row[2],
    date: dateOffset(row[0], row[1]),
    printerId: "WC-3DP-01",
    durationMinutes: row[3],
    grams: row[4],
    filamentId: row[5],
    status: row[6],
    partId: "",
    partName: "",
    routingOp: "",
    setupMinutes: 0,
    sourceKind: "sample",
  }));

  // Recompute filament used grams directly from runs so KPIs and charts agree to the gram.
  for (const f of filaments) {
    f.usedGrams = Math.round(runs.filter(r => r.filamentId === f.id).reduce((s, r) => s + r.grams, 0));
  }

  return {
    shopName: "My Print Shop",
    single: starterSinglePrint(),
    printers,
    filaments,
    runs,
    mappings: [],
  };
}

export const SAMPLE_MAPPING_ROWS: readonly ParsedPartMappingRow[] = [
  { pattern: "foam-shell-mark2.gcode.3mf", partId: "HSM-0018", partName: "Insulation shell", routingOp: "Op 10 · Print (Run)", setupMinutes: 15 },
  { pattern: "lid-top-mark2.gcode.3mf", partId: "HSM-0020", partName: "Equipment lid", routingOp: "Op 10 · Print (Run)", setupMinutes: 10 },
  { pattern: "planter-batch-8.gcode.3mf", partId: "SKU-PLN-8", partName: "Planter 8-pack", routingOp: "Op 10 · Print + Prep", setupMinutes: 15 },
  { pattern: "bracket-set-12.gcode.3mf", partId: "SKU-BRK-12", partName: "Wall bracket set", routingOp: "Op 10 · Print (Run)", setupMinutes: 10 },
  { pattern: "reservoir-clear.gcode.3mf", partId: "HSM-0009", partName: "Clear reservoir", routingOp: "Op 10 · Print + Prep", setupMinutes: 20 },
  { pattern: "enclosure-front-top.gcode.3mf", partId: "HSM-0001", partName: "Front enclosure shell", routingOp: "Op 10 · Print (Run)", setupMinutes: 15 },
  { pattern: "pump-collar-v4.gcode.3mf", partId: "HSM-0014", partName: "Pump bulkhead collar", routingOp: "Op 10 · Print (Run)", setupMinutes: 10 },
  { pattern: "cable-clip-24.gcode.3mf", partId: "SKU-CLP-24", partName: "Cable clip tray", routingOp: "Op 10 · Print (Run)", setupMinutes: 5 },
];

/** Builds a valid stored ZIP `.gcode.3mf` in memory so the sample file runs through the real 3MF parser. */
export function buildSample3mfFile(): { name: string; bytes: Uint8Array<ArrayBuffer> } {
  const xml = `<?xml version="1.0" encoding="UTF-8"?>
<config>
  <header>
    <header_item key="X-BBL-Client-Type" value="BambuStudio"/>
    <header_item key="X-BBL-Client-Version" value="02.05.03.61"/>
  </header>
  <plate>
    <metadata key="index" value="1"/>
    <metadata key="prediction" value="4920"/>
    <metadata key="weight" value="39.32"/>
    <metadata key="nozzle_diameters" value="0.4"/>
    <metadata key="printer_model_id" value="O1C"/>
    <object name="elbow-cradle-three-dot" skipped="false"/>
    <object name="funnel-frame-receiver" skipped="false"/>
    <filament id="1" tray_info_idx="GFG99" type="PET-CF" color="#1F2428" used_m="12.64" used_g="39.32"/>
  </plate>
</config>`;
  const enc = new TextEncoder();
  const entryName = enc.encode("Metadata/slice_info.config");
  const payload = enc.encode(xml);
  const localLen = 30 + entryName.length;
  const cdLen = 46 + entryName.length;
  const totalLen = localLen + payload.length + cdLen + 22;
  const buf = new ArrayBuffer(totalLen);
  const out = new Uint8Array(buf);
  const view = new DataView(buf);

  // Local file header (stored method 0)
  view.setUint32(0, 0x04034b50, true);
  view.setUint16(4, 20, true);
  view.setUint16(8, 0, true);
  view.setUint32(18, payload.length, true);
  view.setUint32(22, payload.length, true);
  view.setUint16(26, entryName.length, true);
  out.set(entryName, 30);
  out.set(payload, localLen);

  // Central directory header
  const cdOff = localLen + payload.length;
  view.setUint32(cdOff, 0x02014b50, true);
  view.setUint16(cdOff + 4, 20, true);
  view.setUint16(cdOff + 6, 20, true);
  view.setUint16(cdOff + 10, 0, true);
  view.setUint32(cdOff + 20, payload.length, true);
  view.setUint32(cdOff + 24, payload.length, true);
  view.setUint16(cdOff + 28, entryName.length, true);
  view.setUint32(cdOff + 42, 0, true);
  out.set(entryName, cdOff + 46);

  // End of central directory
  const eocdOff = cdOff + cdLen;
  view.setUint32(eocdOff, 0x06054b50, true);
  view.setUint16(eocdOff + 8, 1, true);
  view.setUint16(eocdOff + 10, 1, true);
  view.setUint32(eocdOff + 12, cdLen, true);
  view.setUint32(eocdOff + 16, cdOff, true);

  return { name: "elbow-cradle-three-dot-mark2.gcode.3mf", bytes: out };
}

export function formatCostBreakdownText(single: SinglePrintInput, calc: SinglePrintCalculation): string {
  const lines = [
    `3D Print Cost Breakdown (${single.material})`,
    `Total: ${formatMoney(calc.total)}${calc.qty > 1 ? ` (${formatMoney(calc.perPiece)}/ea for ${calc.qty} pcs across ${calc.runs} plates)` : ""}`,
    `  Filament: ${formatMoney(calc.plastic)} (${calc.totalGrams} g @ ${formatMoney(single.spoolPrice)}/${single.spoolGrams >= 1000 ? `${single.spoolGrams / 1000} kg` : `${single.spoolGrams} g`})`,
    `  Electricity: ${formatMoney(calc.power)} (${formatDurationMinutes(calc.totalMins)} @ ${single.watts} W, $${single.electricRate.toFixed(2)}/kWh)`,
  ];
  if (calc.labor > 0) lines.push(`  Hands-on labor: ${formatMoney(calc.labor)} (${formatDurationMinutes(calc.handsMins)} @ ${formatMoney(single.hourlyWage)}/h)`);
  if (calc.printer > 0) lines.push(`  Printer payback: ${formatMoney(calc.printer)} (${formatMoney(calc.printerRatePerHr)}/h)`);
  if (calc.extras > 0) lines.push(`  Hardware & extras: ${formatMoney(calc.extras)}`);
  return lines.join("\n");
}

export function printRunsCsv(workspace: PrintCostWorkspace): string {
  const filById = new Map(workspace.filaments.map(f => [f.id, f]));
  const printerById = new Map(workspace.printers.map(p => [p.id, p]));
  return tableCsv([
    ["Run ID", "Date", "Filename", "Printer", "Duration (min)", "Filament", "Material", "Grams", "Filament Cost", "Part ID", "Part Name", "Routing Operation", "Setup (min)", "Status"],
    ...workspace.runs.map(r => {
      const fil = filById.get(r.filamentId);
      const printer = printerById.get(r.printerId);
      const cost = fil?.pricePerKg ? ((r.grams / 1000) * fil.pricePerKg).toFixed(2) : "";
      return [
        r.id,
        r.date,
        r.filename,
        printer?.name ?? r.printerId,
        String(r.durationMinutes),
        fil?.label ?? r.filamentId,
        fil?.material ?? "",
        String(r.grams),
        cost,
        r.partId,
        r.partName,
        r.routingOp,
        String(r.setupMinutes),
        r.status,
      ];
    }),
  ]);
}

export function mappingTemplateCsv(workspace: PrintCostWorkspace): string {
  const uniqueFiles = Array.from(new Set(workspace.runs.map(r => r.filename)));
  const existing = new Map(workspace.mappings.map(m => [m.pattern.toLowerCase(), m]));
  return tableCsv([
    ["filename", "part_id", "part_name", "routing_op", "setup_minutes"],
    ...uniqueFiles.map(file => {
      const hit = existing.get(file.toLowerCase());
      return [
        file,
        hit?.partId ?? "",
        hit?.partName ?? "",
        hit?.routingOp ?? "Op 10 · Print (Run)",
        String(hit?.setupMinutes ?? 10),
      ];
    }),
  ]);
}

export function printShopSheet(work: KeptWork<PrintCostWorkspace>): Sheet {
  const ws = work.draft;
  const calc = calculatePrintCost(ws.single);
  const totalHrs = ws.runs.reduce((s, r) => s + r.durationMinutes, 0) / 60;
  const totalKg = ws.runs.reduce((s, r) => s + r.grams, 0) / 1000;
  const polymers = summarizePolymerSpend(ws);
  const parts = buildMappedPartRollups(ws);

  const figures: Sheet["figures"] = ws.runs.length > 0
    ? [
        { label: "Total print hours", value: `${totalHrs.toFixed(1)} hrs`, strong: true },
        { label: "Logged runs", value: String(ws.runs.length) },
        { label: "Filament consumed", value: `${totalKg.toFixed(2)} kg` },
        { label: "Mapped parts", value: String(parts.length) },
      ]
    : [
        { label: "Print cost", value: formatMoney(calc.total), strong: true },
        { label: "Filament", value: `${calc.totalGrams} g ${ws.single.material}` },
        { label: "Print time", value: formatDurationMinutes(calc.totalMins) },
        { label: "Electricity", value: formatMoney(calc.power) },
      ];

  const tables: NonNullable<Sheet["tables"]> = [];
  if (polymers.length > 0) {
    tables.push({
      heading: "Material usage & spend",
      columns: ["Material", "Weight", "Monthly spend", "Weekly avg"],
      numeric: [1, 2, 3],
      rows: polymers.map(p => [
        p.material,
        `${(p.grams / 1000).toFixed(2)} kg`,
        p.priced ? formatMoney(p.monthlyAvg) : "Unpriced",
        p.priced ? formatMoney(p.weeklyAvg) : "—",
      ]),
    });
  }
  if (parts.length > 0) {
    tables.push({
      heading: "Mapped parts & routings",
      columns: ["Part", "Operation", "Avg run", "Unit cost"],
      numeric: [2, 3],
      rows: parts.map(p => [
        `${p.partId} · ${p.partName}`,
        p.routingOp,
        formatDurationMinutes(p.avgRunMinutes),
        formatMoney(p.unitCost),
      ]),
    });
  }

  return {
    heading: ["3D Print Cost", work.id, formatShortDate(work.updatedAt.slice(0, 10), true)].join(" · "),
    title: printCostShops.title(ws),
    lines: ws.printers.length > 0
      ? ws.printers.map(p => `${p.name} (${p.model})`)
      : [ws.single.fileSummary?.filename || `${ws.single.material} single print`],
    figures,
    tables,
  };
}

function asObject(value: unknown): Record<string, unknown> | undefined {
  return value !== null && typeof value === "object" && !Array.isArray(value)
    ? value as Record<string, unknown>
    : undefined;
}

export const printCostShops = declareKind<PrintCostWorkspace>({
  name: "print-cost-shop",
  noun: "3D print ledger",
  prefix: "PRT",
  page: "3d-printing-cost-calculator/",
  arena: "shop",
  title(ws) {
    if (ws.runs.length > 0) {
      const printer = ws.printers[0]?.name ?? ws.shopName;
      return `${printer} (${ws.runs.length} prints)`;
    }
    if (ws.single.fileSummary?.filename) return ws.single.fileSummary.filename;
    if (ws.single.ideaId) {
      const idea = IDEA_PRESETS.find(p => p.id === ws.single.ideaId);
      if (idea) return `${idea.name} (${ws.single.material})`;
    }
    if (singleHasInput(ws.single)) return `${ws.single.grams} g ${ws.single.material} print`;
    return ws.shopName || "3D print cost";
  },
  fields(value) {
    const raw = asObject(value);
    if (!raw) return undefined;
    const base = blankPrintCostWorkspace();
    const sRaw = asObject(raw.single);
    const single: SinglePrintInput = {
      ...base.single,
      ...(sRaw ? {
        door: sRaw.door === "file" || sRaw.door === "slicer" || sRaw.door === "idea" ? sRaw.door : "start",
        grams: Number(sRaw.grams) >= 0 ? Number(sRaw.grams) : 0,
        hours: Number(sRaw.hours) >= 0 ? Number(sRaw.hours) : 0,
        mins: Number(sRaw.mins) >= 0 ? Number(sRaw.mins) : 0,
        ideaId: typeof sRaw.ideaId === "string" && IDEA_PRESETS.some(p => p.id === sRaw.ideaId)
          ? sRaw.ideaId as IdeaPreset["id"]
          : null,
        ideaScale: Number(sRaw.ideaScale) >= 0.5 && Number(sRaw.ideaScale) <= 2 ? Number(sRaw.ideaScale) : 1,
        material: typeof sRaw.material === "string" && sRaw.material ? normalizeMaterialCode(sRaw.material) : "PLA",
        spoolPrice: Number(sRaw.spoolPrice) >= 0 ? Number(sRaw.spoolPrice) : 20,
        spoolGrams: Number(sRaw.spoolGrams) >= 100 ? Number(sRaw.spoolGrams) : 1000,
        color: typeof sRaw.color === "string" && sRaw.color ? sRaw.color : "#D9481E",
        isSpecialtyPrice: Boolean(sRaw.isSpecialtyPrice),
        watts: Number(sRaw.watts) >= 0 ? Number(sRaw.watts) : 100,
        electricRate: Number(sRaw.electricRate) >= 0 ? Number(sRaw.electricRate) : 0.15,
        qty: Math.max(1, Math.round(Number(sRaw.qty) || 1)),
        piecesPerPlate: Math.max(1, Math.round(Number(sRaw.piecesPerPlate) || 1)),
        extraPlates: Math.max(0, Math.round(Number(sRaw.extraPlates) || 0)),
        includeLabor: Boolean(sRaw.includeLabor),
        designMins: Math.max(0, Number(sRaw.designMins) || 0),
        setupMins: Math.max(0, Number(sRaw.setupMins) || 0),
        finishMins: Math.max(0, Number(sRaw.finishMins) || 0),
        hourlyWage: Math.max(0, Number(sRaw.hourlyWage) || 18),
        printerPrice: Math.max(0, Number(sRaw.printerPrice) || 0),
        weeklyHours: Math.max(1, Number(sRaw.weeklyHours) || 20),
        paybackMonths: Math.max(1, Number(sRaw.paybackMonths) || 24),
        extras: Math.max(0, Number(sRaw.extras) || 0),
        fileSummary: asObject(sRaw.fileSummary) ? sRaw.fileSummary as SingleFileSummary : undefined,
      } : {}),
    };
    return {
      shopName: typeof raw.shopName === "string" && raw.shopName.trim() ? raw.shopName.trim() : "My Print Shop",
      single,
      printers: Array.isArray(raw.printers) ? raw.printers as PrintShopPrinter[] : [],
      filaments: Array.isArray(raw.filaments) ? raw.filaments as PrintShopFilament[] : [],
      runs: Array.isArray(raw.runs) ? raw.runs as PrintShopRun[] : [],
      mappings: Array.isArray(raw.mappings) ? raw.mappings as PrintFilenameMapping[] : [],
    };
  },
  problem(ws) {
    if (ws.runs.length === 0 && ws.filaments.length === 0 && !singleHasInput(ws.single)) {
      return "Enter print numbers or drop a print archive first.";
    }
    return "";
  },
  revised(ws) {
    return ws;
  },
});
