/**
 * Shared workspace records.
 */

export type BomcadArea = "engineering" | "operations" | "work" | "books";
export type ThemeMode = "light" | "dark";
export type DensityMode = "comfortable" | "dense";
export type UnitDisplayMode = "dual" | "in" | "mm";

/**
 * Server-computed per-tenant capabilities emitted by `GET /api/auth/me`
 * (mirrors `crates/erp-core/src/rbac.rs::CapabilityMap`).
 */
export interface CapabilityMap {
  is_admin: boolean;
  is_agent: boolean;
  can_read_all: boolean;
  can_write_draft: boolean;
  can_edit_engineering_master: boolean;
  can_edit_planning_params: boolean;
  can_manage_procurement: boolean;
  can_manage_finance_master: boolean;
  can_manage_quality: boolean;
  can_post_stock: boolean;
  can_adjust_stock: boolean;
  can_release_production: boolean;
  can_approve_po: boolean;
  can_approve_eco: boolean;
  can_review_eco: boolean;
  can_write_sales: boolean;
  can_configure_quote: boolean;
  can_post_invoice: boolean;
  can_collect_payment: boolean;
  can_override_price: boolean;
  can_post_journal: boolean;
  can_close_period: boolean;
  can_export_financials: boolean;
  can_download_backup: boolean;
  can_restore_backup: boolean;
  can_manage_members: boolean;
  can_manage_agents: boolean;
  can_manage_credit_and_blocks: boolean;
  can_create_draft_po: boolean;
  can_create_requisition: boolean;
}

export interface AuthTenantMembership {
  tenant_slug: string;
  roles: string[];
  effective_permissions?: string[];
  capabilities?: Partial<CapabilityMap>;
}

export const FULL_CAPABILITIES: CapabilityMap = {
  is_admin: true,
  is_agent: false,
  can_read_all: true,
  can_write_draft: true,
  can_edit_engineering_master: true,
  can_edit_planning_params: true,
  can_manage_procurement: true,
  can_manage_finance_master: true,
  can_manage_quality: true,
  can_post_stock: true,
  can_adjust_stock: true,
  can_release_production: true,
  can_approve_po: true,
  can_approve_eco: true,
  can_review_eco: true,
  can_write_sales: true,
  can_configure_quote: true,
  can_post_invoice: true,
  can_collect_payment: true,
  can_override_price: true,
  can_post_journal: true,
  can_close_period: true,
  can_export_financials: true,
  can_download_backup: true,
  can_restore_backup: true,
  can_manage_members: true,
  can_manage_agents: true,
  can_manage_credit_and_blocks: true,
  can_create_draft_po: true,
  can_create_requisition: true,
};

export const READ_ONLY_CAPABILITIES: CapabilityMap = {
  is_admin: false,
  is_agent: false,
  can_read_all: true,
  can_write_draft: false,
  can_edit_engineering_master: false,
  can_edit_planning_params: false,
  can_manage_procurement: false,
  can_manage_finance_master: false,
  can_manage_quality: false,
  can_post_stock: false,
  can_adjust_stock: false,
  can_release_production: false,
  can_approve_po: false,
  can_approve_eco: false,
  can_review_eco: false,
  can_write_sales: false,
  can_configure_quote: false,
  can_post_invoice: false,
  can_collect_payment: false,
  can_override_price: false,
  can_post_journal: false,
  can_close_period: false,
  can_export_financials: false,
  can_download_backup: false,
  can_restore_backup: false,
  can_manage_members: false,
  can_manage_agents: false,
  can_manage_credit_and_blocks: false,
  can_create_draft_po: false,
  can_create_requisition: false,
};

export function normalizeCapabilityMap(
  raw?: Partial<CapabilityMap> | null,
  fallback: CapabilityMap = FULL_CAPABILITIES,
): CapabilityMap {
  if (!raw) return fallback;
  return {
    ...READ_ONLY_CAPABILITIES,
    ...raw,
  };
}

export type BusinessProfile =
  | "ag_farm"
  | "local_service"
  | "smb_general"
  | "hardware_d2c"
  | "cnc_job_shop"
  | "enterprise_mfg";

export const BUSINESS_PROFILE_META: Record<
  BusinessProfile,
  { label: string; short: string; description: string; coaHighlight: string }
> = {
  ag_farm: {
    label: "Farm / Agriculture (Schedule F)",
    short: "Ag / Schedule F",
    description: "Crop and livestock enterprises, Schedule F accounts, fuel tax credits, and field tracts.",
    coaHighlight: "4100 Crop Sales · 5110 Seed & Fertilizer · 6120 Off-Road Diesel",
  },
  local_service: {
    label: "Local Service",
    short: "Local Service",
    description: "Recurring routes, batch Friday invoicing, offline visit logs, tips, and payroll.",
    coaHighlight: "4000 Service Revenue · 2250 Tips Payable · 2230 Employer Payroll Tax",
  },
  smb_general: {
    label: "General SMB",
    short: "General SMB",
    description: "Double-entry books, invoices, bills, bank reconciliation, checks, 1099s, and CPA exports.",
    coaHighlight: "1100 Checking · 1200 AR · 2000 AP · 2050 Credit Card · 3300 Owner's Draw",
  },
  hardware_d2c: {
    label: "Hardware / D2C Maker",
    short: "Hardware / D2C",
    description: "3D CAD to BOM sync, assembly builds, landed cost, lot traceability, and direct-to-consumer payouts.",
    coaHighlight: "1300 Raw Stock · 1320 WIP · 1350 Finished Goods · 5000 Hardware COGS",
  },
  cnc_job_shop: {
    label: "CNC Job Shop",
    short: "CNC Job Shop",
    description: "Bar-stock remnants, Haas and Fanuc toolpath analysis, AS9102 inspections, quality certificates, and quantity-break quoting.",
    coaHighlight: "1310 Bar Stock & Remnants · 5200 Outside Process · 5410 Direct Labor",
  },
  enterprise_mfg: {
    label: "Enterprise Multi-Plant Manufacturing",
    short: "Enterprise Mfg",
    description: "Multi-plant material planning and capacity scheduling, project stock, multi-entity consolidation, and ERP integrations.",
    coaHighlight: "Intercompany Clearing · Multi-Plant WIP · Variance Accounts · IFRS/GAAP",
  },
};

export type DestinationId =
  // Engineering
  | "eng.parts"
  | "eng.cnc"
  | "eng.materials"
  | "eng.fit"
  | "eng.eco"
  // Operations
  | "ops.overview"
  | "ops.review"
  | "ops.planning"
  | "ops.inventory"
  | "ops.purchasing"
  | "ops.mes"
  | "ops.quality"
  | "ops.sales"
  | "ops.quotes"
  | "ops.escalations"
  | "work.jobs"
  | "work.issues"
  | "work.projects"
  | "ops.master"
  | "ops.integrations"
  // Books
  | "books.overview"
  | "books.money-in"
  | "books.money-out"
  | "books.banking"
  | "books.reports"
  | "books.assets-tax";

export interface DestinationDef {
  id: DestinationId;
  area: BomcadArea;
  label: string;
  shortLabel: string;
  route: string;
  description: string;
  shortcut?: string;
}

export const DESTINATIONS: DestinationDef[] = [
  // Engineering (5)
  {
    id: "eng.parts",
    area: "engineering",
    label: "Parts & 3D",
    shortLabel: "Parts & 3D",
    route: "/engineering/parts",
    description: "Interactive 3D model viewer with dimensions and current stock levels",
    shortcut: "⌥⌘1",
  },
  {
    id: "eng.cnc",
    area: "engineering",
    label: "CNC & G-Code",
    shortLabel: "CNC & G-Code",
    route: "/engineering/cnc",
    description: "Machining feature analysis, stock billet sizing, and Haas or Fanuc toolpaths",
    shortcut: "⌥⌘2",
  },
  {
    id: "eng.materials",
    area: "engineering",
    label: "Materials & BOM",
    shortLabel: "Materials & BOM",
    route: "/engineering/materials",
    description: "Multi-level bills of materials, make-or-buy costing, and stock coverage",
    shortcut: "⌥⌘3",
  },
  {
    id: "eng.fit",
    area: "engineering",
    label: "Fit & Checks",
    shortLabel: "Fit & Checks",
    route: "/engineering/fit",
    description: "Assembly clearance and interference checks, plus toolpath-to-CAD revision checks",
    shortcut: "⌥⌘4",
  },
  {
    id: "eng.eco",
    area: "engineering",
    label: "Changes & ECO",
    shortLabel: "Changes & ECO",
    route: "/engineering/eco",
    description: "3D revision comparison and engineering change impact across work in progress and stock",
    shortcut: "⌥⌘5",
  },
  {
    id: "ops.overview",
    area: "operations",
    label: "Overview",
    shortLabel: "Overview",
    route: "/operations/overview",
    description: "Operations summary, material shortages, shop-floor status, and items awaiting review",
  },
  {
    id: "ops.review",
    area: "operations",
    label: "Approvals",
    shortLabel: "Approvals",
    route: "/operations/review",
    description: "Requests waiting for approval before they post",
  },
  {
    id: "ops.planning",
    area: "operations",
    label: "Planning & MRP",
    shortLabel: "Planning",
    route: "/operations/planning",
    description: "Material supply and demand schedules, planning alerts, work-center capacity, and what-if scenarios",
  },
  {
    id: "ops.inventory",
    area: "operations",
    label: "Parts & Inventory",
    shortLabel: "Parts & Inventory",
    route: "/operations/inventory",
    description: "On-hand, project, and subcontracted stock plus heat-tracked bar-stock remnants",
  },
  {
    id: "ops.purchasing",
    area: "operations",
    label: "Purchasing",
    shortLabel: "Purchasing",
    route: "/operations/purchasing",
    description: "Purchase orders, requisitions, and the buyer queue",
  },
  {
    id: "ops.mes",
    area: "operations",
    label: "Work Orders & Shop",
    shortLabel: "Work Orders & Shop",
    route: "/operations/mes",
    description: "Work-center time tracking, scrap and rework, job costing, and serial traceability",
  },
  {
    id: "ops.quality",
    area: "operations",
    label: "Quality & Certs",
    shortLabel: "Quality & Certs",
    route: "/operations/quality",
    description: "Certificate of Conformance checks, gauge calibration, AS9102 inspections, and cert packets",
  },
  {
    id: "ops.sales",
    area: "operations",
    label: "Sales orders",
    shortLabel: "Sales orders",
    route: "/operations/orders",
    description: "Customer orders, stock, requested dates and shipments",
  },
  {
    id: "ops.quotes",
    area: "operations",
    label: "Quotes",
    shortLabel: "Quotes",
    route: "/operations/quotes",
    description: "Prepare a customer quote, check pricing and convert an accepted quote into an order",
  },
  {
    id: "ops.escalations",
    area: "operations",
    label: "Escalations",
    shortLabel: "Escalations",
    route: "/operations/escalations",
    description: "Holds and questions routed between finance, engineering, operations, quality, and sales",
  },
  {
    id: "work.jobs",
    area: "work",
    label: "Jobs",
    shortLabel: "Jobs",
    route: "/work/jobs",
    description: "Schedule visits, resolve problems and review work ready to bill",
  },
  {
    id: "work.issues",
    area: "work",
    label: "Ticket board",
    shortLabel: "Ticket board",
    route: "/work/issues",
    description: "Track tasks and tickets on boards, plan a sprint or review the backlog",
  },
  {
    id: "work.projects",
    area: "work",
    label: "Projects",
    shortLabel: "Projects",
    route: "/work/projects",
    description: "See the work, ownership and outstanding issues in a project",
  },
  {
    id: "ops.master",
    area: "operations",
    label: "Master Data",
    shortLabel: "Master Data",
    route: "/operations/master",
    description: "Manage companies, plants, items, customers, vendors, and chart of accounts",
  },
  {
    id: "ops.integrations",
    area: "operations",
    label: "Integrations & Import",
    shortLabel: "Integrations",
    route: "/operations/integrations",
    description: "External integrations, webhooks, QuickBooks import, and ERP data migration",
  },
  // Books (6)
  {
    id: "books.overview",
    area: "books",
    label: "Overview",
    shortLabel: "Overview",
    route: "/books/overview",
    description: "Cash position, receivables and payables summary, net income, and field visit logs",
  },
  {
    id: "books.money-in",
    area: "books",
    label: "Money In",
    shortLabel: "Money In",
    route: "/books/money-in",
    description: "Estimates, invoices, batch Friday billing, credit memos, and recurring route visits",
  },
  {
    id: "books.money-out",
    area: "books",
    label: "Money Out",
    shortLabel: "Money Out",
    route: "/books/money-out",
    description: "Vendor bills, receipt uploads, printable voucher checks, purchase orders, landed cost, and 1099s",
  },
  {
    id: "books.banking",
    area: "books",
    label: "Checkbook & Bank",
    shortLabel: "Checkbook & Bank",
    route: "/books/banking",
    description: "Bank statement import, deposit batches, payee rules, split transactions, and reconciliation",
  },
  {
    id: "books.reports",
    area: "books",
    label: "Reports & CPA",
    shortLabel: "Reports & CPA",
    route: "/books/reports",
    description: "Cash and accrual Profit & Loss, Balance Sheet, departmental P&L, and CPA export packs",
  },
  {
    id: "books.assets-tax",
    area: "books",
    label: "Assets, Loans & Tax",
    shortLabel: "Assets & Tax",
    route: "/books/assets-tax",
    description: "Fixed assets and depreciation, loans and credit lines, payroll liabilities, and US sales tax",
  },
];

export type StatusTone = "green" | "red" | "orange" | "amber" | "blue" | "teal" | "neutral";

export interface InspectorProperty {
  label: string;
  value: string;
  mono?: boolean;
  tone?: StatusTone;
}

export interface InspectorSection {
  title: string;
  items: InspectorProperty[];
  actions?: { label: string; onClick: () => void }[];
}

export interface SapSourceLineage {
  sourceTable: string;
  sapKey: string;
  mandt?: string;
  scalingNote?: string;
  zzExtensions?: Record<string, string>;
  rawColumnCount?: number;
}

export interface HanaSandboxDelta {
  id: string;
  entity: string;
  recordId: string;
  action: string;
  detail: string;
  timestamp: string;
}

export interface InspectedRecord {
  id: string;
  kind: string;
  area: BomcadArea;
  title: string;
  subtitle?: string;
  status?: {
    label: string;
    tone: StatusTone;
  };
  deepLink: string;
  version?: number;
  updatedAt?: string;
  sections: InspectorSection[];
  sapLineage?: SapSourceLineage;
  hanaLineageRef?: {
    entity: string;
    id: string;
  };
}

export interface HanaTenantMeta {
  active: boolean;
  sid: string;
  mandt: string;
  schema: string;
  piiMasked: boolean;
  asOfDate: string;
  companies: string[];
  plants: string[];
  tablesDiscovered?: number;
  tablesImported?: number;
}

export interface SeedSampleTenantRequest {
  sample: BusinessProfile;
  slug?: string;
  legal_name?: string;
  reuse_existing?: boolean;
}

export interface SeedSampleTenantResponse {
  slug: string;
  legal_name?: string;
  business_profile?: BusinessProfile | string;
  reused?: boolean;
  coa_accounts_seeded?: number;
  health?: TenantSummary;
  [key: string]: unknown;
}

export interface TenantSummary {
  slug: string;
  legal_name?: string;
  business_profile: BusinessProfile | string | null;
  schema_version: number;
  last_seq: number;
  event_count: number;
  companies: string[];
  wal_mode: boolean;
  reader_pool_size: number;
  has_hana_sandbox?: boolean;
}

export interface VerificationCheck {
  id: string;
  label: string;
  passed: boolean;
  summary: string;
  count: number;
  issues: string[];
}

export interface WorkspaceVerificationReport {
  passed: boolean;
  company_code: string;
  company_name: string;
  currency: string;
  verified_at: string;
  bomcad_version: string;
  event_count: number;
  latest_seq: number;
  closed_periods: string[];
  audit_digest_sha256: string;
  checks: VerificationCheck[];
}

export const MASTER_ENTITY_KINDS = [
  { slug: "companies", label: "Companies", group: "Organization" },
  { slug: "plants", label: "Plants", group: "Organization" },
  { slug: "bins", label: "Warehouse Bins", group: "Organization" },
  { slug: "customers", label: "Customers", group: "Partners" },
  { slug: "vendors", label: "Vendors", group: "Partners" },
  { slug: "items", label: "Items / Parts", group: "Catalog" },
  { slug: "service-items", label: "Service Items", group: "Catalog" },
  { slug: "boms", label: "BOMs", group: "Engineering" },
  { slug: "routings", label: "Routings", group: "Engineering" },
  { slug: "work-centers", label: "Work Centers", group: "Engineering" },
  { slug: "sales-orders", label: "Sales Orders", group: "Commercial" },
  { slug: "quotes", label: "Quotes & Estimates", group: "Commercial" },
  { slug: "work-orders", label: "Work Orders", group: "Production" },
  { slug: "purchase-orders", label: "Purchase Orders", group: "Procurement" },
  { slug: "requisitions", label: "Purchase Requisitions", group: "Procurement" },
  { slug: "planned-orders", label: "Planned Orders", group: "Planning" },
  { slug: "fixed-assets", label: "Fixed Assets", group: "Finance" },
  { slug: "loans", label: "Loans & LOC", group: "Finance" },
  { slug: "tax-profiles", label: "Tax Profiles", group: "Finance" },
  { slug: "recurring-schedules", label: "Recurring Schedules", group: "Finance" },
  { slug: "bank-connections", label: "Bank Connections", group: "Finance" },
] as const;

export type MasterEntitySlug = (typeof MASTER_ENTITY_KINDS)[number]["slug"];

// ============================================================================
// Canonical 21 Master Entity Types (mirrors `crates/master/src/types.rs`)
// ============================================================================

export type EntityKind =
  | "company"
  | "plant"
  | "warehouse_bin"
  | "customer"
  | "vendor"
  | "item"
  | "service_item"
  | "bom"
  | "routing"
  | "work_center"
  | "sales_order"
  | "quote_estimate"
  | "work_order"
  | "purchase_order"
  | "purchase_requisition"
  | "planned_order"
  | "fixed_asset"
  | "loan"
  | "tax_profile"
  | "recurring_schedule"
  | "bank_connection";

export interface PostalAddress {
  street: string;
  street2?: string;
  city: string;
  state: string;
  postal_code: string;
  country_iso2: string;
}

export interface CompanyRecord {
  company_code: string;
  legal_name: string;
  business_profile: BusinessProfile;
  base_currency: string;
  fiscal_year_start_month?: number;
  tax_id?: string;
  street?: string;
  city?: string;
  state?: string;
  postal_code?: string;
  country_iso2?: string;
  phone?: string;
  email?: string;
  website?: string;
  remit_to_note?: string;
  logo_base64?: string;
  show_barcode?: boolean;
  multi_entity_group_id?: string;
}

export interface PlantRecord {
  plant_id: string;
  company: string;
  name: string;
  address?: PostalAddress;
  country_iso2: string;
  timezone: string;
  calendar_code: string;
}

export type AbcClass = "A" | "B" | "C";

export interface WarehouseBinRecord {
  id: string;
  company: string;
  plant_id: string;
  sloc: string;
  zone?: string;
  bin_code: string;
  barcode?: string;
  max_weight_kg?: string;
  abc_class?: AbcClass;
  active?: boolean;
}

export interface CustomerProperty {
  property_id: string;
  label: string;
  street?: string;
  city?: string;
  state?: string;
  postal_code?: string;
  lot_sqft?: string;
  gate_code?: string;
  dog_warning?: boolean;
  mowing_height_in?: string;
  tax_zone?: string;
  notes?: string;
}

export interface CrmActivity {
  id: string;
  customer_id: string;
  customer_name?: string;
  kind: string;
  subject: string;
  summary?: string;
  outcome?: string | null;
  contact_name?: string | null;
  contact_email?: string | null;
  contact_phone?: string | null;
  mailto_href?: string | null;
  tel_href?: string | null;
  occurred_at?: string;
  follow_up_due_date?: string | null;
  follow_up_completed?: boolean;
  is_overdue?: boolean;
}

export interface CustomerContactRecord {
  id: string;
  name: string;
  role?: string;
  email?: string;
  phone?: string;
  is_primary?: boolean;
}

export type CustomerTier =
  | "Standard"
  | "Silver"
  | "Gold"
  | "Platinum"
  | "Distributor"
  | "OEM"
  | "Intercompany";

export const CUSTOMER_TIERS: readonly CustomerTier[] = [
  "Standard",
  "Silver",
  "Gold",
  "Platinum",
  "Distributor",
  "OEM",
  "Intercompany",
] as const;

export const CUSTOMER_TIER_OPTIONS: ReadonlyArray<{ value: CustomerTier; label: string }> = [
  { value: "Standard", label: "Standard" },
  { value: "Silver", label: "Silver / Preferred" },
  { value: "Gold", label: "Gold" },
  { value: "Platinum", label: "Platinum / VIP" },
  { value: "Distributor", label: "Distributor" },
  { value: "OEM", label: "OEM" },
  { value: "Intercompany", label: "Intercompany" },
];

export interface CustomerRecord {
  id: string;
  company: string;
  code: string;
  name: string;
  email?: string;
  phone?: string;
  sms_opt_in?: boolean;
  billing_address?: PostalAddress;
  shipping_address?: PostalAddress;
  payment_terms_days?: number;
  credit_limit?: string;
  tax_exempt?: boolean;
  exemption_cert_no?: string;
  saved_payment_ref?: string;
  properties?: CustomerProperty[];
  credit_hold?: boolean;
  delivery_block?: string | null;
  billing_block?: string | null;
  contacts?: CustomerContactRecord[];
  customer_tier?: CustomerTier | string | null;
  price_list_id?: string | null;
}

export type Form1099Type = "none" | "nec" | "misc_rent";

export interface VendorRecord {
  id: string;
  company: string;
  code: string;
  name: string;
  email?: string;
  phone?: string;
  address?: PostalAddress;
  currency: string;
  payment_terms_days?: number;
  tax_id_tin?: string;
  legal_entity_type?: string;
  track_1099?: boolean;
  form_1099_type?: Form1099Type;
  default_expense_account?: string;
  is_subcontractor?: boolean;
  intercompany_partner?: string;
}

export type ItemKind =
  | "manufactured"
  | "purchased"
  | "raw_bar_stock"
  | "service"
  | "non_inventory"
  | "phantom";

export interface UomConversion {
  from_unit: string;
  to_unit: string;
  factor: string;
  alloy?: string;
  density_lb_per_in3?: string;
  cross_section_in2?: string;
  saw_kerf_in?: string;
}

export type MrpType = "PD" | "VB" | "ND";
export type PlanningStrategy = "10" | "20" | "40";
export type MrpLotSizing = "EX" | "FX" | "HB" | "MB" | "WB" | "PK";
export type SpecialProcurement = "none" | "subcontract30" | "sto_transfer40" | "phantom50";

export interface PirBreak {
  min_qty: string;
  unit_price_6dp: string;
  currency: string;
  lead_time_days?: number;
}

export interface PlantMrpSettings {
  mrp_type?: MrpType;
  mrp_controller?: string;
  planning_strategy?: PlanningStrategy;
  lot_sizing?: MrpLotSizing;
  fixed_lot_size?: string;
  min_lot_size?: string;
  max_lot_size?: string;
  max_stock_level?: string;
  reorder_point?: string;
  rounding_value?: string;
  planning_calendar?: string | null;
  safety_stock?: string;
  safety_time_days?: number;
  gr_processing_days?: number;
  planning_time_fence_days?: number;
  lead_time_days?: number;
  assembly_scrap_pct?: string;
  special_procurement?: SpecialProcurement;
  source_plant?: string;
  discontinuation_date?: string;
  followup_item_id?: string;
  approved_substitutes?: string[];
  preferred_vendor_id?: string;
  pir_price_breaks?: PirBreak[];
  purchasing_group?: string | null;
  procurement_type?: string | null;
  material_status?: string | null;
  in_house_production_days?: number | null;
  planned_delivery_days?: number | null;
  consumption_mode?: string | null;
  bwd_consumption_days?: number | null;
  fwd_consumption_days?: number | null;
  availability_check?: string | null;
  individual_collective?: string | null;
  require_mtr_cert?: boolean;
  bom_selection_method?: string | null;
}

export interface ItemRecord {
  id: string;
  company: string;
  sku: string;
  name: string;
  description?: string;
  kind: ItemKind;
  base_unit: string;
  uom_conversions?: UomConversion[];
  standard_unit_cost_6dp: string;
  default_sell_price: string;
  revenue_account?: string;
  cogs_account?: string;
  inventory_account?: string;
  service_tax_category?: string;
  cad_part_id?: string;
  cad_file?: string;
  cad_digest?: string;
  plant_mrp?: Record<string, PlantMrpSettings>;
}

export type ServiceRateKind = "hourly" | "flat" | "per_unit";

export interface ServiceItemRecord {
  id: string;
  company: string;
  code: string;
  name: string;
  description?: string;
  rate_kind: ServiceRateKind;
  rate: string;
  unit: string;
  default_crew_duration_minutes?: number;
  taxable_by_default?: boolean;
  service_tax_category?: string;
  revenue_account?: string;
}

export interface BomLineRecord {
  component_item_id: string;
  qty_per: string;
  unit: string;
  component_scrap_pct?: string;
  is_phantom?: boolean;
  operation_seq?: number;
  is_optional?: boolean;
  valid_from?: string;
  valid_to?: string;
  alt_item_group?: string;
  usage_probability_pct?: string;
  fixed_qty?: boolean;
  is_by_product?: boolean;
}

export interface BomRecord {
  id: string;
  company: string;
  plant_id: string;
  parent_item_id: string;
  revision: string;
  alt_bom?: string;
  valid_from?: string;
  valid_to?: string;
  base_qty: string;
  lines: BomLineRecord[];
}

export interface RoutingOpRecord {
  op_seq: number;
  name: string;
  work_center_id: string;
  setup_minutes: string;
  run_minutes_per_unit: string;
  is_outside_process?: boolean;
  subcontract_vendor_id?: string;
  outside_min_lot_charge?: string;
  outside_per_unit_charge?: string;
  inspection_plan_id?: string;
}

export interface RoutingRecord {
  id: string;
  company: string;
  plant_id: string;
  item_id: string;
  revision: string;
  ops: RoutingOpRecord[];
}

export interface WorkCenterRecord {
  id: string;
  company: string;
  plant_id: string;
  code: string;
  name: string;
  daily_capacity_minutes: number;
  shifts_per_day: number;
  labor_rate_per_hr: string;
  machine_overhead_rate_per_hr: string;
  alternate_wc_id?: string;
  equipment_ids?: string[];
}

export type SalesOrderStatus =
  | "draft"
  | "confirmed"
  | "in_production"
  | "partially_shipped"
  | "shipped"
  | "invoiced"
  | "closed"
  | "cancelled";

export interface SalesOrderLineRecord {
  line_no: number;
  item_id: string;
  description: string;
  qty_ordered: string;
  qty_shipped?: string;
  unit: string;
  unit_price: string;
  requested_date?: string;
  wbs_id?: string;
  configuration_json?: Record<string, unknown> | null;
  configured_sku?: string | null;
  configured_file_id?: string | null;
  is_configured_mto?: boolean;
  configured_bom_json?: Record<string, unknown> | null;
  configured_routing_json?: Record<string, unknown> | null;
}

export interface SalesOrderNoteRecord {
  id: string;
  created_at: string;
  author: string;
  department?: string;
  kind: "note" | "escalation" | "workaround" | string;
  body: string;
  resolved: boolean;
  status?: "open" | "in_progress" | "waiting_on_customer" | "resolved" | string;
  assignee?: string;
  priority?: "low" | "normal" | "high" | "critical" | string;
  linked_blocker_code?: string;
  workaround_summary?: string;
  proposal_id?: string;
}

export interface SalesOrderRecord {
  id: string;
  company: string;
  plant_id: string;
  customer_id: string;
  customer_po?: string;
  order_date: string;
  requested_date?: string;
  currency: string;
  payment_terms_days?: number;
  bill_to?: PostalAddress;
  ship_to?: PostalAddress;
  status?: SalesOrderStatus;
  lines: SalesOrderLineRecord[];
  delivery_block?: string | null;
  billing_block?: string | null;
  credit_status?: "ok" | "blocked" | "released" | string | null;
  notes?: SalesOrderNoteRecord[];
}

export type QuoteMode = "standard_lines" | "mutually_exclusive_qty_breaks";
export type QuoteStatus = "draft" | "sent" | "approved" | "converted" | "declined";

export interface QuoteLineRecord {
  line_no: number;
  item_id?: string;
  description: string;
  qty: string;
  unit: string;
  unit_price: string;
  line_total: string;
  taxable?: boolean;
  configuration_json?: Record<string, unknown> | null;
  configured_sku?: string | null;
  configured_file_id?: string | null;
  is_configured_mto?: boolean;
  configured_bom_json?: Record<string, unknown> | null;
  configured_routing_json?: Record<string, unknown> | null;
}

export interface QuoteQtyBreakOption {
  option_id: string;
  label: string;
  qty: string;
  setup_fee?: string;
  unit_price: string;
  total_price: string;
  lead_time_days?: number;
  selected?: boolean;
  batch?: QuoteLineRecord;
}

export interface QuoteEstimateRecord {
  id: string;
  company: string;
  customer_id: string;
  quote_date: string;
  valid_until?: string;
  title: string;
  mode?: QuoteMode;
  lines?: QuoteLineRecord[];
  qty_options?: QuoteQtyBreakOption[];
  tax_amount?: string;
  status?: QuoteStatus;
  converted_invoice_ids?: string[];
  converted_so_id?: string;
  approval_token?: string;
  approved_at?: string;
  notes?: string;
}

export type WorkOrderStatus =
  | "planned"
  | "released"
  | "in_progress"
  | "on_hold"
  | "completed"
  | "closed"
  | "cancelled";

export interface WorkOrderComponentRecord {
  part_id: string;
  qty_fixed?: string;
  description: string;
  qty_required: string;
  qty_issued?: string;
  unit: string;
}

export interface WorkOrderRecord {
  id: string;
  company: string;
  plant_id: string;
  item_id: string;
  revision: string;
  qty_ordered: string;
  qty_completed?: string;
  qty_scrapped?: string;
  qty_remake?: string;
  sales_order_id?: string;
  wbs_id?: string;
  bom_id?: string;
  routing_id?: string;
  start_date: string;
  due_date: string;
  status?: WorkOrderStatus;
  cad_commit?: string;
  quoted_total?: string;
  actual_material_cost?: string;
  actual_labor_cost?: string;
  actual_overhead_cost?: string;
  actual_outside_cost?: string;
  actual_scrap_cost?: string;
  priority?: string;
  is_rush?: boolean;
  components?: WorkOrderComponentRecord[];
}

export type PurchaseOrderStatus =
  | "draft"
  | "issued"
  | "partially_received"
  | "received"
  | "closed"
  | "cancelled";

export interface PoLineRecord {
  line_no: number;
  item_id: string;
  description: string;
  unit_cost: string;
  unit: string;
  qty_ordered: string;
  qty_received?: string;
  require_mtr_cert?: boolean;
  item_category?: "stock" | "non_stock" | "service" | string;
  expense_account?: string;
  cost_center?: string;
  vendor_promise_date?: string;
  work_order_id?: string;
  wbs_id?: string;
  required_date?: string;
  vendor_confirmed_date?: string;
}

export interface PoExpediteNoteRecord {
  id: string;
  created_at: string;
  author: string;
  note: string;
  confirmed_date?: string;
  status?: string;
}

export interface PurchaseOrderRecord {
  id: string;
  company: string;
  plant_id: string;
  vendor_id: string;
  order_date: string;
  expected_date?: string;
  currency: string;
  is_subcontract?: boolean;
  parent_wo_id?: string;
  status?: PurchaseOrderStatus;
  lines: PoLineRecord[];
  required_date?: string;
  vendor_confirmed_date?: string;
  vendor_ack_status?: "unconfirmed" | "confirmed" | "expedited" | "in_transit" | "at_risk" | string;
  carrier?: string;
  tracking_number?: string;
  expedite_notes?: PoExpediteNoteRecord[];
}

export type PurchaseRequisitionStatus =
  | "open"
  | "approved"
  | "converted"
  | "rejected"
  | "cancelled";

export interface PurchaseRequisitionRecord {
  id: string;
  company: string;
  plant_id: string;
  item_id: string;
  qty: string;
  unit: string;
  needed_date: string;
  source_planned_order_id?: string;
  preferred_vendor_id?: string;
  buyer?: string;
  status?: PurchaseRequisitionStatus;
  converted_po_id?: string;
  item_category?: "stock" | "non_stock" | "service" | string;
  description?: string | null;
  expense_account?: string | null;
  cost_center?: string | null;
  work_order_id?: string | null;
  estimated_unit_cost?: string | null;
  currency?: string | null;
}

export type PlannedOrderKind = "make" | "buy" | "transfer" | "subcontract";
export type PlannedOrderStatus = "planned" | "firmed" | "converted" | "cancelled";

export interface PlannedOrderRecord {
  id: string;
  company: string;
  plant_id: string;
  part_id: string;
  segment?: string;
  kind: PlannedOrderKind;
  qty: string;
  start_date: string;
  due_date: string;
  firmed?: boolean;
  root_pegging_ref?: string;
  source_plant?: string;
  status?: PlannedOrderStatus;
  converted_ref?: string;
}

export type DepreciationMethod =
  | "straight_line"
  | "macrs3"
  | "macrs5"
  | "macrs7"
  | "macrs10"
  | "macrs15"
  | "macrs20"
  | "macrs27_5"
  | "macrs39"
  | "section179";

export type LivestockClass =
  | "none"
  | "raised_breeding"
  | "purchased_breeding"
  | "feeder_resale";

export type FixedAssetStatus = "in_service" | "fully_depreciated" | "disposed" | "idle";

export interface FixedAssetRecord {
  id: string;
  company: string;
  asset_tag: string;
  name: string;
  category: string;
  serial_no?: string;
  in_service_date: string;
  cost_basis: string;
  salvage_value?: string;
  accumulated_depreciation?: string;
  asset_account: string;
  accum_depr_account: string;
  depr_expense_account: string;
  depreciation_method: DepreciationMethod;
  livestock_class?: LivestockClass;
  enterprise_tag?: string;
  disposed_date?: string;
  disposal_proceeds?: string;
  status?: FixedAssetStatus;
}

export type LoanKind = "term_loan" | "operating_loc";
export type PaymentFrequency = "monthly" | "quarterly" | "semi_annual" | "annual" | "on_demand";
export type LoanStatus = "active" | "paid_off" | "refinanced" | "closed";

export interface LoanRecord {
  id: string;
  company: string;
  lender_vendor_id?: string;
  name: string;
  kind: LoanKind;
  liability_account: string;
  interest_expense_account: string;
  original_principal: string;
  current_balance: string;
  credit_limit?: string;
  annual_interest_rate_pct: string;
  origination_date: string;
  maturity_date?: string;
  payment_frequency?: PaymentFrequency;
  status?: LoanStatus;
}

export type TaxFilingFrequency = "monthly" | "quarterly" | "semi_annual" | "annual";

export interface TaxRateOverride {
  jurisdiction: string;
  label: string;
  rate: string;
  effective_from?: string;
  effective_to?: string;
}

export interface ExemptionCertRecord {
  cert_no: string;
  customer_id: string;
  state: string;
  reason: string;
  issued_date?: string;
  expires_date?: string;
}

export interface TaxProfileRecord {
  id: string;
  company: string;
  nexus_states?: string[];
  filing_frequency?: TaxFilingFrequency;
  default_origin_state: string;
  default_origin_zip: string;
  custom_rate_overrides?: TaxRateOverride[];
  service_taxability_overrides?: Record<string, boolean>;
  exemption_certs?: ExemptionCertRecord[];
}

export type RecurringScheduleKind = "invoice" | "bill" | "journal" | "service_job";
export type RecurringCadence = "weekly" | "biweekly" | "monthly" | "quarterly" | "annual";

export interface RecurringScheduleRecord {
  id: string;
  company: string;
  schedule_kind: RecurringScheduleKind;
  name: string;
  customer_id?: string;
  property_id?: string;
  vendor_id?: string;
  cadence: RecurringCadence;
  day_of_week_or_month: number;
  next_run_date: string;
  end_date?: string;
  auto_send?: boolean;
  auto_charge?: boolean;
  template_json?: Record<string, unknown>;
  active?: boolean;
}

export type BankAccountKind = "checking" | "savings" | "credit_card" | "operating_loc" | "loan";
export type BankFeedProvider = "manual_csv_ofx" | "plaid" | "teller";

export interface PayeeRule {
  rule_id: string;
  match_contains: string;
  target_account: string;
  vendor_id?: string;
  customer_id?: string;
  memo_template?: string;
  auto_apply?: boolean;
}

export interface BankConnectionRecord {
  id: string;
  company: string;
  account_code: string;
  institution_name: string;
  account_mask: string;
  account_kind: BankAccountKind;
  provider?: BankFeedProvider;
  invert_ofx_signs?: boolean;
  last_synced_cursor?: string;
  last_synced_at?: string;
  payee_rules?: PayeeRule[];
}

export interface MasterEntityRecordMap {
  companies: CompanyRecord;
  plants: PlantRecord;
  bins: WarehouseBinRecord;
  customers: CustomerRecord;
  vendors: VendorRecord;
  items: ItemRecord;
  "service-items": ServiceItemRecord;
  boms: BomRecord;
  routings: RoutingRecord;
  "work-centers": WorkCenterRecord;
  "sales-orders": SalesOrderRecord;
  quotes: QuoteEstimateRecord;
  "work-orders": WorkOrderRecord;
  "purchase-orders": PurchaseOrderRecord;
  requisitions: PurchaseRequisitionRecord;
  "planned-orders": PlannedOrderRecord;
  "fixed-assets": FixedAssetRecord;
  loans: LoanRecord;
  "tax-profiles": TaxProfileRecord;
  "recurring-schedules": RecurringScheduleRecord;
  "bank-connections": BankConnectionRecord;
}

// ============================================================================
// Pinned Cross-Stack Wire Contracts (C1–C14 & Section 5)
// ============================================================================

/** Exact Rust `bomcad_erp_core::Money` wire representation. */
export interface MoneyDto {
  amount: string;
  currency: string;
}

/** C1: Exact Rust `LandedCostCharge` (`crates/procure/src/landed.rs:56-67`). */
export type AllocationBasis = "by_value" | "by_weight" | "by_quantity";

export type LandedCostType =
  | "freight"
  | "customs_duty"
  | "tariff"
  | "brokerage"
  | "insurance"
  | "handling";

export interface LandedCostCharge {
  id: string;
  cost_type: LandedCostType;
  description: string;
  amount: MoneyDto;
  basis: AllocationBasis;
  vendor_id?: string;
  credit_account?: string;
}

export interface LandedCostRequest {
  company?: string;
  po_id: string;
  gr_id: string;
  posting_date?: string;
  charges: LandedCostCharge[];
}

/** C2: Exact Rust `PayrollRegisterImportV2Request` (`crates/books/src/tax_payroll.rs:587-656`). */
export interface PayrollLineV2Input {
  cost_center: string;
  gross_wages: string;
  employer_taxes: string;
  employee_withholdings: string;
  net_pay: string;
  is_h2a_exempt?: boolean;
  h2a_exempt_wages?: string;
  enterprise_tag?: string;
}

export interface PayrollRegisterImportV2Request {
  batch_id: string;
  provider_name?: string;
  pay_period_start: string;
  pay_period_end: string;
  posting_date: string;
  bank_account?: string;
  lines: PayrollLineV2Input[];
  tax_remittance_date?: string;
  payroll_form?: "941" | "943";
  is_agricultural_form_943?: boolean;
}

/** A company's name, address and logo as its documents print them. */
export interface CompanyBrandingDto {
  legal_name: string;
  dba_name?: string;
  street?: string;
  city?: string;
  state?: string;
  postal_code?: string;
  country_iso2?: string;
  phone?: string;
  email?: string;
  website?: string;
  tax_id?: string;
  remit_to_note?: string;
  logo_base64?: string;
  show_barcode?: boolean;
}

/** C6: Exact Rust `WriteCheckV2Request` (`crates/books/src/checks.rs`). */
export interface CheckSplitLineDto {
  account_code: string;
  amount: string;
  memo?: string;
  dimensions?: Record<string, string>;
}

export interface CheckBillApplicationDto {
  bill_id: string;
  amount?: string;
}

export interface WriteCheckV2Request {
  issue_method: "handwritten" | "queued";
  check_id?: string;
  check_number?: string;
  bank_account_code?: string;
  date: string;
  payee_vendor_id?: string;
  payee_name: string;
  memo?: string;
  lines?: CheckSplitLineDto[];
  apply_to_bills?: CheckBillApplicationDto[];
  apply_to_bill_ids?: string[];
}

/** C7: Exact Rust `VisitAddOnLine` & visit photo attachment (`crates/books/src/crm_service.rs:263-271`). */
export type VisitStatus = "completed" | "skipped_rain" | "skipped_locked_gate";

export interface VisitAddOnLine {
  description: string;
  quantity: string;
  unit_price: string;
  taxable?: boolean;
}

export interface RecordRouteVisitV2Request {
  visit_id: string;
  route_id: string;
  visit_date: string;
  status: VisitStatus;
  add_on_lines?: VisitAddOnLine[];
  crew_id?: string;
  duration_minutes?: number;
  mileage?: string;
  notes?: string;
  idempotency_key?: string;
}

export interface AttachVisitPhotoRequest {
  visit_id: string;
  filename: string;
  mime_type: string;
  content_base64: string;
}

/** C8: Exact Rust `ClockAction` discriminated union (`crates/mes/src/execution.rs:403-520`). */
export type ClockAction =
  | {
      action: "start_setup";
      station_id: string;
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      started_at: string;
      machine_ratio?: string;
    }
  | {
      action: "complete_setup";
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      completed_at: string;
    }
  | {
      action: "start_run";
      station_id: string;
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      started_at: string;
      machine_ratio?: string;
    }
  | {
      action: "start_unattended_spindle";
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      started_at: string;
    }
  | {
      action: "pause";
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      paused_at: string;
      reason: string;
      category?: string;
      reason_code?: string;
      report_breakdown?: boolean;
    }
  | {
      action: "resume";
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      resumed_at: string;
    }
  | {
      action: "complete_operation";
      work_order_id: string;
      routing_step_seq: number;
      parent_serial?: string;
      completed_at: string;
      good_qty: string;
      scrap_qty: string;
      scrap_reason?: string;
      scrap_category?: string;
      scrap_reason_code?: string;
      actual_setup_minutes_override?: string;
      actual_machine_minutes_override?: string;
    };

/** C9: Exact Rust `ImportStatementOptionsRequest` (`crates/books/src/banking.rs:151-181`). */
export interface ImportStatementOptionsRequest {
  account_code: string;
  format: "ofx" | "csv" | "json_lines" | string;
  source_label: string;
  sign_convention?: string;
  statement_id?: string;
  period_start?: string;
  period_end?: string;
  opening_balance?: string;
  closing_balance?: string;
  raw_content?: string;
  lines?: Array<Record<string, unknown>>;
  invert_signs?: boolean;
  csv_column_map?: Record<string, unknown>;
}

/** Supported HANA import source kinds. */
export type HanaSourceKind =
  | "postgres"
  | "http_sql"
  | "sqlite"
  | "csv_dir"
  | "csv_tables"
  | "bkq_fixture";

export interface HanaImportRequest {
  source_kind: HanaSourceKind;
  mandt?: string;
  schema?: string;
  connection_url?: string;
  mask_pii?: boolean;
  as_of_date?: string;
  fiscal_year_from?: number;
  exclude_tables?: string[];
  commit?: boolean;
  source_path?: string;
  tables?: Record<string, string>;
}

// ============================================================================
// Section 5 Pinned DTOs: Files, CAD/ECM, Quality, Ops/Procure/Sales, MRP,
// Finance/Integrations, Proposals/Analyzers, and HANA Extended
// ============================================================================

export type PdmLifecycleState = "in_work" | "pending_approval" | "released" | "obsolete" | string;

export interface UploadTenantFileRequest {
  company?: string;
  filename: string;
  mime_type: string;
  content_base64: string;
  linked_entity_kind?: string;
  linked_entity_id?: string;
  doc_number?: string;
  revision?: string;
  pdm_state?: PdmLifecycleState;
  supersedes_file_id?: string;
  eco_id?: string;
  doc_kind?: string;
}

export interface TenantFileMeta {
  file_id: string;
  company?: string;
  sha256: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  url: string;
  linked_entity_kind?: string;
  linked_entity_id?: string;
  uploaded_by?: string;
  uploaded_at?: string;
  doc_number?: string | null;
  revision?: string | null;
  pdm_state?: PdmLifecycleState;
  checked_out_by?: string | null;
  checked_out_by_name?: string | null;
  checked_out_at?: string | null;
  supersedes_file_id?: string | null;
  eco_id?: string | null;
}

export interface TenantFilesListResponse {
  files: TenantFileMeta[];
}

export interface CadFitRequest {
  file_id?: string;
  scene?: string;
  part_a: string;
  part_b: string;
  min_clearance_mm?: number;
}

export interface CadPrintRequest {
  file_id?: string;
  scene?: string;
  material?: string;
  nozzle_mm?: number;
  layer_height_mm?: number;
  filament_cost_per_kg?: number;
  machine_rate_per_hr?: number;
  parts_per_bed?: number;
}

export interface EcoBomChangeDto {
  action: "add" | "remove" | "change_qty" | "replace_part" | string;
  part_id: string;
  replacement_part_id?: string;
  qty_per?: string | number;
  unit?: string;
  note?: string;
}

export interface EcoRoutingChangeDto {
  action: "add" | "update" | "remove" | string;
  seq: number;
  op_name?: string;
  work_center?: string;
  setup_min?: string | number;
  run_min_per_unit?: string | number;
  instructions?: string;
  note?: string;
}

export interface EcoRecordDto {
  eco_id: string;
  company?: string;
  part_id: string;
  from_rev: string;
  to_rev: string;
  title: string;
  reason?: string;
  process_kind?: "subtractive_cnc" | "additive_fff" | string;
  before_file_id?: string;
  after_file_id?: string;
  affected_op_seq?: number;
  bom_changes?: EcoBomChangeDto[];
  routing_changes?: EcoRoutingChangeDto[];
  effective_date?: string | null;
  held_work_orders?: string[];
  stale_nc_programs?: string[];
  sales_order_id?: string | null;
  customer_id?: string | null;
  wbs_id?: string | null;
  source_ncr_id?: string | null;
  source_capa_id?: string | null;
  workflow_id?: string | null;
  lane?: string | null;
  priority?: string | null;
  assignee?: string | null;
  due_date?: string | null;
  external_issue_key?: string | null;
  drafted_by?: string | null;
  rejected_reason?: string | null;
  changes_requested_note?: string | null;
  status: string;
  created_at?: string;
  approved_at?: string;
  implemented_at?: string;
  [key: string]: unknown;
}

export interface CreateEcoRequest {
  company?: string;
  eco_id?: string;
  part_id: string;
  from_rev: string;
  to_rev: string;
  title: string;
  reason?: string;
  process_kind?: "subtractive_cnc" | "additive_fff" | string;
  before_file_id?: string;
  after_file_id?: string;
  affected_op_seq?: number;
  bom_changes?: EcoBomChangeDto[];
  routing_changes?: EcoRoutingChangeDto[];
  effective_date?: string;
  sales_order_id?: string;
  customer_id?: string;
  wbs_id?: string;
  source_ncr_id?: string;
  source_capa_id?: string;
  workflow_id?: string;
  lane?: string;
  priority?: string;
  assignee?: string;
  due_date?: string;
  external_issue_key?: string;
  wip_op_splits?: Array<Record<string, unknown>>;
}

export interface ImplementEcoRequest {
  company?: string;
  place_mes_hold?: boolean;
  bump_item_rev?: boolean;
  bom_changes?: EcoBomChangeDto[];
  routing_changes?: EcoRoutingChangeDto[];
}

export interface ImplementEcoResponse {
  eco: EcoRecordDto;
  held_work_orders: string[];
  stale_nc_programs: string[];
  updated_item_rev?: string;
}

export interface QualityGaugeDto {
  gauge_id: string;
  name: string;
  serial_no: string;
  calibrated_on: string;
  calibration_due: string;
  status: string;
  [key: string]: unknown;
}

export interface CreateQualityGaugeRequest {
  gauge_id: string;
  name: string;
  serial_no: string;
  calibrated_on: string;
  calibration_due: string;
  status?: string;
}

export interface QualityCharacteristicDto {
  limits?: { minimum: string; maximum: string; unit: string };
  measurement_method?: string | null;
  unit?: string;
  drawing_zone?: string;
  kind?: string;
  id: string;
  label: string;
  nominal_mm: string | number;
  tol_plus_mm: string | number;
  tol_minus_mm: string | number;
}

export interface QualityPlanDto {
  plan_id: string;
  part_id: string;
  revision: string;
  stage?: string;
  characteristics: QualityCharacteristicDto[];
  [key: string]: unknown;
}

export interface QualityCertificateDto {
  ready: boolean;
  reason: string | null;
  code: string | null;
  drawing_plan: QualityPlanDto | null;
  measurement_count: number;
  open_ncr_id: string | null;
}

export interface CreateQualityPlanRequest {
  company?: string;
  plant?: string;
  plan_id?: string;
  part_id: string;
  revision?: string;
  stage?: string;
  title?: string;
  characteristics?: QualityCharacteristicDto[];
  import_from_drawing_file_id?: string;
}

export interface QualityMeasurementDto {
  label?: string;
  nominal_mm?: string;
  tol_plus_mm?: string;
  tol_minus_mm?: string;
  characteristic_id: string;
  gauge_id: string;
  measured_value: string | number;
  unit?: string;
  passed?: boolean;
}

export interface QualityInspectionDto {
  inspection_id: string;
  plan_id: string;
  work_order_id: string;
  part_id: string;
  serial_no?: string;
  inspector_id?: string;
  inspected_at?: string;
  passed?: boolean;
  measurements: QualityMeasurementDto[];
  [key: string]: unknown;
}

export interface CreateQualityInspectionRequest {
  company?: string;
  plant?: string;
  inspection_id?: string;
  plan_id: string;
  work_order_id: string;
  part_id: string;
  serial_no?: string;
  inspector_id?: string;
  inspected_at?: string;
  measurements: QualityMeasurementDto[];
}

export type MrbDispositionKind = "use_as_is" | "rework" | "scrap" | "return_to_vendor" | string;

export interface MrbDispositionDecisionDto {
  disposition: MrbDispositionKind;
  decided_by?: string;
  decided_at?: string;
  rationale?: string;
  concession_approver?: string | null;
  rework_routing_id?: string | null;
  vendor_rma_ref?: string | null;
  financial_impact?: Record<string, unknown> | null;
}

export interface QualityNcrDto {
  ncr_id: string;
  id?: string;
  company?: string;
  plant?: string;
  work_order_id?: string;
  inspection_record_id?: string | null;
  part_id: string;
  revision?: string;
  lot_id?: string | null;
  serial_no?: string | null;
  affected_qty?: string | number | Record<string, unknown>;
  unit_cost?: string;
  currency?: string;
  severity: string;
  description: string;
  defect_codes?: string[];
  status?: string;
  quarantine_status?: string | null;
  quarantined_in_stock_ledger?: boolean;
  quarantine_released?: boolean;
  opened_by?: string;
  opened_by_name?: string | null;
  opened_at?: string;
  created_at?: string;
  disposition?: MrbDispositionDecisionDto | null;
  capa_id?: string | null;
  linked_eco_id?: string | null;
  [key: string]: unknown;
}

export interface CreateQualityNcrRequest {
  company?: string;
  plant?: string;
  ncr_id?: string;
  work_order_id?: string;
  opened_at: string;
  part_id: string;
  affected_qty: string;
  lot_id?: string;
  serial_no?: string;
  unit_cost?: string;
  defect_codes?: string[];
  severity: string;
  description: string;
}

export interface QualityCorrectiveActionDto {
  action_id: string;
  description: string;
  owner: string;
  owner_name?: string | null;
  due_date: string;
  completed_at?: string | null;
  linked_eco_id?: string | null;
  action_type?: "corrective" | "preventive";
}

export type QualityCapaActionDto = QualityCorrectiveActionDto;

export interface QualityEffectivenessVerificationDto {
  verified_by: string;
  verified_by_name?: string | null;
  verified_at: string;
  method: string;
  effective: boolean;
  evidence_inspection_ids?: string[];
  notes?: string;
}

export interface QualityCapaDto {
  capa_id: string;
  id?: string;
  company?: string;
  plant?: string;
  ncr_id?: string | null;
  ncr_ids?: string[];
  root_cause: string;
  corrective_action: string;
  corrective_actions?: QualityCorrectiveActionDto[];
  containment_action?: string | null;
  preventive_actions?: string[];
  owner?: string;
  owner_name?: string | null;
  due_date?: string;
  status?: string;
  quarantine_status?: string | null;
  quarantined_in_stock_ledger?: boolean;
  quarantine_released?: boolean;
  opened_by?: string;
  opened_by_name?: string | null;
  opened_at?: string;
  verification?: QualityEffectivenessVerificationDto | null;
  linked_eco_id?: string | null;
  [key: string]: unknown;
}

export interface CreateQualityCapaRequest {
  linked_eco_id?: string;
  company?: string;
  plant?: string;
  capa_id?: string;
  ncr_id?: string;
  ncr_ids?: string[];
  root_cause: string;
  corrective_action?: string;
  corrective_actions?: QualityCorrectiveActionDto[];
  containment_action?: string;
  preventive_actions?: Array<string | QualityCorrectiveActionDto>;
  owner?: string;
  owner_name?: string | null;
  due_date?: string;
  opened_at: string;
}

export interface MesExecutionDto {
  execution_id?: string;
  work_order_id: string;
  routing_step_seq: number;
  station_id?: string;
  phase?: string;
  status?: string;
  good_qty?: string;
  scrap_qty?: string;
  setup_minutes?: string;
  run_minutes?: string;
  unattended_spindle_minutes?: string;
  [key: string]: unknown;
}

export interface ScrapAndRemakeInput {
  work_order_id: string;
  seq: number;
  scrap_qty: string;
  scrap_date: string;
  reason: string;
  company?: string;
}

export interface ReceiveRemnantRequest {
  company?: string;
  plant_id?: string;
  remnant_id?: string;
  part_id?: string;
  alloy: string;
  cross_section: Record<string, unknown> | string;
  length_in: string;
  unit_cost_per_in?: string;
  heat_number?: string;
  melt_country?: string;
  rack_location?: string;
  mtr_attachment_id?: string;
}

export interface CutRemnantRequest {
  company?: string;
  remnant_id: string;
  order_id: string;
  blank_count: number;
  blank_length_in: string;
  saw_kerf_override_in?: string;
}

export interface CreateWorkOrderRequest {
  id?: string;
  company?: string;
  plant_id: string;
  item_id: string;
  revision?: string;
  qty_ordered: string;
  start_date: string;
  due_date: string;
  sales_order_id?: string;
  bom_id?: string;
  routing_id?: string;
  priority?: string;
  is_rush?: boolean;
}

export interface KitWorkOrderRequest {
  posting_date?: string;
  storage_location?: string;
  lines?: Array<{ item_id: string; qty: string; lot_id?: string }>;
}

export interface RemnantReturnRequest {
  remnant_id?: string;
  remaining_length_in: string;
  rack_location?: string;
  notes?: string;
}

export interface OutsideProcessSendRequest {
  op_seq?: number;
  vendor_id: string;
  qty: string;
  posting_date?: string;
  po_id?: string;
}

export interface OutsideProcessReceiveRequest {
  op_seq?: number;
  vendor_id?: string;
  qty: string;
  unit_charge?: string;
  posting_date?: string;
  po_id?: string;
}

export interface CompleteWorkOrderRequest {
  good_qty: string;
  scrap_qty?: string;
  completion_date?: string;
  storage_location?: string;
}

export interface RescheduleOrderRequest {
  start_date?: string;
  due_date?: string;
  expected_date?: string;
  requested_date?: string;
  reason?: string;
}

export interface CancelOrderRequest {
  reason?: string;
}

export interface ReceivePurchaseOrderRequest {
  receipt_id?: string;
  posting_date?: string;
  storage_location?: string;
  lines: Array<{
    po_line_no: number;
    quantity_received: string;
    lot_id?: string;
  }>;
}

export interface ConvertRequisitionToPoRequest {
  company?: string;
  requisition_ids: string[];
  vendor_id?: string;
  order_date?: string;
  expected_date?: string;
  currency?: string;
}

export interface ShipSalesOrderRequest {
  shipment_id?: string;
  posting_date?: string;
  storage_location?: string;
  lines: Array<{
    line_no: number;
    quantity_shipped: string;
    lot_id?: string;
    storage_location?: string;
  }>;
}

export interface CreateSalesQuoteRequest {
  id?: string;
  company?: string;
  customer_id: string;
  title: string;
  quote_date?: string;
  valid_until?: string;
  mode?: QuoteMode;
  lines?: QuoteLineRecord[];
  qty_options?: QuoteQtyBreakOption[];
  notes?: string;
}

export interface AwardSalesQuoteRequest {
  company?: string;
  plant?: string;
  part_id?: string;
  line_parts?: Record<number, string>;
  requested_ship_date?: string;
  production_start?: string;
  selected_qty: string | number;
  customer_po?: string;
  create_work_order?: boolean;
  deposit_pct?: string | number;
}

export interface RunMrpRequest {
  mode: "regenerative" | "netch";
  plant?: string;
  company?: string;
  planning_date?: string;
}

export interface MrpPeggingResponse {
  doc_id: string;
  links: Array<Record<string, unknown>>;
  root_demands: Array<Record<string, unknown>>;
}

export interface MrpExceptionTriageRecord {
  exception_key: string;
  status: "open" | "acknowledged" | "deferred" | "resolved";
  note?: string;
  updated_at?: string;
}

export interface SaveMrpExceptionTriageRequest {
  exception_key: string;
  status: "open" | "acknowledged" | "deferred" | "resolved";
  note?: string;
}

export interface ExecuteMrpExceptionRequest {
  exception_code: string;
  reference_id: string;
  action: "expedite" | "defer" | "reschedule" | "cancel" | "create_order";
  target_date?: string;
  part_id?: string;
  plant?: string;
  quantity?: string;
  company?: string;
}

export interface MrpCm25Response {
  work_centers: Array<Record<string, unknown>>;
  scheduled_operations: Array<Record<string, unknown>>;
  pm_outages: Array<Record<string, unknown>>;
  bottleneck_work_centers: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

export interface DispatchMrpCm25Request {
  work_order_id?: string;
  planned_order_id?: string;
  work_center_id: string;
  op_seq?: number;
  start_date?: string;
  due_date?: string;
}

export interface SplitPlannedOrderRequest {
  split_qty: string;
  second_due_date?: string;
}

export interface BatchConvertPlannedOrdersRequest {
  conversions: Array<{
    planned_order_id: string;
    target: "wo" | "pr" | "po" | "sto";
    is_subcontract?: boolean;
  }>;
}

export interface BatchApproveAndExecuteRequest {
  proposal_ids: string[];
  note?: string;
}

export interface ShortageAnalyzerRequest {
  company?: string;
  plant?: string;
  planning_date?: string;
}

export interface InvoiceMatchAnalyzerRequest {
  company?: string;
  po_id?: string;
  invoice_text?: string;
  content_base64?: string;
  filename?: string;
  mime_type?: string;
}

export interface SapAuditAnalyzerRequest {
  company?: string;
  plant?: string;
  as_of_date?: string;
}

export interface PayrollFilingSummaryResponse {
  year?: number;
  company?: string;
  form_941?: Record<string, unknown>;
  form_943?: Record<string, unknown>;
  totals?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface IntegrationCredentialSummary {
  provider: string;
  configured: boolean;
  updated_at?: string;
}

export interface UpsertIntegrationCredentialRequest {
  api_key?: string;
  api_secret?: string;
  webhook_secret?: string;
  extra?: Record<string, string>;
}

export interface TriggerIntegrationSyncRequest {
  account_code?: string;
  from?: string;
  to?: string;
}

export interface NexusStateSummaryRow {
  state: string;
  gross_sales: string;
  tx_count: number;
  threshold_sales?: string | number | null;
  threshold_tx?: number | null;
  nexus_triggered: boolean;
}

export interface NexusSummaryResponse {
  year: number;
  states: NexusStateSummaryRow[];
}

export interface HanaCompareSourceRequest {
  source_kind?: HanaSourceKind;
  connection_url?: string;
  source_path?: string;
  schema?: string;
  mandt?: string;
}

export interface HanaCustomTableRowsResponse {
  sap_table: string;
  total_rows: number;
  limit: number;
  offset: number;
  rows: Array<Record<string, unknown>>;
}

export interface HanaTreasuryResponse {
  bank_statements: Array<Record<string, unknown>>;
  payment_runs: Array<Record<string, unknown>>;
  cash_flows: Array<Record<string, unknown>>;
  vat_codes: Array<Record<string, unknown>>;
  ob52_periods: Array<Record<string, unknown>>;
  fyv_rules: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

export interface HanaChangeAuditEntry {
  changenr: string;
  objectclas: string;
  objectid: string;
  tabname: string;
  fname: string;
  value_old: string;
  value_new: string;
  udate: string;
  username: string;
  pii_masked: boolean;
}

export interface HanaChangeAuditResponse {
  changes: HanaChangeAuditEntry[];
  [key: string]: unknown;
}

export interface HanaWmPmQmResponse {
  warehouse_bins?: Array<Record<string, unknown>>;
  maintenance_orders?: Array<Record<string, unknown>>;
  quality_notifications?: Array<Record<string, unknown>>;
  inspection_lots?: Array<Record<string, unknown>>;
  [key: string]: unknown;
}

// ============================================================================
// Workbench DTOs: Journal, Backup, Configurator, SO Diagnostics,
// Work Order Components & Stock Ledger Audit
// ============================================================================

export type FinanceJournalQuery = {
  company?: string;
  account?: string;
  from?: string;
  to?: string;
  q?: string;
  include_reversed?: boolean;
  order?: "asc" | "desc";
  limit?: number;
  offset?: number;
};

export interface JournalEntryLineView {
  account: string;
  account_name: string;
  debit: string;
  credit: string;
  memo: string;
}

export interface JournalEntryView {
  id: string;
  date: string;
  description: string;
  reference: string;
  source_event_id?: string;
  is_reversed: boolean;
  reversed_by_id?: string;
  reverses_entry_id?: string;
  total_debit: string;
  total_credit: string;
  account_delta?: string;
  cleared_on?: string;
  running_balance?: string;
  lines: JournalEntryLineView[];
}

export interface FinanceJournalResponse {
  entries: JournalEntryView[];
  total: number;
  account?: string;
  opening_balance?: string;
  closing_balance?: string;
}

export interface TenantBackupDownload {
  blob: Blob;
  bytes: ArrayBuffer;
  filename: string;
  contentType: string;
  sha256: string | null;
}

export interface ConfiguratorFamilyInfo {
  family_id: string;
  name: string;
  description: string;
  revision: string;
  plant: string;
  currency: string;
  base_price: string;
  characteristics: Array<Record<string, unknown>>;
  rules: Array<Record<string, unknown>>;
  super_bom_items: number;
  super_routing_ops: number;
  [key: string]: unknown;
}

export interface ConfiguratorFamiliesResponse {
  company: string;
  families: ConfiguratorFamilyInfo[];
}

export interface ConfigureVariantRequest {
  company?: string;
  family_id: string;
  selections: Record<string, string | number | boolean>;
  qty?: number;
  customer_id?: string;
}

export interface ConfigureVariantResponse {
  description?: string;
  company: string;
  status: "verified" | "blocked_by_geometry" | "invalid_constraints" | string;
  family_id: string;
  configured_sku: string | null;
  quote_id: string | null;
  qty: string;
  customer_id: string | null;
  customer_name: string | null;
  currency: string;
  unit_price: string | null;
  extended_price: string | null;
  unit_cost: MoneyDto | null;
  selling_price: MoneyDto | null;
  extended_cost: string | null;
  margin_pct: string | null;
  lead_days: number | null;
  shop_lead_days: number | null;
  file_id: string | null;
  mesh_url: string | null;
  solid_count: number | null;
  triangle_count: number | null;
  configuration: Record<string, unknown> | null;
  fit_results: Array<Record<string, unknown>>;
  bom: Record<string, unknown> | null;
  bom_lines: Array<Record<string, unknown>>;
  routing: Record<string, unknown> | null;
  pricing: Record<string, unknown> | null;
  violations: Array<Record<string, unknown>>;
  geometry_violations: Array<Record<string, unknown>>;
  constraint_violations: Array<Record<string, unknown>>;
  error: string | null;
  [key: string]: unknown;
}

export interface SalesOrderCustomerSummary {
  id: string;
  name: string;
  tax_exempt?: boolean;
  credit_limit?: string;
  credit_hold: boolean;
  payer_id?: string;
  payer_name?: string;
  open_ar_estimate: string;
  this_order_open_value: string;
  other_open_so_backlog: string;
  order_total: string;
  total_exposure: string;
  delivery_block?: string;
  billing_block?: string;
}

export interface SalesOrderLineAvailability {
  short_by_date?: string;
  expected_receipts?: Array<{ id: string; qty: string; remaining_qty: string; due_date: string }>;
  line_no: number;
  item_id: string;
  part_id: string;
  description: string;
  unit: string;
  qty_ordered: string;
  qty_shipped: string;
  qty_open: string;
  on_hand: string;
  available: string;
  shortfall: string;
  status: "available" | "partial" | "short" | string;
}

export interface SalesOrderBlocker {
  price_request?: string;
  line_no?: number;
  scheduled_for?: string;
  code: string;
  severity: "error" | "warning" | string;
  department: "Finance" | "Engineering" | "Operations" | "Sales" | string;
  title: string;
  detail: string;
  suggested_action: string;
}

export interface SalesOrderDiagnosticsResponse {
  pickup?: {
    order_version: number;
    line_no: number;
    plant: string;
    shelves: {
      storage_location: string;
      lot_id?: string;
      serial_no?: string;
      available: string;
    }[];
  };
  price_pending?: boolean;
  awaiting_production_until?: string | null;
  company: string;
  order: SalesOrderRecord;
  customer: SalesOrderCustomerSummary;
  line_availability: SalesOrderLineAvailability[];
  blockers: SalesOrderBlocker[];
  can_ship: boolean;
  error_count: number;
  warning_count: number;
}

export interface UpdateSalesOrderBlocksRequest {
  company?: string;
  delivery_block?: string | null;
  billing_block?: string | null;
  credit_status?: "ok" | "blocked" | "released" | null;
  reason?: string;
  department?: string;
  request_approval?: boolean;
}

export interface UpdateSalesOrderBlocksResponse {
  order: SalesOrderRecord;
  sales_order: SalesOrderRecord;
  audit_note?: SalesOrderNoteRecord;
  approval_required?: boolean;
  staged_proposal_id?: string;
  proposal?: Record<string, unknown>;
  message?: string;
}

export interface AddSalesOrderNoteRequest {
  company?: string;
  department?: string;
  kind?: "note" | "escalation" | "workaround" | string;
  body: string;
  status?: "open" | "in_progress" | "waiting_on_customer" | "resolved" | string;
  assignee?: string;
  priority?: "low" | "normal" | "high" | "critical" | string;
  linked_blocker_code?: string;
  workaround_summary?: string;
  proposal_id?: string;
}

export interface SalesOrderNoteMutationResponse {
  note: SalesOrderNoteRecord;
  order: SalesOrderRecord;
  sales_order: SalesOrderRecord;
}

export interface ResolveSalesOrderNoteRequest {
  company?: string;
  resolved?: boolean;
}

export interface WorkOrderComponentInput {
  part_id: string;
  description?: string;
  qty_required: string | number;
  qty_issued?: string | number;
  unit?: string;
}

export interface UpdateWorkOrderComponentsRequest {
  company?: string;
  components?: WorkOrderComponentInput[];
  priority?: string;
  is_rush?: boolean;
}

export interface UpdateWorkOrderComponentsResponse {
  work_order: WorkOrderRecord & Record<string, unknown>;
  record: WorkOrderRecord;
}

export type LedgerMovementsQuery = {
  company?: string;
  plant?: string;
  part_id?: string;
  order_id?: string;
  limit?: number;
};

export interface StockMovementDto {
  id: string;
  counter_receipt?: { id: string; date: string; order_id?: string | null };
  seq: number;
  date: string;
  recorded_at: string;
  movement_type: string;
  sap_code: string;
  part_id: string;
  plant: string;
  sloc: string;
  qty: string;
  unit: string;
  unit_cost: string;
  total_value: string;
  currency: string;
  reference?: string | null;
  order_id?: string | null;
  lot_id?: string | null;
  actor: string;
  reversed: boolean;
  reason?: string | null;
  [key: string]: unknown;
}

export interface LedgerMovementsResponse {
  company: string;
  plant_filter?: string | null;
  part_filter?: string | null;
  count: number;
  movements: StockMovementDto[];
}

export interface LedgerReconcileBucket {
  account: string;
  label: string;
  subledger_value: string;
  gl_value: string;
  variance: string;
  verified: boolean;
}

export interface LedgerReconcileResponse {
  company: string;
  subledger_total: string;
  subledger_stock_value: string;
  subledger_wip_value: string;
  gl_total: string;
  variance: string;
  verified: boolean;
  buckets: LedgerReconcileBucket[];
  reconciliation?: Record<string, unknown>;
}

// ============================================================================
// Domain DTOs: Books/Ag, Operations/Procurement, Sales Workbench,
// Engineering ECM/PDM/Fit/ETO, Quality MRB/CAPA, Team Members & JIRA Export
// ============================================================================

// --- Books & Agricultural Domain (Jerry) ---

export interface PcMarsMigrationRequest {
  company?: string;
  payload?: string;
  raw_content?: string;
  csv_text?: string;
  content_base64?: string;
  filename?: string;
  commit?: boolean;
  currency?: string;
  default_cash_account?: string;
  expected_trial_balance_debits?: string;
  expected_trial_balance_credits?: string;
  expected_account_balances?: Record<string, string>;
}

export interface PcMarsPreviewEntryDto {
  entry_id: string;
  already_posted: boolean;
  bank_change?: string;
  date: string;
  reference: string;
  description: string;
  account_code: string;
  account_name: string;
  schedule_f_line?: string;
  enterprise?: string;
  quantity?: string;
  unit?: string;
  total_debit: string;
  total_credit: string;
}

export interface PcMarsAccountTieOutLineDto {
  account_code: string;
  account_name?: string;
  debits?: string;
  credits?: string;
  net_balance?: string;
  expected_net_balance?: string;
  variance?: string;
  [key: string]: unknown;
}

export interface PcMarsMigrationReport {
  source_format: string;
  company: string;
  commit_requested: boolean;
  committed: boolean;
  rows_parsed: number;
  rows_skipped: number;
  accounts_mapped: number;
  enterprises_discovered: string[];
  physical_quantity_rows: number;
  transactions: number;
  journal_lines: number;
  trial_balance_debits: string;
  trial_balance_credits: string;
  trial_balance_variance: string;
  balanced: boolean;
  tied_out_to_source: boolean;
  accounts_persisted: number;
  journals_persisted: number;
  schedule_f_summary: Record<string, string>;
  trial_balance_lines: PcMarsAccountTieOutLineDto[];
  preview_entries: PcMarsPreviewEntryDto[];
  warnings: string[];
  errors: string[];
}

export interface UpdateCompanyBrandingRequest {
  company?: string;
  legal_name?: string;
  tax_id?: string;
  street?: string;
  city?: string;
  state?: string;
  postal_code?: string;
  country_iso2?: string;
  phone?: string;
  email?: string;
  website?: string;
  remit_to_note?: string;
  logo_png_base64?: string;
  logo_base64?: string;
  show_barcode?: boolean;
}

export interface BooksUpdateAccountRequest {
  company?: string;
  code: string;
  name?: string;
  role?: string;
  tax_line_hint?: string | null;
  parent_code?: string | null;
  active?: boolean;
}

export interface BooksAccountDto {
  code: string;
  name: string;
  account_type?: string;
  role?: string;
  tax_line_hint?: string | null;
  parent_code?: string | null;
  active: boolean;
  is_system?: boolean;
  balance?: string;
  [key: string]: unknown;
}

export interface PaperReconcileStatusRequest {
  company?: string;
  account_code: string;
  statement_date: string;
  ending_balance?: string | number;
  opening_balance?: string | number;
}

export interface PaperReconcileEntryDto {
  journal_entry_id: string;
  date: string;
  reference: string;
  description: string;
  amount: string;
  cleared: boolean;
  bank_match?: boolean;
}

export interface PaperReconcileStatusReport {
  account_code: string;
  account_name: string;
  statement_date: string;
  opening_cleared_balance: string;
  ending_balance: string | null;
  cleared_entries_total: string;
  cleared_balance: string;
  difference: string | null;
  books_balance: string;
  cleared_entry_ids: string[];
  uncleared_entries: PaperReconcileEntryDto[];
  all_entries: PaperReconcileEntryDto[];
  is_balanced: boolean;
  is_completed: boolean;
  status: string;
  reconciliation_id?: string;
}

export interface PaperReconcileToggleRequest {
  company?: string;
  account_code: string;
  statement_date: string;
  journal_entry_id: string;
  cleared?: boolean;
  ending_balance?: string | number;
}

export interface PaperReconcileToggleResult {
  account_code: string;
  statement_date: string;
  journal_entry_id: string;
  cleared: boolean;
  cleared_entry_ids: string[];
  opening_cleared_balance: string;
  cleared_balance: string;
  difference?: string;
}

export interface PaperReconcileCompleteRequest {
  utc_offset_minutes?: number;
  company?: string;
  reconciliation_id?: string;
  account_code: string;
  statement_date: string;
  ending_balance: string | number;
  opening_balance?: string | number;
  cleared_entry_ids?: string[];
}

export interface AgGrainBinDepositRequest {
  company?: string;
  deposit_id: string;
  date: string;
  bin_id: string;
  commodity: string;
  crop_year: number;
  gross_bushels: string | number;
  moisture_pct?: string | number;
  shrink_bushels?: string | number;
  net_bushels?: string | number;
  field_tract?: string;
  enterprise_tag?: string;
  notes?: string;
}

export interface AgGrainBinDepositRecord {
  deposit_id: string;
  date: string;
  bin_id: string;
  commodity: string;
  crop_year: number;
  gross_bushels: string;
  moisture_pct?: string;
  shrink_bushels: string;
  net_bushels: string;
  field_tract?: string;
  enterprise_tag?: string;
  notes: string;
}

export interface AgGrainBinSummary {
  bin_id: string;
  commodity: string;
  crop_year: number;
  total_deposited_bushels: string;
  total_sold_bushels: string;
  on_hand_bushels: string;
  weighted_moisture_pct?: string;
}

export type AgGrainContractKind =
  | "cash_forward"
  | "basis"
  | "hedge_to_arrive"
  | "deferred_payment_sec451d"
  | string;

export interface AgGrainContractRequest {
  company?: string;
  contract_id: string;
  buyer_name: string;
  commodity: string;
  crop_year: number;
  contract_kind: AgGrainContractKind;
  contracted_bushels: string | number;
  futures_price?: string | number;
  basis?: string | number;
  cash_price?: string | number;
  delivery_start: string;
  delivery_end: string;
  deferred_payment_date?: string;
  enterprise_tag?: string;
  notes?: string;
}

export interface AgGrainContractRecord {
  contract_id: string;
  buyer_name: string;
  commodity: string;
  crop_year: number;
  contract_kind: AgGrainContractKind;
  contracted_bushels: string;
  delivered_bushels: string;
  remaining_bushels: string;
  futures_price?: string;
  basis?: string;
  cash_price?: string;
  delivery_start: string;
  delivery_end: string;
  deferred_payment_date?: string;
  enterprise_tag?: string;
  notes: string;
  status: string;
}

export interface AgGrainScaleTicketRequest {
  company?: string;
  ticket_id: string;
  date: string;
  elevator_customer_id?: string;
  elevator_name: string;
  commodity: string;
  crop_year: number;
  bin_id?: string;
  contract_id?: string;
  gross_bushels: string | number;
  moisture_pct?: string | number;
  shrink_bushels?: string | number;
  net_bushels?: string | number;
  price_per_bushel: string | number;
  drying_charge?: string | number;
  storage_charge?: string | number;
  checkoff_assessment?: string | number;
  hauling_deduction?: string | number;
  other_deductions?: string | number;
  deferred_payment_date?: string;
  deposit_account?: string;
  revenue_account?: string;
  deduction_expense_account?: string;
  enterprise_tag?: string;
  field_tract?: string;
  notes?: string;
}

export interface AgGrainScaleTicketRecord {
  ticket_id: string;
  date: string;
  elevator_customer_id: string;
  elevator_name: string;
  commodity: string;
  crop_year: number;
  bin_id?: string;
  contract_id?: string;
  gross_bushels: string;
  moisture_pct?: string;
  shrink_bushels: string;
  net_bushels: string;
  price_per_bushel: string;
  gross_proceeds: string;
  drying_charge: string;
  storage_charge: string;
  checkoff_assessment: string;
  hauling_deduction: string;
  other_deductions: string;
  total_deductions: string;
  net_settlement_amount: string;
  is_deferred_payment: boolean;
  deferred_payment_date?: string;
  revenue_account: string;
  deduction_expense_account: string;
  invoice_id?: string;
  journal_entry_id: string;
  enterprise_tag?: string;
  field_tract?: string;
  notes: string;
}

export interface AgPatronageDividendRequest {
  company?: string;
  dividend_id: string;
  date: string;
  tax_year: number;
  coop_name: string;
  coop_tin?: string;
  cash_amount?: string | number;
  qualified_retained_equity?: string | number;
  nonqualified_retained_equity?: string | number;
  section_199a_g_dpad?: string | number;
  deposit_account?: string;
  enterprise_tag?: string;
  notes?: string;
}

export interface AgPatronageDividendRecord {
  dividend_id: string;
  date: string;
  tax_year: number;
  coop_name: string;
  coop_tin?: string;
  cash_amount: string;
  qualified_retained_equity: string;
  nonqualified_retained_equity: string;
  taxable_patronage_income: string;
  section_199a_g_dpad: string;
  patronage_income_account: string;
  retained_equity_account: string;
  journal_entry_id?: string;
  notes: string;
}

export interface AgRedeemCoopEquityRequest {
  company?: string;
  redemption_id: string;
  date: string;
  coop_name: string;
  qualified_redemption_amount?: string | number;
  nonqualified_redemption_amount?: string | number;
  deposit_account?: string;
  notes?: string;
}

export interface AgCoopEquityRedemptionRecord {
  redemption_id: string;
  date: string;
  coop_name: string;
  qualified_redemption_amount: string;
  nonqualified_redemption_amount: string;
  total_cash_received: string;
  journal_entry_id: string;
  notes: string;
}

export type AgCccLoanTaxElection = "loan_liability" | "section77_income" | "section_77_income" | string;

export interface AgCccLoanRequest {
  company?: string;
  loan_id: string;
  date: string;
  maturity_date: string;
  commodity: string;
  crop_year: number;
  pledged_bushels: string | number;
  loan_rate_per_bushel: string | number;
  principal_amount?: string | number;
  apr_percent?: string | number;
  tax_election?: AgCccLoanTaxElection;
  deposit_account?: string;
  liability_account?: string;
  enterprise_tag?: string;
  notes?: string;
}

export interface AgCccLoanRecord {
  loan_id: string;
  date: string;
  maturity_date: string;
  commodity: string;
  crop_year: number;
  pledged_bushels: string;
  loan_rate_per_bushel: string;
  principal_amount: string;
  remaining_principal: string;
  apr_percent: string;
  tax_election: AgCccLoanTaxElection;
  credit_account: string;
  origination_journal_id: string;
  total_marketing_loan_gain: string;
  enterprise_tag?: string;
  notes: string;
  status: string;
}

export type AgCccSettlementKind = "cash_repayment" | "ldp_payment" | "commodity_forfeiture" | string;

export interface AgSettleCccLoanRequest {
  company?: string;
  settlement_id: string;
  loan_id: string;
  date: string;
  settlement_kind: AgCccSettlementKind;
  principal_retired?: string | number;
  cash_paid_or_received?: string | number;
  interest_paid?: string | number;
  bank_account?: string;
  notes?: string;
}

export interface AgCccLoanSettlementRecord {
  settlement_id: string;
  loan_id: string;
  date: string;
  settlement_kind: AgCccSettlementKind;
  principal_retired: string;
  cash_amount: string;
  interest_paid: string;
  marketing_loan_gain: string;
  journal_entry_id: string;
  notes: string;
}

export interface AgCropShareLeaseRequest {
  company?: string;
  lease_id: string;
  landlord_id: string;
  landlord_name: string;
  field_tract: string;
  acres: string | number;
  operator_share_pct: string | number;
  landlord_share_pct: string | number;
  share_input_expenses?: boolean;
  start_date: string;
  end_date?: string;
  notes?: string;
}

export interface AgCropShareLeaseRecord {
  lease_id: string;
  landlord_id: string;
  landlord_name: string;
  field_tract: string;
  acres: string;
  operator_share_pct: string;
  landlord_share_pct: string;
  share_input_expenses: boolean;
  start_date: string;
  end_date?: string;
  form_1099_misc_exempt: boolean;
  tax_reporting_form: string;
  notes: string;
}

export type AgCropShareEntryKind = "grain_sale" | "shared_input_expense" | string;

export interface AgCropShareSplitRequest {
  company?: string;
  split_id: string;
  lease_id: string;
  date: string;
  entry_kind: AgCropShareEntryKind;
  item_description: string;
  total_amount: string | number;
  operator_account: string;
  settlement_account?: string;
  post_operator_share_to_ledger?: boolean;
  enterprise_tag?: string;
  notes?: string;
}

export interface AgCropShareSplitRecord {
  split_id: string;
  lease_id: string;
  landlord_id: string;
  landlord_name: string;
  field_tract: string;
  date: string;
  entry_kind: AgCropShareEntryKind;
  item_description: string;
  total_amount: string;
  operator_amount: string;
  landlord_amount: string;
  operator_account: string;
  journal_entry_id?: string;
  form_1099_misc_exempt: boolean;
  notes: string;
}

export interface AgCropShareLandlordStatement {
  lease: AgCropShareLeaseRecord;
  tax_year: number;
  landlord_gross_crop_income: string;
  landlord_shared_input_expenses: string;
  landlord_net_form_4835_income: string;
  operator_gross_crop_income: string;
  operator_shared_input_expenses: string;
  splits: AgCropShareSplitRecord[];
  irs_compliance_note: string;
}

// --- Operations & Procurement (Austin) ---

export interface IssuePurchaseOrderRequest {
  company?: string;
}

export interface IssuePurchaseOrderResponse {
  purchase_order: Record<string, unknown>;
  record?: PurchaseOrderRecord | null;
  status: string;
}

export interface ExpeditePurchaseOrderRequest {
  company?: string;
  required_date?: string;
  vendor_confirmed_date?: string;
  vendor_ack_status?: "unconfirmed" | "confirmed" | "expedited" | "in_transit" | "at_risk" | string;
  carrier?: string;
  tracking_number?: string;
  note?: string;
}

export interface ExpeditePurchaseOrderResponse {
  purchase_order: Record<string, unknown>;
  record?: PurchaseOrderRecord | null;
  expedite_note?: PoExpediteNoteRecord | null;
}

export interface PurchaseOrderPdfLineInput {
  line_no?: number;
  part_id: string;
  description?: string;
  ordered_qty: string | number;
  unit?: string;
  unit_price: string | number;
  item_category?: string;
  cost_center?: string;
  expense_account?: string;
  work_order_id?: string;
  wbs_id?: string;
  required_date?: string;
  vendor_confirmed_date?: string;
  require_mtr_cert?: boolean;
}

export interface PurchaseOrderPdfRequest {
  company?: string;
  po_id?: string;
  purchase_order?: Record<string, unknown>;
  context?: Record<string, unknown>;
  po_number?: string;
  vendor_id?: string;
  vendor_name?: string;
  plant_id?: string;
  order_date?: string;
  required_date?: string;
  vendor_confirmed_date?: string;
  currency?: string;
  status?: string;
  parent_wo_id?: string;
  is_subcontract?: boolean;
  payment_terms?: string;
  delivery_terms?: string;
  shipping_method?: string;
  freight_amount?: string | number;
  tax_amount?: string | number;
  notes?: string[];
  lines?: PurchaseOrderPdfLineInput[];
  drawing_file_ids?: string[];
  include_linked_drawings?: boolean;
  internal_draft_preview?: boolean;
  page_size_a4?: boolean;
}

export interface WorkOrderComponentAvailability {
  part_id: string;
  description: string;
  unit: string;
  qty_required: string;
  qty_issued: string;
  qty_remaining: string;
  on_hand: string;
  available: string;
  shortfall: string;
  is_available: boolean;
  status: "available" | "partial" | "short" | string;
  incoming_qty: string;
  next_po_id?: string;
  next_po_date?: string;
}

export interface WorkOrderAvailabilityReport {
  work_order_id: string;
  company: string;
  plant_id: string;
  status: string;
  all_available: boolean;
  missing_count: number;
  total_components: number;
  components: WorkOrderComponentAvailability[];
  missing_parts: WorkOrderComponentAvailability[];
}

export interface ReleaseWorkOrderRequest {
  company?: string;
  release_date?: string;
  allow_missing_parts_override?: boolean;
  override_reason?: string;
}

export interface ReleaseWorkOrderResponse {
  work_order: Record<string, unknown>;
  record: WorkOrderRecord;
  availability: WorkOrderAvailabilityReport;
  missing_parts_override: boolean;
}

export interface ItemWhereUsedParentEntry {
  parent_part_id: string;
  parent_name: string;
  parent_rev: string;
  via_child_part_id: string;
  depth: number;
  qty_per: string;
  effective_qty_per: string;
  cumulative_qty_per: string;
  fixed_qty?: boolean;
  cumulative_fixed_qty?: boolean;
  unit: string;
  bom_id: string;
  open_work_orders: number;
  open_sales_orders: number;
  open_work_order_ids: string[];
  open_sales_order_ids: string[];
}

export interface ItemWhereUsedResponse {
  part_id: string;
  company: string;
  total_parents: number;
  parents: ItemWhereUsedParentEntry[];
}

// --- Sales Workbench (Shari) ---

export interface SalesOrderReadinessEntry {
  tax_exempt?: boolean;
  price_pending?: boolean;
  shipment_holds?: { line_no: number | null; title: string; scheduled_for: string | null }[];
  awaiting_production_until?: string | null;
  scheduled_count?: number;
  can_ship: boolean;
  error_count: number;
  warning_count: number;
  top_blocker_code?: string | null;
  top_blocker_department?: string | null;
  top_blocker_title?: string | null;
  blocker_departments?: string[];
}

export interface SalesOrdersReadinessSummaryResponse {
  pickup_receipts?: Record<string, Pick<import("./counter").Receipt, "invoice_id" | "date" | "tax_amount" | "grand_total">>;
  company: string;
  open_orders: number;
  ready_to_ship: number;
  needs_attention: number;
  open_order_value: string;
  by_order: Record<string, SalesOrderReadinessEntry>;
}

export interface PatchSalesOrderNoteRequest {
  company?: string;
  status?: "open" | "in_progress" | "waiting_on_customer" | "resolved" | string;
  assignee?: string | null;
  priority?: "low" | "normal" | "high" | "critical" | string | null;
  workaround_summary?: string | null;
  linked_blocker_code?: string | null;
  department?: string | null;
  proposal_id?: string | null;
  body?: string;
  resolved?: boolean;
}

export interface SalesEscalationsQuery {
  company?: string;
  department?: string;
  status?: string;
  kind?: string;
  include_closed?: boolean;
}

export interface SalesEscalationQueueItem {
  note_id: string;
  sales_order_id: string;
  customer_id: string;
  customer_name: string;
  plant_id: string;
  order_status: string;
  order_total: string;
  currency: string;
  created_at: string;
  author: string;
  department?: string;
  kind: string;
  body: string;
  resolved: boolean;
  status: string;
  assignee?: string;
  priority?: string;
  linked_blocker_code?: string;
  workaround_summary?: string;
  proposal_id?: string;
}

export interface SalesEscalationsResponse {
  company: string;
  total: number;
  open_count: number;
  by_department: Record<string, number>;
  escalations: SalesEscalationQueueItem[];
}

export interface Customer360CreditSummary {
  limit?: string | null;
  credit_hold: boolean;
  open_ar: string;
  open_so_backlog: string;
  total_exposure: string;
  utilization_pct?: string | number | null;
  available_credit?: string | null;
}

export interface Customer360Response {
  company: string;
  customer: CustomerRecord;
  contacts: CustomerContactRecord[];
  credit: Customer360CreditSummary;
  quotes: QuoteEstimateRecord[];
  orders: SalesOrderRecord[];
  open_invoices: Array<Record<string, unknown>>;
  credit_history: Array<Record<string, unknown>>;
}

export interface SalesAtpRequest {
  company?: string;
  part_id: string;
  requested_plant?: string;
  qty_requested: string | number;
  requested_date?: string;
  allow_split?: boolean;
  allow_ctp?: boolean;
  sales_order_id?: string;
  sales_order_line?: number;
}

export interface SalesAtpRecommendedRescueSto {
  from_plant: string;
  to_plant: string;
  part_id: string;
  qty: string;
  estimated_arrival_date: string;
  transit_working_days: number;
  customs_days: number;
}

export interface SalesAtpResponse {
  company: string;
  part_id: string;
  requested_plant: string;
  qty_requested: string;
  promised_qty: string;
  shortage_qty: string;
  requested_date: string;
  promised_date: string;
  can_promise_on_time: boolean;
  fulfillment_path: string;
  source_plant: string;
  local_available: string;
  plant_stocks: Array<Record<string, unknown>>;
  cross_plant_legs: Array<Record<string, unknown>>;
  scheduled_receipts: Array<Record<string, unknown>>;
  ctp_date?: string | null;
  legs: Array<Record<string, unknown>>;
  rescue_sto_recommended: boolean;
  recommended_rescue_sto?: SalesAtpRecommendedRescueSto | null;
  explanation?: string;
  [key: string]: unknown;
}

export interface StageRescueStoRequest {
  company?: string;
  from_plant: string;
  to_plant: string;
  part_id: string;
  qty: string | number;
  due_date?: string;
  sales_order_id?: string;
  reason?: string;
}

export interface StageRescueStoResponse {
  proposal_id: string;
  proposal: Record<string, unknown>;
  verification: Record<string, unknown>;
  deep_link?: string;
  message: string;
}

export interface ConfiguratorDomainsRequest {
  company?: string;
  family_id: string;
  selections?: Record<string, string | number | boolean>;
  options?: Record<string, string | number | boolean>;
}

export interface ConfiguratorPrunedOption {
  characteristic: string;
  value: unknown;
  rule_id: string;
  reason: string;
}

export interface ConfiguratorAvailableDomain {
  characteristic: string;
  allowed?: unknown[];
  pruned?: Array<{ value: unknown; rule_id: string; reason: string }>;
  [key: string]: unknown;
}

export interface ConfiguratorDomainsResponse {
  company: string;
  family_id: string;
  domains: ConfiguratorAvailableDomain[];
  domains_by_characteristic: Record<string, ConfiguratorAvailableDomain>;
  pruned_options: ConfiguratorPrunedOption[];
}

export interface CustomConfiguratorFamilyDto {
  company?: string;
  family_code: string;
  name: string;
  description?: string;
  revision?: string;
  plant?: string;
  currency?: string;
  base_price?: string | number;
  characteristics?: Array<Record<string, unknown>>;
  rules?: Array<Record<string, unknown>>;
  super_bom?: Array<Record<string, unknown>>;
  super_routing?: Array<Record<string, unknown>>;
  geometry?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface CustomConfiguratorFamiliesResponse {
  company: string;
  count: number;
  families: CustomConfiguratorFamilyDto[];
  summaries?: Array<Record<string, unknown>>;
}

export interface UpsertCustomConfiguratorFamilyResponse {
  company: string;
  family: CustomConfiguratorFamilyDto;
  summary?: Record<string, unknown> | null;
}

export interface SalesPriceVolumeTier {
  min_qty: string | number;
  unit_price: string | number;
}

export interface SalesPriceListEntry {
  part_id: string;
  description?: string;
  unit?: string;
  base_unit_price: string | number;
  volume_tiers?: SalesPriceVolumeTier[];
  max_discount_pct?: string | number;
  commodity_code?: string;
}

export interface SalesDiscountRule {
  name: string;
  customer_tier?: CustomerTier | string;
  part_id?: string;
  min_qty?: string | number;
  discount_pct: string | number;
  valid_from?: string;
  valid_to?: string;
}

export interface SalesPriceListDto {
  id: string;
  name: string;
  currency: string;
  valid_from?: string | null;
  valid_to?: string | null;
  entries: Record<string, SalesPriceListEntry>;
  discount_rules: SalesDiscountRule[];
  [key: string]: unknown;
}

export interface SalesPriceListsResponse {
  company: string;
  count: number;
  price_lists: SalesPriceListDto[];
}

export interface UpsertSalesPriceListRequest {
  company?: string;
  id: string;
  name: string;
  currency?: string;
  valid_from?: string;
  valid_to?: string;
  entries: Record<string, SalesPriceListEntry> | SalesPriceListEntry[];
  discount_rules?: SalesDiscountRule[];
}

export interface UpsertSalesPriceListResponse {
  company: string;
  price_list: SalesPriceListDto;
}

export interface SalesPriceLookupRequest {
  company?: string;
  customer_id?: string;
  part_id: string;
  qty: string | number;
  proposed_unit_price?: string | number;
  price_list_id?: string;
  as_of?: string;
}

export interface SalesPriceLookupResponse {
  company: string;
  customer_id?: string | null;
  part_id: string;
  price_list_id?: string | null;
  currency: string;
  qty: string;
  list_price: string;
  volume_tier_price: string;
  net_unit_price: string;
  proposed_unit_price?: string | null;
  floor_unit_price: string;
  applied_discount_pct: string;
  max_discount_pct: string;
  applied_rules: string[];
  unit_cost: string;
  margin_pct: string;
  margin_floor_pct: string;
  below_margin_floor: boolean;
  requires_pricing_approval: boolean;
}

// --- Engineering / ECM / PDM / Fit Rules / ETO / Quality / Members / JIRA (Kelly) ---

export interface EcoWorkflowStageDto {
  stage_id: string;
  name: string;
  order?: number;
  mode?: "parallel" | "sequential" | string;
  roles: string[];
  min_approvals?: number;
  sla_hours?: number | null;
}

export type EcoWorkflowStage = EcoWorkflowStageDto;

export interface EcoWorkflowChecklistTemplateDto {
  label: string;
  required?: boolean;
  linked_rule_id?: string | null;
}

export interface EcoWorkflowDto {
  workflow_id: string;
  company: string;
  name: string;
  lane: string;
  stages: EcoWorkflowStageDto[];
  required_checklist: EcoWorkflowChecklistTemplateDto[];
  required_artifacts: string[];
  block_self_approval: boolean;
  is_default: boolean;
  sla_hours?: number | null;
  created_at?: string;
  updated_at?: string;
}

export interface UpsertEcoWorkflowRequest {
  company?: string;
  workflow_id?: string;
  name: string;
  lane?: string;
  stages?: EcoWorkflowStageDto[];
  required_checklist?: EcoWorkflowChecklistTemplateDto[];
  required_artifacts?: string[];
  block_self_approval?: boolean;
  is_default?: boolean;
  sla_hours?: number | null;
}

export interface EcoSignoffDto {
  id: string;
  eco_id: string;
  company: string;
  stage_id: string;
  stage_name: string;
  role: string;
  actor_id: string;
  actor_name: string;
  decision: "approved" | "rejected" | "changes_requested" | string;
  comment?: string | null;
  created_at: string;
}

export interface EcoChecklistItemDto {
  id: string;
  eco_id: string;
  company: string;
  label: string;
  required: boolean;
  completed: boolean;
  completed_by?: string | null;
  completed_by_name?: string | null;
  completed_at?: string | null;
  linked_rule_id?: string | null;
}

export interface EcoCommentDto {
  id: string;
  eco_id: string;
  company: string;
  author_id: string;
  author_name: string;
  body: string;
  mentions: string[];
  created_at: string;
}

export interface EcoAuditEvent {
  id?: string;
  seq?: number;
  event_type: string;
  aggregate_type?: string;
  aggregate_id?: string;
  actor?: string;
  actor_id?: string;
  actor_name?: string | null;
  occurred_at: string;
  recorded_at?: string;
  summary?: string;
  payload?: Record<string, unknown>;
}

export interface EcoApprovalProgressDto {
  ready_to_approve: boolean;
  remaining_stages: string[];
  incomplete_required_checklist_items?: string[];
  incomplete_required_checklist_count: number;
  missing_required_artifacts?: string[];
  missing_required_artifact_reasons?: { artifact: string; reason: string }[];
  fit_gate_failures?: unknown[];
}

export interface EcoDetailResponse {
  company: string;
  eco: EcoRecordDto;
  workflow?: EcoWorkflowDto | null;
  signoffs: EcoSignoffDto[];
  checklist: EcoChecklistItemDto[];
  comments: EcoCommentDto[];
  audit_events?: EcoAuditEvent[];
  current_bom_lines: BomLineRecord[];
  before_bom?: unknown[];
  after_bom?: unknown[];
  open_work_orders: WorkOrderRecord[];
  open_po_exposure?: unknown[];
  fit_gate_failures?: unknown[];
  approval_progress: EcoApprovalProgressDto;
}

export interface PatchEcoRequest {
  company?: string;
  title?: string;
  reason?: string;
  from_rev?: string;
  to_rev?: string;
  process_kind?: string;
  before_file_id?: string;
  after_file_id?: string;
  affected_op_seq?: number;
  bom_changes?: EcoBomChangeDto[];
  routing_changes?: EcoRoutingChangeDto[];
  effective_date?: string;
  workflow_id?: string;
  lane?: string;
  priority?: string;
  assignee?: string;
  due_date?: string;
  external_issue_key?: string;
  sales_order_id?: string;
  customer_id?: string;
  wbs_id?: string;
}

export interface SubmitEcoRequest {
  company?: string;
  workflow_id?: string;
  note?: string;
}

export interface SubmitEcoResponse {
  eco: EcoRecordDto;
  workflow?: EcoWorkflowDto | null;
  checklist: EcoChecklistItemDto[];
}

export interface ApproveEcoRequest {
  company?: string;
  note?: string;
  single_owner_override?: boolean;
}

export interface RejectEcoRequest {
  company?: string;
  reason: string;
}

export interface RequestEcoChangesRequest {
  company?: string;
  note: string;
}

export interface SignoffEcoRequest {
  company?: string;
  stage_id: string;
  stage_name?: string;
  role?: string;
  decision: "approved" | "rejected" | "changes_requested" | string;
  comment?: string;
  single_owner_override?: boolean;
}

export interface SignoffEcoResponse {
  signoff: EcoSignoffDto;
  eco: EcoRecordDto;
  auto_approved: boolean;
  single_owner_override: boolean;
  remaining_stages: string[];
  incomplete_required_checklist_count: number;
}

export interface UpdateEcoChecklistItemRequest {
  company?: string;
  completed: boolean;
  label?: string;
  required?: boolean;
}

export interface UpdateEcoChecklistItemResponse {
  item: EcoChecklistItemDto;
  eco: EcoRecordDto;
  auto_approved: boolean;
}

export interface PostEcoCommentRequest {
  company?: string;
  body: string;
}

export interface PushEcoToWorkOrdersRequest {
  company?: string;
  work_order_ids: string[];
}

export interface PushEcoToWorkOrdersResponse {
  eco_id: string;
  updated_count: number;
  updated_work_order_ids: string[];
  skipped_work_order_ids: string[];
}

export interface FileCheckinRequest {
  company?: string;
  revision?: string;
  increment_revision?: boolean;
  doc_number?: string;
  supersedes_file_id?: string;
  eco_id?: string;
  filename?: string;
  mime_type?: string;
  content_base64?: string;
  note?: string;
}

export interface FilePdmMutationResponse {
  file: TenantFileMeta;
  superseded_file_id?: string;
}

export interface TransitionFilePdmRequest {
  company?: string;
  to_state: PdmLifecycleState;
  eco_id?: string;
  note?: string;
  doc_kind?: string;
}

export interface ReviseTenantFileRequest {
  company?: string;
  revision?: string;
  eco_id?: string;
  note?: string;
}

export interface ReviseTenantFileResponse {
  file: TenantFileMeta;
  revised_from_file_id: string;
}

export interface TransitionFilePdmResponse {
  file: TenantFileMeta;
  previous_state: string;
  pdm_state: string;
}

export interface FileHistoryResponse {
  company: string;
  file_id: string;
  history: TenantFileMeta[];
}

export interface DrawingBalloonDto {
  id: string;
  file_id: string;
  company: string;
  plan_id?: string | null;
  characteristic_id?: string | null;
  balloon_no: number;
  page: number;
  x_pct: number;
  y_pct: number;
  label: string;
  created_at: string;
}

export interface UpsertDrawingBalloonRequest {
  company?: string;
  id?: string;
  plan_id?: string;
  characteristic_id?: string;
  balloon_no?: number;
  page?: number;
  x_pct: number;
  y_pct: number;
  label: string;
}

export interface DrawingBalloonsListResponse {
  company: string;
  file_id: string;
  balloons: DrawingBalloonDto[];
}

export interface CadClashScanRequest {
  company?: string;
  file_id?: string;
  part_id?: string;
  scene?: Record<string, unknown> | string;
  cad_path?: string;
  clearance_threshold_mm?: number;
}

export interface CadClashPairDto {
  solid_a: string;
  solid_b: string;
  status: "clash" | "tight" | "clear" | "unknown" | string;
  clash: boolean;
  clearance_mm: number | null;
  surface_distance_mm?: number | null;
  intersection_volume_mm3: number | null;
  point_a?: [number, number, number] | null;
  point_b?: [number, number, number] | null;
  volume_error?: number | null;
  error?: string;
}

export interface CadClashScanResponse {
  run_id: string;
  company: string;
  file_id: string;
  part_id: string | null;
  solid_count: number;
  pairs_checked: number;
  clash_count: number;
  tight_count: number;
  clearance_threshold_mm: number;
  min_clearance_mm: number | null;
  verdict: "pass" | "warn" | "fail" | string;
  passed: boolean;
  pairs: CadClashPairDto[];
}

export interface CadFitRuleDto {
  rule_id: string;
  company: string;
  part_id: string;
  name: string;
  solid_a: string;
  solid_b: string;
  min_clearance_mm: number;
  max_clearance_mm?: number | null;
  gate_eco: boolean;
  created_at: string;
}

export interface UpsertCadFitRuleRequest {
  company?: string;
  rule_id?: string;
  part_id: string;
  name: string;
  solid_a: string;
  solid_b: string;
  min_clearance_mm: number;
  max_clearance_mm?: number | null;
  gate_eco?: boolean;
}

export interface RunCadFitRulesRequest {
  company?: string;
  file_id?: string;
  part_id?: string;
  rule_ids?: string[];
  scene?: Record<string, unknown> | string;
  cad_path?: string;
}

export interface CadFitRuleResultDto {
  rule_id: string;
  name: string;
  solid_a: string;
  solid_b: string;
  min_clearance_mm: number;
  max_clearance_mm?: number | null;
  gate_eco: boolean;
  state: string;
  passed: boolean;
  least_clearance_mm?: number | null;
  interference_mm3?: number | null;
  summary?: string;
  reasons?: string[];
  error?: string;
}

export interface RunCadFitRulesResponse {
  run_id: string;
  company: string;
  file_id: string;
  part_id: string;
  verdict: "pass" | "fail" | string;
  passed: boolean;
  rules_evaluated: number;
  passed_count: number;
  failed_count: number;
  results: CadFitRuleResultDto[];
}

export interface CadFitRunDto {
  run_id: string;
  company: string;
  file_id: string;
  part_id: string | null;
  verdict: string;
  results: Record<string, unknown> | null;
  created_at: string;
  actor_id: string;
}

export interface CadFitRunsListResponse {
  company: string;
  runs: CadFitRunDto[];
}

export interface EtoWbsInput {
  id: string;
  parent_id?: string;
  code?: string;
  name: string;
  phase?: string;
  planned_start?: string;
  planned_finish?: string;
  planned_budget?: string;
}

export interface EtoBomLineInput {
  line_no?: number;
  part_id: string;
  description?: string;
  wbs_id?: string;
  qty?: string;
  unit?: string;
  unit_estimated_cost?: string;
  lead_days?: number;
  maturity?: "draft_engineering" | "provisional_long_lead" | "engineered_frozen" | "superseded" | string;
  storage_location?: string;
}

export interface CreateEtoProjectRequest {
  company?: string;
  plant?: string;
  project_id?: string;
  root_wbs?: string;
  name: string;
  customer_id?: string;
  currency?: string;
  contract_value?: string;
  planned_start?: string;
  planned_finish?: string;
  elements?: EtoWbsInput[];
  progressive_bom_lines?: EtoBomLineInput[];
  git_commit?: string;
}

export interface UpdateEtoProjectPhaseRequest {
  company?: string;
  wbs_id?: string;
  phase?: string;
  status?: "planned" | "released" | "in_progress" | "completed" | "closed" | string;
  percent_complete?: string;
  as_of?: string;
  bom_action?: "freeze_bom" | string;
  git_commit?: string;
  revision?: string;
  line_nos?: number[];
}

export interface EtoProjectDto {
  id: string;
  project_id: string;
  root_wbs: string;
  name: string;
  company: string;
  plant: string;
  customer_id: string;
  currency: string;
  contract_value: string;
  status: string;
  planned_start: string;
  planned_finish: string;
  git_commit?: string | null;
  elements: Array<Record<string, unknown>>;
  milestones: Array<Record<string, unknown>>;
  progressive_bom: Record<string, unknown>;
  bom_maturity_summary: {
    total_lines: number;
    draft_engineering: number;
    provisional_long_lead: number;
    engineered_frozen: number;
    is_fully_frozen: boolean;
  };
  earned_value: Record<string, unknown>;
  [key: string]: unknown;
}

export interface EtoProjectsListResponse {
  company: string;
  projects: EtoProjectDto[];
}

export interface EtoPhaseTransitionResponse {
  project: EtoProjectDto;
  updated_wbs_id?: string | null;
  bom_frozen: boolean;
}

export interface DispositionNcrRequest {
  company?: string;
  disposition: MrbDispositionKind;
  rationale: string;
  concession_approver?: string;
  rework_routing_id?: string;
  vendor_rma_ref?: string;
  decided_at: string;
}

export interface DispositionNcrResponse {
  ncr: QualityNcrDto;
  journal_entry?: Record<string, unknown> | null;
}

export interface CompleteCapaActionRequest {
  company?: string;
  completed_at?: string;
  linked_eco_id?: string;
}

export interface VerifyCloseCapaRequest {
  company?: string;
  verified_by?: string;
  verified_at?: string;
  method?: string;
  effective?: boolean;
  evidence_inspection_ids?: string[];
  notes?: string;
}

export interface VerifyCloseCapaResponse {
  capa: QualityCapaDto;
  closed_ncrs: string[];
}

export interface SpawnQualityEcoRequest {
  company?: string;
  eco_id?: string;
  part_id?: string;
  from_rev?: string;
  to_rev?: string;
  title?: string;
  affected_op_seq?: number;
  priority?: string;
  assignee?: string;
  workflow_id?: string;
  bom_changes?: EcoBomChangeDto[];
  routing_changes?: EcoRoutingChangeDto[];
}

export interface SpawnNcrEcoResponse {
  eco: EcoRecordDto;
  linked_eco_id: string;
  ncr: QualityNcrDto;
}

export interface SpawnCapaEcoResponse {
  eco: EcoRecordDto;
  linked_eco_id: string;
  capa: QualityCapaDto;
}

export interface TenantMemberDto {
  user_id: string;
  email: string;
  display_name: string;
  is_active: boolean;
  created_at: string;
  role?: string;
  roles: string[];
  allowed_companies: string[];
  allowed_plants: string[];
  is_local_owner?: boolean;
}

export interface ListTenantMembersResponse {
  tenant: string;
  members: TenantMemberDto[];
  can_manage?: boolean;
  available_roles: string[];
}

export type TenantMembersResponse = ListTenantMembersResponse;

export interface AddTenantMemberRequest {
  email: string;
  display_name?: string;
  role?: string;
  roles?: string[];
  password?: string;
  allowed_companies?: string[];
  allowed_plants?: string[];
}

export interface AddTenantMemberResponse {
  member: TenantMemberDto;
  created_user: boolean;
  temporary_password_generated: boolean;
  invitation?: string;
}

export interface UpdateTenantMemberRequest {
  role?: string;
  roles?: string[];
  allowed_companies?: string[];
  allowed_plants?: string[];
  is_active?: boolean;
}

export interface RemoveTenantMemberResponse {
  removed: boolean;
  user_id?: string;
}

export interface ExportEcoToJiraRequest {
  company?: string;
  eco_id: string;
  project_key?: string;
  issue_type?: string;
  webhook_url?: string;
  external_issue_key?: string;
  stamp_issue_key?: boolean;
  base_url?: string;
}

export interface ExportEcoToJiraResponse {
  company: string;
  eco_id: string;
  project_key: string;
  issue_type: string;
  external_issue_key?: string | null;
  stamped: boolean;
  deep_link: string;
  webhook_url?: string | null;
  webhook_delivered?: boolean;
  webhook_http_status?: number | null;
  webhook_error?: string | null;
  message?: string | null;
  export_status: string;
  payload: Record<string, unknown>;
  eco: EcoRecordDto;
}

// ============================================================================
// Domain DTOs: Paper Recon History/PDF, Enterprise Acres, Year Lock,
// 1099-IRIS Finance, Backup Restore, PO Line Patch, WO Split, MTO Release & Pricing Override
// ============================================================================

export interface PaperReconcileHistoryItem {
  source: "paper" | "bank_feed";
  reconciliation_id: string;
  account_code: string;
  account_name: string;
  statement_date: string;
  opening_cleared_balance: string;
  ending_balance: string;
  cleared_balance: string;
  cleared_count: number;
  cleared_entry_ids: string[];
  status: "completed" | "reopened";
  completed_by: string;
  completed_at: string;
  completed_on?: string;
  reopened_at?: string | null;
  reopened_by?: string | null;
  reopen_reason?: string | null;
}

export interface BankReconciliationPdfRequest {
  company?: string;
  account_code: string;
  statement_date?: string;
  ending_balance?: string | number;
  statement_ending_balance?: string | number;
  opening_balance?: string | number;
  statement_beginning_balance?: string | number;
  statement_period_start?: string;
  reconciliation_id?: string;
  page_size_a4?: boolean;
}

export interface EnterpriseAcresRecord {
  enterprise: string;
  acres: string;
  updated_at: string;
}

export interface LockTaxYearReport {
  year: number;
  locked_periods: string[];
  already_closed_periods: string[];
  closed_periods: string[];
}

export interface Finance1099IrisRequest {
  company?: string;
  tax_year?: number;
  year?: number;
  format?: "csv" | "xml" | string;
  preview?: boolean;
}

export interface Finance1099IrisResponse {
  format: string;
  tax_year: number;
  payer_legal_name: string;
  payer_tin: string;
  payer_address_line1?: string | null;
  payer_city?: string | null;
  payer_state?: string | null;
  payer_postal_code?: string | null;
  nec_count: number;
  misc_count: number;
  total_1099_nec: string;
  total_1099_misc_rent: string;
  missing_w9_vendor_ids: string[];
  rows: Array<Record<string, unknown>>;
  content: string;
  csv_content: string;
  xml_content: string;
  [key: string]: unknown;
}

export interface BackupRestoreSnapshotMeta {
  filename: string;
  sha256: string;
  bytes: number;
}

export interface BackupRestoreResponse {
  tenant: string;
  restored: boolean;
  integrity_check: string;
  event_count: number;
  last_seq: number;
  companies: string[];
  business_profile: BusinessProfile | string | null;
  restored_attachments: number;
  pre_restore_snapshot: BackupRestoreSnapshotMeta;
}

export interface PatchPurchaseOrderLineRequest {
  company?: string;
  unit_cost?: string | number;
  qty_ordered?: string | number;
  description?: string;
  cost_center?: string;
  expense_account?: string;
  work_order_id?: string;
  reason?: string;
}

export interface PatchPurchaseOrderLineResponse {
  purchase_order: Record<string, unknown>;
  record: PurchaseOrderRecord;
  line: PoLineRecord;
}

export interface ConvertSingleRequisitionToPoRequest {
  company?: string;
  vendor_id?: string;
  order_date?: string;
  expected_date?: string;
  currency?: string;
}

export interface SplitWorkOrderRequest {
  company?: string;
  split_qty: string | number;
  new_priority?: string;
  priority?: string;
  new_is_rush?: boolean;
  is_rush?: boolean;
  new_due_date?: string;
  due_date?: string;
  new_start_date?: string;
  reason?: string;
}

export interface SplitWorkOrderResponse {
  parent_work_order: WorkOrderRecord;
  child_work_order: WorkOrderRecord;
  split_qty: string;
  ops_child_work_order?: Record<string, unknown>;
}

export interface RequestSalesOrderPricingApprovalRequest {
  company?: string;
  line_no?: number;
  item_id?: string;
  approved_margin_pct?: string | number;
  reason?: string;
}

export interface RequestSalesOrderPricingApprovalResponse {
  staged_for_approval: boolean;
  proposal_id: string;
  proposal: Record<string, unknown>;
  order: SalesOrderRecord;
  sales_order: SalesOrderRecord;
  audit_note: SalesOrderNoteRecord;
  message: string;
}

export interface ReleaseMtoWorkOrderRequest {
  company?: string;
  start_date?: string;
  due_date?: string;
  auto_release?: boolean;
  priority?: string;
  is_rush?: boolean;
}

export interface ReleaseMtoWorkOrderResponse {
  work_order: WorkOrderRecord;
  record: WorkOrderRecord;
  ops_work_order?: Record<string, unknown>;
  sales_order_id: string;
  line_no: number;
}
