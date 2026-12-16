import { isLocalDirectCadFormat, requiresServerCadConversion } from "../../components/BomcadViewer3D";
import type { TenantFileMeta } from "../../types/domain";

export function isCadModelFilename(filename: string): boolean {
  return isLocalDirectCadFormat(filename) || requiresServerCadConversion(filename);
}

const NON_ENGINEERING_ENTITY_KINDS = new Set([
  "configurator_quote",
  "escalation",
  "receipt",
  "bank_statement",
  "invoice",
  "sales_order",
  "purchase_order",
  "customer",
  "vendor",
  "remnant",
  "check",
  "visit_proof",
]);

export function isEngineeringVaultFile(file: TenantFileMeta): boolean {
  const kind = (file.linked_entity_kind ?? "").trim().toLowerCase();
  return !NON_ENGINEERING_ENTITY_KINDS.has(kind);
}

export function cadFilenameStem(filename: string): string {
  const base = filename.trim().split("/").pop()?.split("\\").pop() ?? "";
  const dotIdx = base.lastIndexOf(".");
  return dotIdx > 0 ? base.slice(0, dotIdx) : base;
}

function matchesExplicitCadRef(file: TenantFileMeta, cadFileLower: string): boolean {
  if (!cadFileLower) return false;
  const fid = file.file_id.trim().toLowerCase();
  const fname = file.filename.trim().toLowerCase();
  const url = (file.url ?? "").trim().toLowerCase();
  return fid === cadFileLower || fname === cadFileLower || (url !== "" && url === cadFileLower);
}

function isOwnedByDifferentPart(file: TenantFileMeta, partIdLower: string): boolean {
  const linked = (file.linked_entity_id ?? "").trim().toLowerCase();
  if (!linked || linked === partIdLower) return false;
  const kind = (file.linked_entity_kind ?? "").trim().toLowerCase();
  const ecoLower = (file.eco_id ?? "").trim().toLowerCase();
  if (kind === "eco" || (ecoLower !== "" && linked === ecoLower)) return false;
  return true;
}

export function fileMatchesPartStrictly(
  file: TenantFileMeta,
  partIdLower: string,
  cadFileLower = "",
): boolean {
  const linked = (file.linked_entity_id ?? "").trim().toLowerCase();
  if (linked) {
    if (linked === partIdLower) return true;
    if (!isOwnedByDifferentPart(file, partIdLower) && matchesExplicitCadRef(file, cadFileLower)) {
      return true;
    }
    return false;
  }
  const cadPartId = (
    (file as TenantFileMeta & { cad_part_id?: string | null }).cad_part_id ?? ""
  )
    .trim()
    .toLowerCase();
  if (cadPartId) {
    return cadPartId === partIdLower;
  }
  if (matchesExplicitCadRef(file, cadFileLower)) {
    return true;
  }
  return cadFilenameStem(file.filename).toLowerCase() === partIdLower;
}

export function findCadFileForPart(
  part: { id: string; revision?: string | null; cadFileName?: string } | null,
  files: TenantFileMeta[],
): TenantFileMeta | null {
  const id = part?.id.trim().toLowerCase();
  if (!id) return null;
  const ref = part?.cadFileName?.trim().toLowerCase() ?? "";
  const revision = part?.revision?.trim().toLowerCase();
  let best: TenantFileMeta | null = null;
  let highest = 0;
  for (const file of files) {
    const state = file.pdm_state?.trim().toLowerCase();
    if (state === "obsolete" || isOwnedByDifferentPart(file, id)) continue;
    const linked = file.linked_entity_id?.trim().toLowerCase();
    const partRef = (file as TenantFileMeta & { cad_part_id?: string }).cad_part_id?.trim().toLowerCase();
    const match = matchesExplicitCadRef(file, ref) ? 4
      : linked === id ? 3
      : partRef === id ? 2
      : !linked && cadFilenameStem(file.filename).toLowerCase() === id ? 1
      : 0;
    if (!match) continue;
    const score = match * 4 + (state === "released" ? 2 : 0) +
      (revision && file.revision?.trim().toLowerCase() === revision ? 1 : 0);
    if (score > highest) {
      highest = score;
      best = file;
    }
  }
  return best;
}

/** Match within a specific revision of an assembly file. Several BOM items can share one mesh. */
export function findItemForSolid<T extends { cadPartId?: string; cadSha256: string; cadFileName?: string }>(
  parts: T[], file: TenantFileMeta | null | undefined, solid: string | null,
): T | undefined {
  if (!file?.sha256 || !solid) return undefined;
  return parts.find(part => part.cadPartId && part.cadFileName === file.file_id && part.cadSha256 === file.sha256 &&
    (solid === part.cadPartId || solid.startsWith(part.cadPartId + " ")));
}
