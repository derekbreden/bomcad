/**
 * Core unified product types across Engineering, Operations, and Books.
 */

export type BomcadArea = "engineering" | "operations" | "books";
export type ThemeMode = "light" | "dark";
export type DensityMode = "comfortable" | "dense";
export type UnitDisplayMode = "dual" | "in" | "mm";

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
    description: "Crop/livestock enterprises, Schedule F accounts, fuel tax credits, field tracts.",
    coaHighlight: "4100 Crop Sales · 5110 Seed & Fertilizer · 6120 Off-Road Diesel",
  },
  local_service: {
    label: "Local Service",
    short: "Local Service",
    description: "Recurring routes, Friday batch invoicing, mobile offline visit logs, tips & payroll.",
    coaHighlight: "4000 Service Revenue · 2250 Tips Payable · 2230 Employer Payroll Tax",
  },
  smb_general: {
    label: "General SMB",
    short: "General SMB",
    description: "Clean double-entry books, AR/AP, banking recon, checks, 1099s, CPA package.",
    coaHighlight: "1100 Checking · 1200 AR · 2000 AP · 2050 Credit Card · 3300 Owner's Draw",
  },
  hardware_d2c: {
    label: "Hardware / D2C Maker",
    short: "Hardware / D2C",
    description: "CAD-to-BOM sync, build assemblies, landed cost, FIFO/lot traceability, D2C payouts.",
    coaHighlight: "1300 Raw Stock · 1320 WIP · 1350 Finished Goods · 5000 Hardware COGS",
  },
  cnc_job_shop: {
    label: "CNC Job Shop",
    short: "CNC Job Shop",
    description: "6-dp bar remnants, Haas/Fanuc NC analysis, AS9102 FAI, honest CoC, qty-break CPQ.",
    coaHighlight: "1310 Bar Stock & Remnants · 5200 Outside Process · 5410 Direct Labor",
  },
  enterprise_mfg: {
    label: "Enterprise Multi-Plant Manufacturing",
    short: "Enterprise Mfg",
    description: "Multi-plant MRP II (MD04/MD07/CM25), Q-stock, multi-entity consolidation, OData v4.",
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
  | "ops.mes"
  | "ops.quality"
  | "ops.sales"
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
    description: "Interactive 3D solid & bounding-box stage with cad-bridge live stock overlay",
    shortcut: "⌥⌘1",
  },
  {
    id: "eng.cnc",
    area: "engineering",
    label: "CNC & G-Code",
    shortLabel: "CNC & G-Code",
    route: "/engineering/cnc",
    description: "OBB/MRR/hole analysis, bar stock billet sizing, and Haas/Fanuc .nc toolpaths",
    shortcut: "⌥⌘2",
  },
  {
    id: "eng.materials",
    area: "engineering",
    label: "Materials & BOM",
    shortLabel: "Materials & BOM",
    route: "/engineering/materials",
    description: "Multi-level assembly BOM explosion, make/buy costing, and live stock coverage",
    shortcut: "⌥⌘3",
  },
  {
    id: "eng.fit",
    area: "engineering",
    label: "Fit & Checks",
    shortLabel: "Fit & Checks",
    route: "/engineering/fit",
    description: "Interference, tight/in-range clearance checks, and CAM-vs-CAD SHA-256 verification",
    shortcut: "⌥⌘4",
  },
  {
    id: "eng.eco",
    area: "engineering",
    label: "Changes & ECO",
    shortLabel: "Changes & ECO",
    route: "/engineering/eco",
    description: "3D revision comparison and subtractive ECO blast-radius impact across WIP & stock",
    shortcut: "⌥⌘5",
  },
  // Operations (9)
  {
    id: "ops.overview",
    area: "operations",
    label: "Overview",
    shortLabel: "Overview",
    route: "/operations/overview",
    description: "Plant health, open shortages, shop-floor status, and pending review counts",
  },
  {
    id: "ops.review",
    area: "operations",
    label: "Pending Review",
    shortLabel: "Pending Review",
    route: "/operations/review",
    description: "Unified ProposalBus inbox with deterministic verification and 1-click Batch Approve",
  },
  {
    id: "ops.planning",
    area: "operations",
    label: "Planning (MD04 / MD07 / APS)",
    shortLabel: "Planning",
    route: "/operations/planning",
    description: "Pegged supply/demand (MD04), controller exceptions (MD07), CM25 Gantt, and What-If",
  },
  {
    id: "ops.inventory",
    area: "operations",
    label: "Parts & Inventory",
    shortLabel: "Parts & Inventory",
    route: "/operations/inventory",
    description: "Stock buckets (Unrestricted, Q-Stock, Subcontract) and 6-dp heat-tracked bar remnants",
  },
  {
    id: "ops.mes",
    area: "operations",
    label: "Work Orders & Shop",
    shortLabel: "Work Orders & Shop",
    route: "/operations/mes",
    description: "Work center clocking, scrap & remake, live job costing, and serial genealogy",
  },
  {
    id: "ops.quality",
    area: "operations",
    label: "Quality & Certs",
    shortLabel: "Quality & Certs",
    route: "/operations/quality",
    description: "Fail-closed CoC verification, gauge calibration, AS9102 FAI, and merged Cert Packets",
  },
  {
    id: "ops.sales",
    area: "operations",
    label: "Sales & Orders",
    shortLabel: "Sales & Orders",
    route: "/operations/sales",
    description: "CNC quantity-break quoting, white-label PDF quotes, sales orders, and ATP",
  },
  {
    id: "ops.master",
    area: "operations",
    label: "Master Data (21)",
    shortLabel: "Master Data",
    route: "/operations/master",
    description: "Full CRUD across all 21 transactional master entities and Chart of Accounts",
  },
  {
    id: "ops.integrations",
    area: "operations",
    label: "Integrations & Import",
    shortLabel: "Integrations",
    route: "/operations/integrations",
    description: "External connectors, webhooks, QuickBooks migration, and SAP LTMC import",
  },
  // Books (6)
  {
    id: "books.overview",
    area: "books",
    label: "Overview",
    shortLabel: "Overview",
    route: "/books/overview",
    description: "Cash position, AR/AP summary, net income, and offline field visit capture",
  },
  {
    id: "books.money-in",
    area: "books",
    label: "Money In",
    shortLabel: "Money In",
    route: "/books/money-in",
    description: "Estimates, invoices, 1-click Friday batch billing, credit memos, and route visits",
  },
  {
    id: "books.money-out",
    area: "books",
    label: "Money Out",
    shortLabel: "Money Out",
    route: "/books/money-out",
    description: "Bills, binary receipt upload, laser voucher checks, POs, landed cost, and 1099s",
  },
  {
    id: "books.banking",
    area: "books",
    label: "Checkbook & Bank",
    shortLabel: "Checkbook & Bank",
    route: "/books/banking",
    description: "OFX/CSV upload, undeposited funds batches, payee rules, splits, unmatch, and recon",
  },
  {
    id: "books.reports",
    area: "books",
    label: "Reports & CPA",
    shortLabel: "Reports & CPA",
    route: "/books/reports",
    description: "Line-by-line Cash/Accrual P&L, full Balance Sheet, Dimension P&L, CPA .zip & CSV",
  },
  {
    id: "books.assets-tax",
    area: "books",
    label: "Assets, Loans & Tax",
    shortLabel: "Assets & Tax",
    route: "/books/assets-tax",
    description: "Fixed assets (MACRS/4797), loans/LOC, payroll (2230), and 50-state sales tax nexus",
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
  status: {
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
// Canonical 21 Master Entity Types (pinned 1:1 to `crates/master/src/types.rs` - C5)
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
}

export interface SalesOrderNoteRecord {
  id: string;
  created_at: string;
  author: string;
  department?: string;
  kind: "note" | "escalation" | "workaround" | string;
  body: string;
  resolved: boolean;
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
}

export type LandedCostAllocationMethod = "by_value" | "by_weight" | "by_quantity" | "equal";

export interface LandedCostLine {
  charge_type: string;
  description: string;
  amount: string;
  currency: string;
  allocation_method?: LandedCostAllocationMethod;
  vendor_id?: string;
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
  landed_cost_charges?: LandedCostLine[];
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

/** C3: Exact Rust `PartyAddress` & `QuotePdfDoc` (`crates/docs-pdf/src/{lib,quote}.rs`). */
export interface PartyAddress {
  name: string;
  attention?: string;
  street: string;
  city: string;
  state?: string;
  postal_code: string;
  country_iso2: string;
  tax_id?: string;
  email?: string;
  phone?: string;
}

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

export interface QuoteLineItemDto {
  line_no: number;
  item_code?: string;
  description: string;
  quantity: string;
  unit?: string;
  unit_price: string;
  taxable?: boolean;
}

export interface QtyBreakTierDto {
  quantity: string;
  unit_price: string;
  setup_nre_fee?: string;
  lead_time: string;
  notes?: string;
}

export type QuotePricingDto =
  | {
      mode: "line_items";
      lines: QuoteLineItemDto[];
      tax_rate_pct?: string;
      tax_amount?: string;
      discount_amount?: string;
    }
  | {
      mode: "qty_break_matrix";
      part_number: string;
      part_description: string;
      revision?: string;
      material_spec?: string;
      finish_spec?: string;
      setup_nre_amount?: string;
      setup_nre_note?: string;
      tiers: QtyBreakTierDto[];
    };

export interface QuotePdfDoc {
  quote_number: string;
  quote_date: string;
  valid_until: string;
  currency: string;
  branding?: CompanyBrandingDto;
  customer: PartyAddress;
  service_or_property_address?: PartyAddress;
  project_title?: string;
  payment_terms?: string;
  pricing: QuotePricingDto;
  scope_notes?: string[];
  terms_and_conditions?: string[];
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

/** C10: Exact HANA import source kinds (STRICTLY NO `"hdb"`!). */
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

export interface UploadTenantFileRequest {
  filename: string;
  mime_type: string;
  content_base64: string;
  linked_entity_kind?: string;
  linked_entity_id?: string;
}

export interface TenantFileMeta {
  file_id: string;
  sha256: string;
  filename: string;
  mime_type: string;
  size_bytes: number;
  url: string;
  linked_entity_kind?: string;
  linked_entity_id?: string;
  uploaded_at?: string;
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

export interface CadMaterialsOverlayResponse {
  parts?: Array<Record<string, unknown>>;
  stock?: Record<string, unknown>;
  [key: string]: unknown;
}

export interface EcoBomChangeDto {
  action: "add" | "remove" | "change_qty" | "replace_part" | string;
  part_id: string;
  replacement_part_id?: string;
  qty_per?: string | number;
  unit?: string;
  note?: string;
}

export interface EcoRecordDto {
  eco_id: string;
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
  wip_op_splits?: Array<Record<string, unknown>>;
}

export interface ImplementEcoRequest {
  company?: string;
  place_mes_hold?: boolean;
  bump_item_rev?: boolean;
  bom_changes?: EcoBomChangeDto[];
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

export interface CreateQualityPlanRequest {
  plan_id: string;
  part_id: string;
  revision: string;
  stage?: string;
  characteristics: QualityCharacteristicDto[];
}

export interface QualityMeasurementDto {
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
  inspection_id?: string;
  plan_id: string;
  work_order_id: string;
  part_id: string;
  serial_no?: string;
  inspector_id?: string;
  inspected_at?: string;
  measurements: QualityMeasurementDto[];
}

export interface QualityNcrDto {
  ncr_id: string;
  work_order_id?: string;
  part_id: string;
  severity: string;
  description: string;
  status?: string;
  created_at?: string;
  [key: string]: unknown;
}

export interface CreateQualityNcrRequest {
  ncr_id?: string;
  work_order_id?: string;
  part_id: string;
  severity: string;
  description: string;
}

export interface QualityCapaDto {
  capa_id: string;
  ncr_id?: string;
  root_cause: string;
  corrective_action: string;
  owner?: string;
  due_date?: string;
  status?: string;
  [key: string]: unknown;
}

export interface CreateQualityCapaRequest {
  capa_id?: string;
  ncr_id?: string;
  root_cause: string;
  corrective_action: string;
  owner?: string;
  due_date?: string;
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
  requisition_ids: string[];
  vendor_id?: string;
  order_date?: string;
  expected_date?: string;
}

export interface ShipSalesOrderRequest {
  shipment_id?: string;
  posting_date?: string;
  storage_location?: string;
  lines: Array<{
    line_no: number;
    quantity_shipped: string;
    lot_id?: string;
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
  action: "expedite" | "defer" | "cancel";
  target_date?: string;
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
// Wave 1/Wave 2 Workbench DTOs: Journal, Backup, Configurator, SO Diagnostics,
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
  credit_limit?: string;
  credit_hold: boolean;
  open_ar_estimate: string;
  order_total: string;
  total_exposure: string;
  delivery_block?: string;
  billing_block?: string;
}

export interface SalesOrderLineAvailability {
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
  code: string;
  severity: "error" | "warning" | string;
  department: "Finance" | "Engineering" | "Operations" | "Sales" | string;
  title: string;
  detail: string;
  suggested_action: string;
}

export interface SalesOrderDiagnosticsResponse {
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
}

export interface UpdateSalesOrderBlocksResponse {
  order: SalesOrderRecord;
  sales_order: SalesOrderRecord;
  audit_note: SalesOrderNoteRecord;
}

export interface AddSalesOrderNoteRequest {
  company?: string;
  department?: string;
  kind?: "note" | "escalation" | "workaround";
  body: string;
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
  limit?: number;
};

export interface StockMovementDto {
  id: string;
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
