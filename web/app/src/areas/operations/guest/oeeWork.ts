import { formatShortDate, todayIsoDate } from "../../../lib/format";
import { tableCsv } from "../../../lib/table/table";
import type { Sheet } from "../../../kept/sheet";
import { declareKind, type KeptWork, type WorkRevision } from "../../../kept/work";

export const PLANNED_STOP_REASONS = [
  "Shift Change",
  "Break/Meal",
  "Planned PM",
  "No Demand",
] as const;

export const UNPLANNED_DOWNTIME_REASONS = [
  "Breakdown",
  "Setup/Changeover",
  "Material Wait",
  "Quality Hold",
  "Tooling",
] as const;

export type PlannedStopReason = (typeof PLANNED_STOP_REASONS)[number];
export type UnplannedDowntimeReason = (typeof UNPLANNED_DOWNTIME_REASONS)[number];

export interface StopEntry<Reason extends string = string> {
  reason: Reason;
  minutes: string;
  note: string;
}

export interface OeeShiftFields {
  machine: string;
  shiftName: string;
  shiftDate: string;
  totalShiftMinutes: string;
  idealCycleSeconds: string;
  totalParts: string;
  scrapParts: string;
  plannedStops: StopEntry<PlannedStopReason>[];
  unplannedStops: StopEntry<UnplannedDowntimeReason>[];
  notes: string;
}

export type LossGroup = "Productive" | "Availability" | "Performance" | "Quality";
export type LossTone = "productive" | "equipment" | "setup" | "holds" | "speed" | "scrap";

export interface LossSegment {
  id: LossTone;
  label: string;
  shortLabel: string;
  group: LossGroup;
  minutes: number;
  shareOfPlanned: number;
  barPercent: number;
  detail: string;
}

export interface OeeCalculation {
  shiftMinutes: number;
  plannedStopMinutes: number;
  plannedProductionMinutes: number;
  unplannedDowntimeMinutes: number;
  runTimeMinutes: number;
  idealCycleSeconds: number;
  idealPartsPerHour: number | null;
  actualCycleSeconds: number | null;
  totalParts: number;
  goodParts: number;
  scrapParts: number;
  idealRunTimeMinutes: number;
  speedLossMinutes: number;
  qualityLossMinutes: number;
  fullyProductiveMinutes: number;
  totalLossMinutes: number;
  availability: number;
  performance: number;
  quality: number;
  oee: number;
  segments: LossSegment[];
  biggestLoss: LossSegment | null;
  warnings: string[];
}

function parseNonNegative(raw: string): number {
  const cleaned = raw.replaceAll(",", "").trim();
  if (!cleaned) return 0;
  const value = Number(cleaned);
  return Number.isFinite(value) && value >= 0 ? value : 0;
}

function sumStops<R extends string>(stops: StopEntry<R>[]): number {
  return stops.reduce((sum, entry) => sum + parseNonNegative(entry.minutes), 0);
}

function sumByReasons<R extends string>(stops: StopEntry<R>[], reasons: readonly R[]): number {
  return stops.reduce(
    (sum, entry) => (reasons.includes(entry.reason) ? sum + parseNonNegative(entry.minutes) : sum),
    0,
  );
}

/** Realistic starter shift so a visitor sees live OEE math and Six Big Losses on arrival. */
export function starterOeeShift(): OeeShiftFields {
  return {
    machine: "CNC Cell 2 · Housing Line",
    shiftName: "Day shift",
    shiftDate: todayIsoDate(),
    totalShiftMinutes: "480",
    idealCycleSeconds: "12",
    totalParts: "1650",
    scrapParts: "45",
    plannedStops: [
      { reason: "Break/Meal", minutes: "30", note: "Lunch break" },
      { reason: "Shift Change", minutes: "15", note: "Handover & cleanup" },
    ],
    unplannedStops: [
      { reason: "Setup/Changeover", minutes: "28", note: "Fixture swap to Rev C" },
      { reason: "Breakdown", minutes: "24", note: "Coolant pump fault" },
      { reason: "Material Wait", minutes: "14", note: "Blank cart delay" },
    ],
    notes: "",
  };
}

export function blankOeeShift(): OeeShiftFields {
  return {
    machine: "",
    shiftName: "Day shift",
    shiftDate: todayIsoDate(),
    totalShiftMinutes: "480",
    idealCycleSeconds: "15",
    totalParts: "0",
    scrapParts: "0",
    plannedStops: [{ reason: "Break/Meal", minutes: "30", note: "" }],
    unplannedStops: [],
    notes: "",
  };
}

/** Computes OEE, Availability, Performance, Quality and the Six Big Losses time waterfall. */
export function calculateOee(fields: OeeShiftFields): OeeCalculation {
  const warnings: string[] = [];
  const shiftMinutes = parseNonNegative(fields.totalShiftMinutes);
  const plannedStopMinutes = sumStops(fields.plannedStops);
  const plannedProductionMinutes = Math.max(0, shiftMinutes - plannedStopMinutes);
  const unplannedDowntimeMinutes = sumStops(fields.unplannedStops);
  const runTimeMinutes = Math.max(0, plannedProductionMinutes - unplannedDowntimeMinutes);
  const idealCycleSeconds = parseNonNegative(fields.idealCycleSeconds);
  const totalParts = Math.round(parseNonNegative(fields.totalParts));
  const rawScrap = Math.round(parseNonNegative(fields.scrapParts));

  if (shiftMinutes > 0 && plannedStopMinutes >= shiftMinutes) {
    warnings.push("Planned stops cover the entire shift, leaving 0 min of planned production time.");
  }
  if (plannedProductionMinutes > 0 && unplannedDowntimeMinutes > plannedProductionMinutes) {
    warnings.push("Unplanned downtime exceeds planned production time.");
  }
  if (rawScrap > totalParts) {
    warnings.push("Scrap parts exceed total parts produced.");
  }

  const scrapParts = Math.min(rawScrap, totalParts);
  const goodParts = Math.max(0, totalParts - scrapParts);

  const availability = plannedProductionMinutes > 0 ? runTimeMinutes / plannedProductionMinutes : 0;
  const idealRunTimeMinutes = (totalParts * idealCycleSeconds) / 60;
  const performance = runTimeMinutes > 0 && idealCycleSeconds > 0 ? idealRunTimeMinutes / runTimeMinutes : 0;
  const speedLossMinutes = runTimeMinutes > 0 && idealCycleSeconds > 0
    ? Math.max(0, runTimeMinutes - idealRunTimeMinutes)
    : 0;
  const quality = totalParts > 0 ? goodParts / totalParts : 0;
  const qualityLossMinutes = (scrapParts * idealCycleSeconds) / 60;
  const fullyProductiveMinutes = (goodParts * idealCycleSeconds) / 60;
  const oee = plannedProductionMinutes > 0 ? availability * performance * quality : 0;

  const actualCycleSeconds = totalParts > 0 && runTimeMinutes > 0 ? (runTimeMinutes * 60) / totalParts : null;
  const idealPartsPerHour = idealCycleSeconds > 0 ? 3600 / idealCycleSeconds : null;

  if (performance > 1 && actualCycleSeconds !== null) {
    warnings.push(
      `Actual pace (${actualCycleSeconds.toFixed(1)} s/part) beat ideal cycle (${idealCycleSeconds.toFixed(1)} s/part). Tighten ideal cycle time if the line can hold this rate.`,
    );
  }

  const equipmentMinutes = sumByReasons(fields.unplannedStops, ["Breakdown", "Tooling"]);
  const setupMinutes = sumByReasons(fields.unplannedStops, ["Setup/Changeover"]);
  const holdsMinutes = sumByReasons(fields.unplannedStops, ["Material Wait", "Quality Hold"]);

  const rawSegments: Omit<LossSegment, "shareOfPlanned" | "barPercent">[] = [
    {
      id: "productive",
      label: "Net productive time",
      shortLabel: "Net productive",
      group: "Productive",
      minutes: fullyProductiveMinutes,
      detail: `${goodParts.toLocaleString("en-US")} good parts at ${formatSeconds(idealCycleSeconds)}`,
    },
    {
      id: "equipment",
      label: "Equipment failure",
      shortLabel: "Equipment",
      group: "Availability",
      minutes: equipmentMinutes,
      detail: "Breakdown & Tooling",
    },
    {
      id: "setup",
      label: "Setup & changeover",
      shortLabel: "Setup",
      group: "Availability",
      minutes: setupMinutes,
      detail: "Setup/Changeover",
    },
    {
      id: "holds",
      label: "Material & quality holds",
      shortLabel: "Waits & holds",
      group: "Availability",
      minutes: holdsMinutes,
      detail: "Material Wait & Quality Hold",
    },
    {
      id: "speed",
      label: "Slow cycles & minor stops",
      shortLabel: "Speed & stops",
      group: "Performance",
      minutes: speedLossMinutes,
      detail: actualCycleSeconds !== null
        ? `${actualCycleSeconds.toFixed(1)}s actual vs ${idealCycleSeconds.toFixed(1)}s ideal`
        : "Run time beyond ideal cycle",
    },
    {
      id: "scrap",
      label: "Scrap & defects",
      shortLabel: "Scrap",
      group: "Quality",
      minutes: qualityLossMinutes,
      detail: `${scrapParts.toLocaleString("en-US")} scrap ${scrapParts === 1 ? "part" : "parts"}`,
    },
  ];

  const barDenominator = Math.max(
    plannedProductionMinutes,
    rawSegments.reduce((sum, segment) => sum + segment.minutes, 0),
  );

  const segments: LossSegment[] = rawSegments.map(segment => ({
    ...segment,
    shareOfPlanned: plannedProductionMinutes > 0 ? segment.minutes / plannedProductionMinutes : 0,
    barPercent: barDenominator > 0 ? (segment.minutes / barDenominator) * 100 : 0,
  }));

  const lossSegments = segments.filter(segment => segment.id !== "productive");
  const totalLossMinutes = lossSegments.reduce((sum, segment) => sum + segment.minutes, 0);
  const biggestLoss = lossSegments.reduce<LossSegment | null>(
    (top, segment) => (segment.minutes > 0 && (!top || segment.minutes > top.minutes) ? segment : top),
    null,
  );

  return {
    shiftMinutes,
    plannedStopMinutes,
    plannedProductionMinutes,
    unplannedDowntimeMinutes,
    runTimeMinutes,
    idealCycleSeconds,
    idealPartsPerHour,
    actualCycleSeconds,
    totalParts,
    goodParts,
    scrapParts,
    idealRunTimeMinutes,
    speedLossMinutes,
    qualityLossMinutes,
    fullyProductiveMinutes,
    totalLossMinutes,
    availability,
    performance,
    quality,
    oee,
    segments,
    biggestLoss,
    warnings,
  };
}

export function formatPct(ratio: number): string {
  return `${(ratio * 100).toFixed(1)}%`;
}

export function formatMinutes(minutes: number): string {
  const rounded = Math.round(minutes * 10) / 10;
  return Number.isInteger(rounded) ? `${rounded} min` : `${rounded.toFixed(1)} min`;
}

export function formatSeconds(seconds: number): string {
  const rounded = Math.round(seconds * 10) / 10;
  return Number.isInteger(rounded) ? `${rounded} s/part` : `${rounded.toFixed(1)} s/part`;
}

function asString(value: unknown, limit: number): string | undefined {
  return typeof value === "string" && value.length <= limit ? value : undefined;
}

function readStops<R extends string>(
  value: unknown,
  allowed: readonly R[],
): StopEntry<R>[] | undefined {
  if (!Array.isArray(value) || value.length > 40) return undefined;
  const rows: StopEntry<R>[] = [];
  for (const item of value) {
    if (!item || typeof item !== "object" || Array.isArray(item)) return undefined;
    const record = item as Record<string, unknown>;
    const reason = record.reason;
    const minutes = asString(record.minutes, 16);
    const note = asString(record.note ?? "", 160);
    if (typeof reason !== "string" || !(allowed as readonly string[]).includes(reason)) return undefined;
    if (minutes === undefined || note === undefined) return undefined;
    rows.push({ reason: reason as R, minutes, note });
  }
  return rows;
}

export const oeeShifts = declareKind<OeeShiftFields>({
  name: "oee-shift",
  noun: "shift summary",
  prefix: "OEE",
  page: "oee-calculator/",
  arena: "planning",
  title(fields) {
    return [fields.machine.trim(), fields.shiftName.trim()].filter(Boolean).join(" — ") || "Shift OEE summary";
  },
  fields(value) {
    if (!value || typeof value !== "object" || Array.isArray(value)) return undefined;
    const raw = value as Record<string, unknown>;
    const machine = asString(raw.machine, 120);
    const shiftName = asString(raw.shiftName, 80);
    const shiftDate = asString(raw.shiftDate, 20);
    const totalShiftMinutes = asString(raw.totalShiftMinutes, 16);
    const idealCycleSeconds = asString(raw.idealCycleSeconds, 16);
    const totalParts = asString(raw.totalParts, 16);
    const scrapParts = asString(raw.scrapParts, 16);
    const notes = asString(raw.notes ?? "", 2000);
    const plannedStops = readStops(raw.plannedStops, PLANNED_STOP_REASONS);
    const unplannedStops = readStops(raw.unplannedStops, UNPLANNED_DOWNTIME_REASONS);
    if (
      machine === undefined || shiftName === undefined || shiftDate === undefined
      || totalShiftMinutes === undefined || idealCycleSeconds === undefined
      || totalParts === undefined || scrapParts === undefined || notes === undefined
      || !plannedStops || !unplannedStops
    ) {
      return undefined;
    }
    return {
      machine,
      shiftName,
      shiftDate,
      totalShiftMinutes,
      idealCycleSeconds,
      totalParts,
      scrapParts,
      plannedStops,
      unplannedStops,
      notes,
    };
  },
  problem(fields) {
    if (parseNonNegative(fields.totalShiftMinutes) <= 0) return "Enter a positive shift length in minutes.";
    if (parseNonNegative(fields.idealCycleSeconds) <= 0) return "Enter a positive ideal cycle time in seconds.";
    return "";
  },
  revised(fields) {
    return {
      ...fields,
      machine: fields.machine.trim(),
      shiftName: fields.shiftName.trim(),
      notes: fields.notes.trim(),
      plannedStops: fields.plannedStops.map(stop => ({ ...stop, note: stop.note.trim() })),
      unplannedStops: fields.unplannedStops.map(stop => ({ ...stop, note: stop.note.trim() })),
    };
  },
});

export function oeeShiftSheet(work: KeptWork<OeeShiftFields>, revision?: WorkRevision<OeeShiftFields>): Sheet {
  const fields = revision?.fields ?? work.draft;
  const calc = calculateOee(fields);
  const dateText = fields.shiftDate ? formatShortDate(fields.shiftDate, true) : formatShortDate(work.updatedAt.slice(0, 10), true);
  const heading = [
    "OEE shift summary",
    work.id,
    revision && `Rev ${revision.revision}`,
    dateText,
  ].filter(Boolean).join(" · ");

  return {
    heading,
    title: oeeShifts.title(fields),
    lines: [
      `${formatMinutes(calc.shiftMinutes)} shift − ${formatMinutes(calc.plannedStopMinutes)} planned stops = ${formatMinutes(calc.plannedProductionMinutes)} planned production time`,
    ],
    figures: [
      { label: "OEE", value: formatPct(calc.oee), strong: true },
      { label: "Availability", value: `${formatPct(calc.availability)} (${formatMinutes(calc.runTimeMinutes)} run / ${formatMinutes(calc.plannedProductionMinutes)} planned)` },
      { label: "Performance", value: `${formatPct(calc.performance)} (${formatMinutes(calc.idealRunTimeMinutes)} ideal / ${formatMinutes(calc.runTimeMinutes)} run)` },
      { label: "Quality", value: `${formatPct(calc.quality)} (${calc.goodParts.toLocaleString("en-US")} good / ${calc.totalParts.toLocaleString("en-US")} total)` },
      { label: "Ideal cycle time", value: formatSeconds(calc.idealCycleSeconds) },
      ...(calc.actualCycleSeconds !== null ? [{ label: "Actual cycle time", value: formatSeconds(calc.actualCycleSeconds) }] : []),
      { label: "Net productive time", value: formatMinutes(calc.fullyProductiveMinutes) },
      { label: "Total losses", value: formatMinutes(calc.totalLossMinutes) },
    ],
    tables: [
      {
        heading: "Six Big Losses & Productive Time",
        columns: ["Category", "Factor", "Minutes", "Share of planned"],
        numeric: [2, 3],
        rows: calc.segments.map(segment => [
          segment.label,
          segment.group,
          segment.minutes.toFixed(1),
          formatPct(segment.shareOfPlanned),
        ]),
      },
      {
        heading: "Unplanned downtime (Availability loss)",
        columns: ["Reason", "Note", "Minutes"],
        numeric: [2],
        rows: fields.unplannedStops.map(stop => [
          stop.reason,
          stop.note || "—",
          parseNonNegative(stop.minutes).toFixed(1),
        ]),
      },
      {
        heading: "Planned stops (excluded from planned production time)",
        columns: ["Reason", "Note", "Minutes"],
        numeric: [2],
        rows: fields.plannedStops.map(stop => [
          stop.reason,
          stop.note || "—",
          parseNonNegative(stop.minutes).toFixed(1),
        ]),
      },
    ],
    ...(fields.notes.trim() ? { sections: [{ heading: "Shift notes", text: fields.notes.trim() }] } : {}),
  };
}

export function oeeShiftCsv(fields: OeeShiftFields, calc: OeeCalculation): string {
  const rows: string[][] = [
    ["Section", "Item", "Factor / Category", "Value", "Unit / Detail"],
    ["Shift", "Machine / Line", "Meta", fields.machine || "—", fields.shiftName || "—"],
    ["Shift", "Shift date", "Meta", fields.shiftDate || "—", ""],
    ["Summary", "OEE", "Overall", (calc.oee * 100).toFixed(1), "%"],
    ["Summary", "Availability", "Availability", (calc.availability * 100).toFixed(1), "%"],
    ["Summary", "Performance", "Performance", (calc.performance * 100).toFixed(1), "%"],
    ["Summary", "Quality", "Quality", (calc.quality * 100).toFixed(1), "%"],
    ["Time", "Total shift time", "Shift", calc.shiftMinutes.toFixed(1), "min"],
    ["Time", "Planned stops (excluded)", "Planned", calc.plannedStopMinutes.toFixed(1), "min"],
    ["Time", "Planned production time", "Planned", calc.plannedProductionMinutes.toFixed(1), "min"],
    ["Time", "Unplanned downtime", "Availability", calc.unplannedDowntimeMinutes.toFixed(1), "min"],
    ["Time", "Run time", "Availability", calc.runTimeMinutes.toFixed(1), "min"],
    ["Output", "Ideal cycle time", "Performance", calc.idealCycleSeconds.toFixed(1), "sec/part"],
    ["Output", "Total parts", "Output", String(calc.totalParts), "parts"],
    ["Output", "Good parts", "Quality", String(calc.goodParts), "parts"],
    ["Output", "Scrap parts", "Quality", String(calc.scrapParts), "parts"],
    ...calc.segments.map(segment => [
      "Six Big Losses",
      segment.label,
      segment.group,
      segment.minutes.toFixed(1),
      `${formatPct(segment.shareOfPlanned)} of planned`,
    ]),
    ...fields.plannedStops.map(stop => [
      "Planned stop",
      stop.reason,
      "Excluded",
      parseNonNegative(stop.minutes).toFixed(1),
      stop.note,
    ]),
    ...fields.unplannedStops.map(stop => [
      "Unplanned downtime",
      stop.reason,
      "Availability loss",
      parseNonNegative(stop.minutes).toFixed(1),
      stop.note,
    ]),
  ];
  return tableCsv(rows);
}

export function oeeFileName(work: KeptWork<OeeShiftFields>, ext: "pdf" | "csv"): string {
  const label = oeeShifts.title(work.draft).replace(/[^\p{L}\p{N} -]+/gu, "-").trim().slice(0, 60) || work.id;
  return `OEE - ${label}.${ext}`;
}
