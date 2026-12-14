/**
 * Single Source of Truth for human-readable display labels across all Bomcad backend enums.
 * Eliminates raw `snake_case`, internal tax codes (`macrs5`, `undyed_off_road_diesel`),
 * and backend status keys from every table, drawer, and badge.
 */

const FUEL_KIND_LABELS: Record<string, string> = {
  undyed_off_road_diesel: "Off-road diesel (undyed)",
  dyed_off_road_diesel: "Off-road diesel (dyed)",
  off_road_diesel: "Off-road diesel",
  off_road_gasoline: "Off-road gasoline",
  undyed_kerosene: "Undyed kerosene",
  lpg_off_road: "Off-road LPG / propane",
  aviation_gasoline: "Aviation gasoline",
  farm_diesel: "Farm off-road diesel",
  farm_gasoline: "Farm off-road gasoline",
};

const MACRS_CLASS_LABELS: Record<string, string> = {
  macrs3: "3-yr MACRS",
  macrs_3yr: "3-yr MACRS",
  macrs5: "5-yr MACRS",
  macrs_5yr: "5-yr MACRS",
  macrs7: "7-yr MACRS",
  macrs_7yr: "7-yr MACRS",
  macrs10: "10-yr MACRS (150% DB)",
  macrs_10yr: "10-yr MACRS (150% DB)",
  macrs15: "15-yr MACRS",
  macrs_15yr: "15-yr MACRS",
  macrs20: "20-yr MACRS",
  macrs_20yr: "20-yr MACRS",
  macrs27_5: "27.5-yr Residential",
  macrs39: "39-yr Nonresidential",
  non_depreciable: "Land (non-depreciable)",
  section_179: "Sec. 179 expensed",
};

const PDM_STATE_LABELS: Record<string, string> = {
  in_work: "In work",
  inwork: "In work",
  checked_out: "Checked out",
  pending_approval: "Pending review",
  pending: "Pending review",
  under_review: "Pending review",
  released: "Released",
  obsolete: "Obsolete",
  superseded: "Superseded",
};

const STATUS_LABELS: Record<string, string> = {
  draft: "Draft",
  open: "Open",
  confirmed: "Confirmed",
  ready: "Ready to ship",
  ready_to_ship: "Ready to ship",
  blocked: "Blocked",
  shipped: "Shipped",
  invoiced: "Invoiced",
  closed: "Closed",
  cancelled: "Cancelled",
  canceled: "Cancelled",
  planned: "Planned",
  scheduled: "Scheduled",
  released: "Released",
  in_progress: "Running",
  running: "Running",
  on_hold: "Quality hold",
  quality_hold: "Quality hold",
  completed: "Completed",
  pending_approval: "Pending approval",
  approved: "Approved",
  rejected: "Rejected",
  implemented: "Implemented",
  expedite_requested: "Expedite requested",
  acknowledged: "Acknowledged",
  use_as_is: "Use as is",
  rework: "Rework",
  scrap: "Scrap",
  return_to_vendor: "Return to vendor",
  quarantined: "Quarantined",
  verified: "Verified",
  coc_evidence_missing: "Inspection required",
  coc_ready: "CoC ready",
};

const ACCOUNT_ROLE_LABELS: Record<string, string> = {
  operating_cash: "Operating cash",
  operating_loc: "Operating line of credit",
  accounts_receivable: "Accounts receivable",
  accounts_payable: "Accounts payable",
  inventory_raw: "Raw inventory",
  inventory_wip: "Work in progress",
  inventory_fg: "Finished goods",
  inventory_quarantine: "Quarantined inventory",
  fixed_asset: "Fixed asset",
  accumulated_depreciation: "Accumulated depreciation",
  credit_card: "Credit card",
  contractors_1099: "1099 contractor / vet",
  form_4797_sec1231: "Form 4797 Sec. 1231",
  form_4797_sec1245: "Form 4797 Sec. 1245",
  owner_equity: "Owner equity",
  owner_draw: "Owner draw",
};

function titleizeSlug(raw: string): string {
  const cleaned = raw.trim().replace(/[._-]+/g, " ").replace(/\s+/g, " ").trim();
  if (!cleaned) return "—";
  return cleaned
    .split(" ")
    .map((word) => word.charAt(0).toUpperCase() + word.slice(1).toLowerCase())
    .join(" ");
}

export function formatFuelKind(raw: string | null | undefined): string {
  if (!raw) return "—";
  const key = raw.trim().toLowerCase();
  return FUEL_KIND_LABELS[key] ?? titleizeSlug(raw);
}

export function formatMacrsClass(raw: string | null | undefined): string {
  if (!raw) return "—";
  const key = raw.trim().toLowerCase();
  return MACRS_CLASS_LABELS[key] ?? titleizeSlug(raw);
}

export function formatPdmState(raw: string | null | undefined): string {
  if (!raw) return "In work";
  const key = raw.trim().toLowerCase();
  return PDM_STATE_LABELS[key] ?? titleizeSlug(raw);
}

export function formatAccountRole(raw: string | null | undefined): string {
  if (!raw) return "—";
  const key = raw.trim().toLowerCase();
  return ACCOUNT_ROLE_LABELS[key] ?? titleizeSlug(raw);
}

export function formatStatusLabel(raw: string | null | undefined): string {
  if (!raw) return "—";
  const key = raw.trim().toLowerCase();
  return STATUS_LABELS[key] ?? titleizeSlug(raw);
}

export function formatEnumLabel(raw: string | null | undefined): string {
  if (!raw) return "—";
  const key = raw.trim().toLowerCase();
  return (
    FUEL_KIND_LABELS[key] ??
    MACRS_CLASS_LABELS[key] ??
    PDM_STATE_LABELS[key] ??
    STATUS_LABELS[key] ??
    ACCOUNT_ROLE_LABELS[key] ??
    titleizeSlug(raw)
  );
}
