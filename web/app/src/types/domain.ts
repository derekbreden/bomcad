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
    label: "Inventory & Remnants",
    shortLabel: "Inventory",
    route: "/operations/inventory",
    description: "Stock buckets (Unrestricted, Q-Stock, Subcontract) and 6-dp heat-tracked bar remnants",
  },
  {
    id: "ops.mes",
    area: "operations",
    label: "Shop Floor (MES)",
    shortLabel: "Shop Floor",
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
    label: "Sales & CPQ",
    shortLabel: "Sales & CPQ",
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
    label: "Banking & Recon",
    shortLabel: "Banking & Recon",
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
