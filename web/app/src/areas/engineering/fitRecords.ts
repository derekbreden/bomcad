import type { CadFitRunDto, ItemRecord, TenantFileMeta } from "../../types/domain";

export function linkedModelPart(file: TenantFileMeta | undefined, items: ItemRecord[]) {
  if (!file) return "";
  const direct = file.linked_entity_id?.trim();
  if (direct && ["item", "part", "cad_model"].includes(file.linked_entity_kind?.trim().toLowerCase() ?? "")) {
    return direct;
  }
  const matches = items.filter(item => {
    if (item.cad_file !== file.file_id || (file.company && item.company !== file.company)) return false;
    const digest = item.cad_digest?.trim().toLowerCase().replace(/^sha256:/, "");
    return !digest || digest === file.sha256?.toLowerCase();
  });
  return matches.length === 1 ? matches[0].id : "";
}

export function mm(value: number) {
  return value.toFixed(4).replace(/(\.\d\d)0{1,2}$/, "$1").replace(/(\.\d{3})0$/, "$1") + " mm";
}

export function gapTarget(min: number, max?: number | null) {
  return max == null ? "At least " + mm(min) : mm(min).replace(" mm", "") + "–" + mm(max);
}

export const fitSignal = {
  interference: { label: "Clash", cls: "err", tone: "red" },
  tight: { label: "Tight", cls: "warn", tone: "orange" },
  loose: { label: "Too wide", cls: "warn", tone: "orange" },
  unverified: { label: "Not measured", cls: "neutral", tone: "neutral" },
  in_range: { label: "Clear", cls: "ok", tone: "green" },
} as const;

type Reading = {
  name?: string;
  solid_a?: string;
  solid_b?: string;
  state?: string;
  status?: string;
  passed?: boolean;
  clash?: boolean;
  min_clearance_mm?: number;
  max_clearance_mm?: number | null;
  least_clearance_mm?: number | null;
  clearance_mm?: number | null;
  interference_mm3?: number | null;
  intersection_volume_mm3?: number | null;
  error?: string;
};

export function ruleReading(reading: Reading): keyof typeof fitSignal {
  const gap = reading.least_clearance_mm ?? reading.clearance_mm;
  const overlap = reading.interference_mm3 ?? reading.intersection_volume_mm3;
  const state = reading.state ?? reading.status;
  if (state === "cuts" || state === "clash" || reading.clash) return "interference";
  if (reading.error || state === "unknown" || state === "unmeasured") return "unverified";
  if (state === "fits" || state === "clear") return "in_range";
  if ((overlap ?? 0) > 0.000001 || (gap ?? 0) < 0) return "interference";
  if (state === "tight" || (gap != null && reading.min_clearance_mm != null && gap < reading.min_clearance_mm)) return "tight";
  if (state === "loose" || (gap != null && reading.max_clearance_mm != null && gap > reading.max_clearance_mm)) return "loose";
  return gap == null || reading.passed === false ? "unverified" : "in_range";
}

export function fitRecord(run: CadFitRunDto) {
  const data = run.results ?? {};
  const rules = Array.isArray(data.results);
  const values = rules ? data.results : data.pairs;
  const readings: Reading[] = Array.isArray(values) ? values : [];
  const threshold = typeof data.clearance_threshold_mm === "number" ? data.clearance_threshold_mm : undefined;
  let minGap: number | null = typeof data.min_clearance_mm === "number" ? data.min_clearance_mm : null;
  const states = new Set<keyof typeof fitSignal>();
  const details = readings.map(reading => {
    const gap = reading.least_clearance_mm ?? reading.clearance_mm;
    if (gap != null && (minGap === null || gap < minGap)) minGap = gap;
    const volume = reading.interference_mm3 ?? reading.intersection_volume_mm3;
    const state = ruleReading(reading);
    states.add(state);
    const measure = state === "unverified" ? "Not measured" : state === "interference" && volume != null && volume > 0
      ? volume.toLocaleString("en-US", { maximumFractionDigits: 6 }) + " mm³ overlap"
      : gap != null ? mm(gap) + " gap" : "Not measured";
    const limit = reading.min_clearance_mm ?? threshold;
    const target = limit == null ? "" : gapTarget(limit, reading.max_clearance_mm);
    return {
      name: reading.name || [reading.solid_a, reading.solid_b].filter(Boolean).join(" ↔ "),
      measure, target, result: fitSignal[state].label,
    };
  });
  const status = states.has("interference") || Number(data.clash_count) > 0 ? "interference"
    : states.has("unverified") || run.verdict === "unmeasured" || data.pairs_checked === 0 ? "unverified"
    : states.has("tight") || run.verdict === "warn" || run.verdict === "tight" ? "tight"
    : states.has("loose") ? "loose"
    : run.verdict === "pass" ? "in_range" : "unverified";
  const target = threshold !== undefined ? gapTarget(threshold)
    : details.length === 1 ? details[0].target : "";
  const measure = status === "unverified" ? "" : status === "interference" ? details.find(d => d.result === "Clash")?.measure
    : minGap == null ? "" : mm(minGap) + " gap";
  return { ...fitSignal[status], status, minGap, target, measure, details, rules } as const;
}

export function modelRuns(runs: CadFitRunDto[], fileId?: string, partId?: string) {
  if (!fileId) return [];
  return runs.filter(run => run.file_id === fileId && (!run.part_id || run.part_id === partId));
}
