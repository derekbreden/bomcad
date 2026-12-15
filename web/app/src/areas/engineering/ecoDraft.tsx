import type { Ref } from "react";
import type { EcoRoutingChangeDto } from "../../types/domain";
import { ECO_PROCESS_LABELS, ecoProcessKey } from "./ecoLabels";

export function EcoProcessField({ inputRef, initial, required }: {
  inputRef: Ref<HTMLSelectElement>;
  initial?: string;
  required?: boolean;
}) {
  const selected = ecoProcessKey(initial);
  return (
    <label className="form-field">
      <span>Manufacturing Process</span>
      <select ref={inputRef} className="select" required={required} defaultValue={selected ?? ""}>
        <option value="" disabled={Boolean(selected)}>Choose a process</option>
        {Object.entries(ECO_PROCESS_LABELS).map(([value, label]) => (
          <option key={value} value={value}>{label}</option>
        ))}
      </select>
    </label>
  );
}

export type RoutingRedlineDraft = Omit<EcoRoutingChangeDto, "seq"> & { seq: number | string };

export function draftsToEcoRoutingChanges(drafts: RoutingRedlineDraft[]): {
  changes: EcoRoutingChangeDto[];
  error?: string;
} {
  const changes: EcoRoutingChangeDto[] = [];
  for (const [index, draft] of drafts.entries()) {
    const seq = Number(draft.seq);
    if (!Number.isSafeInteger(seq) || seq < 1) {
      return { changes: [], error: `Enter a positive whole operation number for routing change ${index + 1}.` };
    }
    const change = {
      ...draft,
      seq,
      op_name: draft.op_name?.trim() || undefined,
      work_center: draft.work_center?.trim() || undefined,
      setup_min: String(draft.setup_min ?? "").trim() || undefined,
      run_min_per_unit: String(draft.run_min_per_unit ?? "").trim() || undefined,
      instructions: draft.instructions?.trim() || undefined,
    };
    if (change.action !== "remove" && !change.op_name && !change.work_center &&
      !change.setup_min && !change.run_min_per_unit && !change.instructions && !change.note) {
      return { changes: [], error: `Enter the change to operation ${seq} or remove the row.` };
    }
    changes.push(change);
  }
  return { changes };
}

export type BomRedlineAction = "add" | "remove" | "change_qty" | "replace_part";

export interface BomRedlineDraft {
  action: BomRedlineAction;
  part_id: string;
  replacement_part_id: string;
  qty_per: string;
  unit: string;
  note: string;
}

export function nextRevisionLabel(fromRev: string): string {
  const trimmed = fromRev.trim().toUpperCase();
  if (!trimmed) return "B";
  if (/\d$/.test(trimmed)) {
    return trimmed.replace(/\d+$/, digits => String(BigInt(digits) + 1n).padStart(digits.length, "0"));
  }
  const letters = /^([A-Z]*)([A-Y])(Z*)$/.exec(trimmed);
  if (letters) return letters[1] + String.fromCharCode(letters[2].charCodeAt(0) + 1) + "A".repeat(letters[3].length);
  return /^Z+$/.test(trimmed) ? "A".repeat(trimmed.length + 1) : "";
}

export interface ChangeProposal {
  title: string;
  reason: string;
  effectiveDate: string;
  toRevision: string;
  redline?: BomRedlineDraft;
}

export const proposalKey = (tenant: string, company: string, part: string, revision: string) =>
  ["assembly-change", tenant, company, part, revision] as const;
