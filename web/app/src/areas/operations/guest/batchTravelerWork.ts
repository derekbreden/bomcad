import { formatMoney, formatShortDate, todayIsoDate } from "../../../lib/format";
import { tableCsv } from "../../../lib/table/table";
import type { Sheet } from "../../../kept/sheet";
import { declareKind, type KeptWork, type WorkRevision } from "../../../kept/work";

export interface RoutingStepInput {
  seq: number;
  name: string;
  workCenter: string;
  setupMinutes: string;
  runMinutesPerUnit: string;
  hourlyRate: string;
  sendAheadQty: string;
  qaCheck: boolean;
}

export interface BatchTravelerFields {
  jobTitle: string;
  partNumber: string;
  revision: string;
  customer: string;
  dueDate: string;
  batchQty: string;
  materialCostPerUnit: string;
  targetMarginPct: string;
  operations: RoutingStepInput[];
  notes: string;
}

export interface ScheduledOperation {
  seq: number;
  name: string;
  workCenter: string;
  setupMinutes: number;
  runMinutesPerUnit: number;
  hourlyRate: number;
  sendAheadQty: number;
  qaCheck: boolean;
  totalMinutes: number;
  laborMachineCost: number;
  seqStartMin: number;
  seqEndMin: number;
  ovStartMin: number;
  ovHeadEndMin: number;
  ovTailStartMin: number;
  ovEndMin: number;
  waitGapMin: number;
  handoffLabel: string;
  isBottleneck: boolean;
}

export interface BatchTravelerCalculation {
  qty: number;
  sequentialTotalMin: number;
  overlappedTotalMin: number;
  timeSavedMin: number;
  timeSavedPct: number;
  bottleneck: ScheduledOperation | null;
  materialTotal: number;
  processingTotal: number;
  quotedCostTotal: number;
  unitCost: number;
  suggestedPriceTotal: number;
  suggestedUnitPrice: number;
  targetMarginPct: number;
  operations: ScheduledOperation[];
}

function parseNonNegative(raw: string): number {
  const cleaned = raw.replaceAll(",", "").trim();
  if (!cleaned) return 0;
  const n = Number(cleaned);
  return Number.isFinite(n) && n >= 0 ? n : 0;
}

/** Exact final transfer batch size `(0, batch]` matching `aps_overlap::last_batch_qty`. */
export function lastBatchQty(jobQty: number, batch: number): number {
  if (batch <= 0 || jobQty <= 0) return 0;
  const rem = jobQty % batch;
  return rem === 0 ? batch : rem;
}

/** Realistic starter job ("25 Custom Mounting Brackets") across Laser -> Weld -> Paint. */
export function starterBatchTraveler(): BatchTravelerFields {
  return {
    jobTitle: "25 Custom Mounting Brackets",
    partNumber: "BRK-250",
    revision: "B",
    customer: "High Plains Automation",
    dueDate: todayIsoDate(),
    batchQty: "25",
    materialCostPerUnit: "14.50",
    targetMarginPct: "32",
    operations: [
      {
        seq: 10,
        name: "Laser Cut & Form",
        workCenter: "WC-LASER",
        setupMinutes: "20",
        runMinutesPerUnit: "4.0",
        hourlyRate: "95",
        sendAheadQty: "5",
        qaCheck: false,
      },
      {
        seq: 20,
        name: "TIG Weld & Deburr",
        workCenter: "WC-WELD",
        setupMinutes: "15",
        runMinutesPerUnit: "6.0",
        hourlyRate: "85",
        sendAheadQty: "5",
        qaCheck: true,
      },
      {
        seq: 30,
        name: "Powder Coat & Inspect",
        workCenter: "WC-PAINT",
        setupMinutes: "25",
        runMinutesPerUnit: "3.0",
        hourlyRate: "75",
        sendAheadQty: "0",
        qaCheck: true,
      },
    ],
    notes: "Pass first 5 brackets from Laser to Weld as soon as first-piece bend check clears.",
  };
}

export function blankBatchTraveler(): BatchTravelerFields {
  return {
    jobTitle: "",
    partNumber: "",
    revision: "A",
    customer: "",
    dueDate: todayIsoDate(),
    batchQty: "10",
    materialCostPerUnit: "0",
    targetMarginPct: "30",
    operations: [
      {
        seq: 10,
        name: "Op 10",
        workCenter: "WC-01",
        setupMinutes: "15",
        runMinutesPerUnit: "5",
        hourlyRate: "85",
        sendAheadQty: "5",
        qaCheck: false,
      },
      {
        seq: 20,
        name: "Op 20",
        workCenter: "WC-02",
        setupMinutes: "10",
        runMinutesPerUnit: "4",
        hourlyRate: "80",
        sendAheadQty: "0",
        qaCheck: false,
      },
    ],
    notes: "",
  };
}

/**
 * Computes Sequential vs. Overlapped lead time using the exact head + non-overtake tail bound
 * (`end_{k+1} >= end_k + last_batch_qty * run_{k+1}`), plus bottleneck and quoted job cost.
 */
export function calculateBatchTraveler(fields: BatchTravelerFields): BatchTravelerCalculation {
  const qty = Math.max(1, Math.round(parseNonNegative(fields.batchQty) || 1));
  const materialPerUnit = parseNonNegative(fields.materialCostPerUnit);
  const targetMarginPct = Math.min(95, parseNonNegative(fields.targetMarginPct));

  const parsed = fields.operations.map((op, idx) => {
    const setupMinutes = parseNonNegative(op.setupMinutes);
    const runMinutesPerUnit = parseNonNegative(op.runMinutesPerUnit);
    const hourlyRate = parseNonNegative(op.hourlyRate);
    const rawSend = Math.round(parseNonNegative(op.sendAheadQty));
    const sendAheadQty = idx + 1 < fields.operations.length ? rawSend : 0;
    const totalMinutes = setupMinutes + qty * runMinutesPerUnit;
    const laborMachineCost = (totalMinutes / 60) * hourlyRate;
    return {
      seq: op.seq || (idx + 1) * 10,
      name: op.name.trim() || `OP${(idx + 1) * 10}`,
      workCenter: op.workCenter.trim() || `WC-${idx + 1}`,
      setupMinutes,
      runMinutesPerUnit,
      hourlyRate,
      sendAheadQty,
      qaCheck: op.qaCheck,
      totalMinutes,
      laborMachineCost,
    };
  });

  const maxTotal = parsed.reduce((m, op) => Math.max(m, op.totalMinutes), 0);
  let bottleneckMarked = false;

  let seqCursor = 0;
  const scheduled: ScheduledOperation[] = [];

  for (let i = 0; i < parsed.length; i++) {
    const op = parsed[i];
    const seqStartMin = seqCursor;
    const seqEndMin = seqStartMin + op.totalMinutes;
    seqCursor = seqEndMin;

    let ovStartMin = 0;
    let ovHeadEndMin = op.totalMinutes;
    let ovTailStartMin = op.totalMinutes;
    let ovEndMin = op.totalMinutes;
    let waitGapMin = 0;
    let handoffLabel = i === 0 ? "Starts at 0h" : "Sequential after prev op";

    if (i > 0) {
      const prev = scheduled[i - 1];
      const batch = prev.sendAheadQty;
      if (batch > 0 && batch < qty) {
        const lastBatch = lastBatchQty(qty, batch);
        const triggerMin = prev.ovStartMin + prev.setupMinutes + batch * prev.runMinutesPerUnit;
        const tailMin = Math.min(op.totalMinutes, lastBatch * op.runMinutesPerUnit);
        const headMin = Math.max(0, op.totalMinutes - tailMin);

        ovStartMin = triggerMin;
        ovHeadEndMin = ovStartMin + headMin;
        ovTailStartMin = Math.max(ovHeadEndMin, prev.ovEndMin);
        ovEndMin = ovTailStartMin + tailMin;
        waitGapMin = Math.max(0, ovTailStartMin - ovHeadEndMin);
        handoffLabel = `Starts after ${batch} pcs from OP${prev.seq} (last batch ${lastBatch})`;
      } else {
        ovStartMin = prev.ovEndMin;
        ovHeadEndMin = ovStartMin + op.totalMinutes;
        ovTailStartMin = ovHeadEndMin;
        ovEndMin = ovHeadEndMin;
      }
    }

    const isBottleneck = !bottleneckMarked && maxTotal > 0 && op.totalMinutes === maxTotal;
    if (isBottleneck) bottleneckMarked = true;

    scheduled.push({
      ...op,
      seqStartMin,
      seqEndMin,
      ovStartMin,
      ovHeadEndMin,
      ovTailStartMin,
      ovEndMin,
      waitGapMin,
      handoffLabel,
      isBottleneck,
    });
  }

  const sequentialTotalMin = scheduled.length > 0 ? scheduled[scheduled.length - 1].seqEndMin : 0;
  const overlappedTotalMin = scheduled.reduce((m, op) => Math.max(m, op.ovEndMin), 0);
  const timeSavedMin = Math.max(0, sequentialTotalMin - overlappedTotalMin);
  const timeSavedPct = sequentialTotalMin > 0 ? (timeSavedMin / sequentialTotalMin) * 100 : 0;
  const bottleneck = scheduled.find(op => op.isBottleneck) ?? null;

  const materialTotal = materialPerUnit * qty;
  const processingTotal = scheduled.reduce((sum, op) => sum + op.laborMachineCost, 0);
  const quotedCostTotal = materialTotal + processingTotal;
  const unitCost = quotedCostTotal / qty;
  const divisor = Math.max(0.05, 1 - targetMarginPct / 100);
  const suggestedPriceTotal = quotedCostTotal / divisor;
  const suggestedUnitPrice = suggestedPriceTotal / qty;

  return {
    qty,
    sequentialTotalMin,
    overlappedTotalMin,
    timeSavedMin,
    timeSavedPct,
    bottleneck,
    materialTotal,
    processingTotal,
    quotedCostTotal,
    unitCost,
    suggestedPriceTotal,
    suggestedUnitPrice,
    targetMarginPct,
    operations: scheduled,
  };
}

export function formatDuration(minutes: number): string {
  const rounded = Math.round(minutes);
  if (rounded < 60) return `${rounded} min`;
  const hrs = Math.floor(rounded / 60);
  const rem = rounded % 60;
  return rem === 0 ? `${hrs}h` : `${hrs}h ${rem}m`;
}

export function formatHours(minutes: number): string {
  return `${(minutes / 60).toFixed(1)}h`;
}

function asStr(value: unknown, max: number): string | undefined {
  return typeof value === "string" && value.length <= max ? value : undefined;
}

export const batchTravelers = declareKind<BatchTravelerFields>({
  name: "batch-traveler",
  noun: "job traveler",
  prefix: "TRV",
  page: "batch-traveler/",
  arena: "shop",
  title(fields) {
    return fields.jobTitle.trim() || [fields.partNumber.trim(), `Qty ${fields.batchQty}`].filter(Boolean).join(" · ") || "Job traveler";
  },
  fields(value) {
    if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const jobTitle = asStr(raw.jobTitle, 140);
    const partNumber = asStr(raw.partNumber, 64);
    const revision = asStr(raw.revision, 16);
    const customer = asStr(raw.customer ?? "", 120);
    const dueDate = asStr(raw.dueDate ?? "", 20);
    const batchQty = asStr(raw.batchQty, 16);
    const materialCostPerUnit = asStr(raw.materialCostPerUnit ?? "0", 16);
    const targetMarginPct = asStr(raw.targetMarginPct ?? "30", 16);
    const notes = asStr(raw.notes ?? "", 2000);
    if (
      jobTitle === undefined || partNumber === undefined || revision === undefined
      || customer === undefined || dueDate === undefined || batchQty === undefined
      || materialCostPerUnit === undefined || targetMarginPct === undefined || notes === undefined
      || !Array.isArray(raw.operations) || raw.operations.length === 0 || raw.operations.length > 25
    ) {
      return undefined;
    }
    const operations: RoutingStepInput[] = [];
    for (const item of raw.operations) {
      if (!item || typeof item !== "object" || Array.isArray(item)) return undefined;
      const op = item as Record<string, unknown>;
      const seq = Number(op.seq);
      const name = asStr(op.name, 80);
      const workCenter = asStr(op.workCenter, 40);
      const setupMinutes = asStr(op.setupMinutes, 16);
      const runMinutesPerUnit = asStr(op.runMinutesPerUnit, 16);
      const hourlyRate = asStr(op.hourlyRate, 16);
      const sendAheadQty = asStr(op.sendAheadQty ?? "0", 16);
      if (
        !Number.isFinite(seq) || seq <= 0 || name === undefined || workCenter === undefined
        || setupMinutes === undefined || runMinutesPerUnit === undefined || hourlyRate === undefined
        || sendAheadQty === undefined || typeof op.qaCheck !== "boolean"
      ) {
        return undefined;
      }
      operations.push({
        seq,
        name,
        workCenter,
        setupMinutes,
        runMinutesPerUnit,
        hourlyRate,
        sendAheadQty,
        qaCheck: op.qaCheck,
      });
    }
    return {
      jobTitle,
      partNumber,
      revision,
      customer,
      dueDate,
      batchQty,
      materialCostPerUnit,
      targetMarginPct,
      operations,
      notes,
    };
  },
  problem(fields) {
    if (parseNonNegative(fields.batchQty) <= 0) return "Enter a positive batch quantity.";
    if (fields.operations.length === 0) return "Add at least one routing operation.";
    return "";
  },
  revised(fields) {
    return {
      ...fields,
      jobTitle: fields.jobTitle.trim(),
      partNumber: fields.partNumber.trim(),
      revision: fields.revision.trim() || "A",
      customer: fields.customer.trim(),
      notes: fields.notes.trim(),
      operations: fields.operations.map((op, index) => ({
        ...op,
        seq: (index + 1) * 10,
        name: op.name.trim() || `OP${(index + 1) * 10}`,
        workCenter: op.workCenter.trim() || `WC-${index + 1}`,
      })),
    };
  },
});

export function batchTravelerSheet(work: KeptWork<BatchTravelerFields>, revision?: WorkRevision<BatchTravelerFields>): Sheet {
  const fields = revision?.fields ?? work.draft;
  const calc = calculateBatchTraveler(fields);
  const dueText = fields.dueDate ? formatShortDate(fields.dueDate, true) : formatShortDate(work.updatedAt.slice(0, 10), true);
  const heading = [
    "Shop floor job traveler",
    work.id,
    fields.partNumber ? `${fields.partNumber} Rev ${fields.revision || "A"}` : null,
    `Due ${dueText}`,
  ].filter(Boolean).join(" · ");

  return {
    heading,
    title: batchTravelers.title(fields),
    lines: [
      [
        `Batch qty: ${calc.qty}`,
        fields.customer ? `Customer: ${fields.customer}` : null,
        calc.bottleneck ? `Bottleneck: OP${calc.bottleneck.seq} ${calc.bottleneck.name}` : null,
      ].filter(Boolean).join(" · "),
    ],
    figures: [
      { label: "Overlapped lead time", value: `${formatDuration(calc.overlappedTotalMin)} (saves ${formatDuration(calc.timeSavedMin)} / ${calc.timeSavedPct.toFixed(0)}%)`, strong: true },
      { label: "Sequential lead time", value: formatDuration(calc.sequentialTotalMin) },
      { label: "Quoted material cost", value: formatMoney(calc.materialTotal) },
      { label: "Quoted labor & machine cost", value: formatMoney(calc.processingTotal) },
      { label: "Total job cost", value: `${formatMoney(calc.quotedCostTotal)} (${formatMoney(calc.unitCost)}/ea)`, strong: true },
      { label: `Suggested quote (${calc.targetMarginPct.toFixed(0)}% margin)`, value: `${formatMoney(calc.suggestedPriceTotal)} (${formatMoney(calc.suggestedUnitPrice)}/ea)` },
    ],
    tables: [
      {
        heading: "Routing & Transfer-Batch Traveler Sign-Off",
        columns: ["Op", "Operation", "Work Center", "Setup / Run", "Send-Ahead", "Overlapped Window", "QA Gate", "Sign-Off"],
        numeric: [3, 4],
        rows: calc.operations.map(op => [
          `OP${op.seq}`,
          op.name + (op.isBottleneck ? " (Bottleneck)" : ""),
          op.workCenter,
          `${op.setupMinutes}m / ${op.runMinutesPerUnit}m`,
          op.sendAheadQty > 0 ? `${op.sendAheadQty} pcs` : "Full batch",
          `${formatHours(op.ovStartMin)} → ${formatHours(op.ovEndMin)}`,
          op.qaCheck ? "Inspect" : "—",
          "____ / ____",
        ]),
      },
    ],
    ...(fields.notes.trim() ? { sections: [{ heading: "Shop floor instructions", text: fields.notes.trim() }] } : {}),
  };
}

export function batchTravelerCsv(fields: BatchTravelerFields, calc: BatchTravelerCalculation): string {
  const rows: string[][] = [
    ["Job", fields.jobTitle || fields.partNumber || "Job traveler", "Part", fields.partNumber || "—", "Rev", fields.revision || "A", "Qty", String(calc.qty), "Overlapped (min)", calc.overlappedTotalMin.toFixed(1), "Quoted Cost ($)", calc.quotedCostTotal.toFixed(2)],
    ["Seq", "Operation", "Work Center", "Setup (min)", "Run (min/ea)", "Rate ($/hr)", "Send-Ahead Qty", "QA Check", "Total Time (min)", "Seq Window (h)", "Overlap Window (h)", "Op Cost ($)"],
    ...calc.operations.map(op => [
      String(op.seq),
      op.name,
      op.workCenter,
      String(op.setupMinutes),
      String(op.runMinutesPerUnit),
      String(op.hourlyRate),
      String(op.sendAheadQty),
      op.qaCheck ? "Yes" : "No",
      op.totalMinutes.toFixed(1),
      `${formatHours(op.seqStartMin)}-${formatHours(op.seqEndMin)}`,
      `${formatHours(op.ovStartMin)}-${formatHours(op.ovEndMin)}`,
      op.laborMachineCost.toFixed(2),
    ]),
  ];
  return tableCsv(rows);
}

export function batchTravelerFileName(work: KeptWork<BatchTravelerFields>, ext: "pdf" | "csv"): string {
  const label = batchTravelers.title(work.draft).replace(/[^\p{L}\p{N} -]+/gu, "-").trim().slice(0, 60) || work.id;
  return `Traveler - ${label}.${ext}`;
}
