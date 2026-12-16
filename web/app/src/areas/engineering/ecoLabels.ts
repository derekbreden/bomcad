import { formatStatusLabel } from "../../lib/enumLabels";
import type { RecordKind } from "../../lib/records";
import type { EcoBomChangeDto, EcoRecordDto, EcoRoutingChangeDto } from "../../types/domain";

export type EcoLaneKey = "standard_ccb" | "special_order_fast_track" | "quality_capa_fix";

export function normalizeLaneKey(raw?: string | null): EcoLaneKey {
  const k = (raw ?? "").trim().toLowerCase();
  if (k.includes("fast")) return "special_order_fast_track";
  if (k.includes("capa") || k.includes("quality")) return "quality_capa_fix";
  return "standard_ccb";
}

export const ECO_LANE_LABELS: Record<EcoLaneKey, string> = {
  standard_ccb: "Standard CCB",
  special_order_fast_track: "Special-Order Fast-Track",
  quality_capa_fix: "Quality / CAPA",
};

export function formatEcoReason(reason: string): string {
  return reason === "quality_defect" ? "Quality defect" : reason;
}

export function formatLaneLabel(raw?: string | null): string {
  return ECO_LANE_LABELS[normalizeLaneKey(raw)];
}

export function formatEcoStatus(raw?: string): string {
  const key = (raw ?? "draft").trim().toLowerCase();
  if (key === "in_review") return "In Review";
  if (key === "changes_requested") return "Changes Requested";
  return formatStatusLabel(key);
}

/** The `status-signal` tone of an ECO status. */
export function ecoStatusSignalClass(raw?: string): string {
  const key = (raw ?? "draft").trim().toLowerCase();
  if (key === "implemented" || key === "approved") return "ok";
  if (key === "rejected") return "err";
  if (key === "in_review" || key === "changes_requested") return "warn";
  return "neutral";
}

/** The `badge` tone of an ECO status. */
export function ecoStatusBadgeClass(raw?: string): string {
  const key = (raw ?? "draft").trim().toLowerCase();
  if (key === "implemented") return "badge-green";
  if (key === "approved") return "badge-teal";
  if (key === "in_review") return "badge-blue";
  if (key === "changes_requested") return "badge-orange";
  if (key === "rejected") return "badge-red";
  return "badge-amber";
}

export const ECO_PROCESS_LABELS = {
  assembly: "Assembly",
  subtractive_cnc: "CNC Machining",
  additive_fff: "3D Printing",
};

export function ecoProcessKey(raw?: string): keyof typeof ECO_PROCESS_LABELS | undefined {
  const key = (raw ?? "").trim().toLowerCase();
  if (key === "assembly" || key === "assy") return "assembly";
  if (["subtractive_cnc", "subtractive", "cnc", "machining"].includes(key)) return "subtractive_cnc";
  if (["additive_fff", "additive_print", "additive", "fff", "3d_print", "print"].includes(key)) return "additive_fff";
}

export function formatProcessKind(raw?: string): string {
  const process = ecoProcessKey(raw);
  if (process) return ECO_PROCESS_LABELS[process];
  const key = (raw ?? "").trim().toLowerCase();
  if (!key) return "Not specified";
  return key.replace(/[_-]+/g, " ").replace(/\b\w/g, (ch) => ch.toUpperCase());
}

export function ecoProcessSummary(eco: EcoRecordDto): string {
  return [
    eco.process_kind?.trim() && formatProcessKind(eco.process_kind),
    eco.affected_op_seq ? `Op ${eco.affected_op_seq}` : "",
  ].filter(Boolean).join(" · ");
}

export function formatBomChangeBadge(ch: EcoBomChangeDto): { label: string; badgeClass: string } {
  const act = String(ch.action ?? "add").toLowerCase();
  const qty = ch.qty_per !== undefined && ch.qty_per !== null ? ` (${ch.qty_per} ${ch.unit ?? "ea"})` : "";
  if (act === "remove") return { label: `Remove ${ch.part_id}`, badgeClass: "badge-red" };
  if (act === "change_qty" || act === "update_qty") {
    return { label: `Qty ${ch.part_id} → ${ch.qty_per ?? "1"} ${ch.unit ?? "ea"}`, badgeClass: "badge-amber" };
  }
  if (act === "replace_part" || act === "replace") {
    return { label: `Replace ${ch.part_id} → ${ch.replacement_part_id ?? "?"}${qty}`, badgeClass: "badge-blue" };
  }
  return { label: `+ Add ${ch.part_id}${qty}`, badgeClass: "badge-green" };
}

export function formatRoutingChangeBadge(rc: EcoRoutingChangeDto): { label: string; badgeClass: string } {
  const act = String(rc.action ?? "update").toLowerCase();
  const base = `Op ${rc.seq}${rc.op_name ? ` · ${rc.op_name}` : ""}${rc.work_center ? ` @ ${rc.work_center}` : ""}`;
  if (act === "remove") return { label: `Remove ${base}`, badgeClass: "badge-red" };
  if (act === "add") return { label: `+ Add ${base}`, badgeClass: "badge-green" };
  return { label: `Update ${base}`, badgeClass: "badge-blue" };
}

/** Where an ECO raised by another department came from: the record that asked for it. */
export interface EcoRequestSource {
  department: "Sales" | "Quality";
  kind: Extract<RecordKind, "sales_order" | "ncr" | "capa">;
  id: string;
}

export function ecoRequestSource(eco: EcoRecordDto): EcoRequestSource | null {
  const capa = (eco.source_capa_id ?? "").trim();
  if (capa) return { department: "Quality", kind: "capa", id: capa };
  const ncr = (eco.source_ncr_id ?? "").trim();
  if (ncr) return { department: "Quality", kind: "ncr", id: ncr };
  const salesOrder = (eco.sales_order_id ?? "").trim();
  if (salesOrder) return { department: "Sales", kind: "sales_order", id: salesOrder };
  return null;
}
