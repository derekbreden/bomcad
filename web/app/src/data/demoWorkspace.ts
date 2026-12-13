/**
 * Structured, mathematically balanced reference dataset for offline / preview boot.
 * Immediately superseded by live `/api/v2/*` TanStack Query responses whenever the
 * Bomcad Rust backend responds.
 */

import type { MasterEntitySlug, TenantSummary } from "../types/domain";

export const DEMO_TENANTS: TenantSummary[] = [
  {
    slug: "apex-precision",
    legal_name: "Apex Precision CNC & Services LLC",
    business_profile: "cnc_job_shop",
    schema_version: 2,
    last_seq: 1842,
    event_count: 1842,
    companies: ["US01"],
    wal_mode: true,
    reader_pool_size: 4,
  },
  {
    slug: "greenline-lawn",
    legal_name: "Greenline Turf & Property Care LLC",
    business_profile: "local_service",
    schema_version: 2,
    last_seq: 914,
    event_count: 914,
    companies: ["US01"],
    wal_mode: true,
    reader_pool_size: 4,
  },
  {
    slug: "voss-family-farm",
    legal_name: "Voss Family Farms Inc.",
    business_profile: "ag_farm",
    schema_version: 2,
    last_seq: 632,
    event_count: 632,
    companies: ["US01"],
    wal_mode: true,
    reader_pool_size: 4,
  },
  {
    slug: "volttrack-global",
    legal_name: "VoltTrack Industrial Robotics Corp.",
    business_profile: "enterprise_mfg",
    schema_version: 2,
    last_seq: 4219,
    event_count: 4219,
    companies: ["US01", "DE01"],
    wal_mode: true,
    reader_pool_size: 8,
  },
  {
    slug: "brenner-kessler-bkq",
    legal_name: "Brenner-Kessler Industrial (BKQ HANA Sandbox)",
    business_profile: "enterprise_mfg",
    schema_version: 2,
    last_seq: 8640,
    event_count: 8640,
    companies: ["1000", "2000", "3000"],
    wal_mode: true,
    reader_pool_size: 8,
  },
];

// ============================================================================
// Engineering Domain Reference Data
// ============================================================================

export interface EngineeringPart {
  id: string;
  name: string;
  revision: string;
  category: "Machined" | "Sheet Metal" | "Purchased" | "Assembly";
  material: string;
  alloyDensityGcm3: number;
  obbMm: [number, number, number];
  billetMm: [number, number, number];
  volumeCm3: number;
  mrrPct: number;
  holeCount: number;
  setupCount: number;
  cadSha256: string;
  stockOnHand: number;
  stockReserved: number;
  stockOnOrder: number;
  unitCost: string;
  fitStatus: "in_range" | "tight" | "interference";
  minGapMm: number;
  targetGapRangeMm: [number, number];
  heatLot: string;
  colorHex: string;
}

export const DEMO_ENGINEERING_PARTS: EngineeringPart[] = [
  {
    id: "PRT-MNT-401",
    name: "Pump Housing Manifold",
    revision: "C",
    category: "Machined",
    material: "6061-T6 Aluminum",
    alloyDensityGcm3: 2.7,
    obbMm: [142.0, 96.5, 48.0],
    billetMm: [152.4, 101.6, 50.8],
    volumeCm3: 284.6,
    mrrPct: 63.8,
    holeCount: 14,
    setupCount: 2,
    cadSha256: "9b4f2e8c1a7d0f6e3c2b8a9d1e4f5a6b7c8d9e0f1a2b3c4d5e6f7a8b9c0d1e2f",
    stockOnHand: 18,
    stockReserved: 12,
    stockOnOrder: 25,
    unitCost: "84.50",
    fitStatus: "in_range",
    minGapMm: 0.35,
    targetGapRangeMm: [0.2, 0.5],
    heatLot: "HT-AL6061-8841",
    colorHex: "#3589AF",
  },
  {
    id: "PRT-CVR-402",
    name: "Bearing Seal Cover Plate",
    revision: "B",
    category: "Machined",
    material: "304 Stainless Steel",
    alloyDensityGcm3: 8.0,
    obbMm: [138.0, 92.0, 14.5],
    billetMm: [152.4, 101.6, 19.05],
    volumeCm3: 86.2,
    mrrPct: 70.8,
    holeCount: 8,
    setupCount: 2,
    cadSha256: "4a1e7c9d2b5f8e1a3c6d9f2a5b8c1d4e7f0a3b6c9d2e5f8a1b4c7d0e3f6a9b2c",
    stockOnHand: 9,
    stockReserved: 12,
    stockOnOrder: 40,
    unitCost: "52.10",
    fitStatus: "tight",
    minGapMm: 0.12,
    targetGapRangeMm: [0.2, 0.5],
    heatLot: "HT-SS304-5520",
    colorHex: "#D17A49",
  },
  {
    id: "PRT-SHF-405",
    name: "Drive Spindle Shaft",
    revision: "D",
    category: "Machined",
    material: "17-4PH Stainless (H900)",
    alloyDensityGcm3: 7.81,
    obbMm: [215.9, 38.1, 38.1],
    billetMm: [228.6, 44.45, 44.45],
    volumeCm3: 171.4,
    mrrPct: 48.2,
    holeCount: 3,
    setupCount: 2,
    cadSha256: "7f2d9a4b1c8e5f0a2d7b4c9e1a6f3d8b5c0e2a7f4d9b1c6e3a8f5d0b2c7e4a9f",
    stockOnHand: 6,
    stockReserved: 4,
    stockOnOrder: 15,
    unitCost: "118.75",
    fitStatus: "interference",
    minGapMm: -0.04,
    targetGapRangeMm: [0.05, 0.15],
    heatLot: "HT-174PH-2091",
    colorHex: "#E5484D",
  },
  {
    id: "PRT-BRG-6004",
    name: "Deep-Groove Ball Bearing 6004-2RS",
    revision: "A",
    category: "Purchased",
    material: "52100 Chrome Steel",
    alloyDensityGcm3: 7.83,
    obbMm: [42.0, 42.0, 12.0],
    billetMm: [42.0, 42.0, 12.0],
    volumeCm3: 12.8,
    mrrPct: 0,
    holeCount: 1,
    setupCount: 0,
    cadSha256: "1c3e5a7b9d0f2a4c6e8b0d2f4a6c8e0b2d4f6a8c0e2b4d6f8a0c2e4b6d8f0a2c",
    stockOnHand: 140,
    stockReserved: 24,
    stockOnOrder: 0,
    unitCost: "11.40",
    fitStatus: "in_range",
    minGapMm: 0.08,
    targetGapRangeMm: [0.03, 0.12],
    heatLot: "LOT-SKF-2026Q2",
    colorHex: "#30A46C",
  },
];

export const SAMPLE_HAAS_NC = `%
O04010 (PRT-MNT-401 REV C - HAAS VF-4SS)
(CAD-SHA256: 9b4f2e8c1a7d0f6e)
G90 G94 G17 G49 G40 G80
G54
T1 M06 (3.0 IN FACE MILL 5FL)
S6500 M03
G00 X-1.5 Y1.2
G43 H01 Z1.0 M08
G01 Z-0.040 F48.0
X6.2
T4 M06 (0.500 3FL CARBIDE EM - ROUGH POCKET)
S10500 M03
G00 X1.15 Y1.40
G43 H04 Z0.5 M08
G01 Z-0.625 F72.0
X4.85 Y2.95
T7 M06 (0.257 LETTER F DRILL - 14X)
S4200 M03
G83 G98 X0.75 Y0.75 Z-0.850 R0.100 Q0.150 F18.5
X5.00 Y0.75
X5.00 Y3.25
X0.75 Y3.25
G80
T9 M06 (5/16-18 SPIRAL FLUTE TAP)
S950 M03
G84 G98 X0.75 Y0.75 Z-0.650 R0.150 F52.78
G80 M09
M05
G53 G00 Z0.
M30
%`;

export interface DemoNcTool {
  tool: string;
  description: string;
  rpm: number;
  feedIpm: number;
  workOffset: string;
  estMinutes: number;
}

export const DEMO_NC_TOOLS: DemoNcTool[] = [
  { tool: "T01", description: "3.0 in Face Mill 5FL", rpm: 6500, feedIpm: 48.0, workOffset: "G54", estMinutes: 2.4 },
  { tool: "T04", description: "0.500 3FL Carbide End Mill", rpm: 10500, feedIpm: 72.0, workOffset: "G54", estMinutes: 9.8 },
  { tool: "T07", description: "0.257 Letter F Drill (14x)", rpm: 4200, feedIpm: 18.5, workOffset: "G54", estMinutes: 3.1 },
  { tool: "T09", description: "5/16-18 Spiral Flute Tap", rpm: 950, feedIpm: 52.8, workOffset: "G54", estMinutes: 2.2 },
];

// ============================================================================
// Operations Domain Reference Data (ProposalBus, MRP/APS, Remnants, MES, Quality)
// ============================================================================

export interface DemoProposal {
  id: string;
  area: "engineering" | "operations" | "books";
  kind: string;
  title: string;
  sourceHarness: string;
  status: "verified" | "pending_review" | "blocked" | "approved";
  version: number;
  checksPassed: number;
  checksTotal: number;
  summary: string;
  impactValue: string;
  deepLink: string;
  createdAt: string;
  evidenceDigest: string;
}

export const DEMO_PROPOSALS: DemoProposal[] = [
  {
    id: "PROP-2026-0184",
    area: "operations",
    kind: "mrp.expedite_po",
    title: "Expedite PO-4418 for 304SS Seal Cover Plates (+18 pcs)",
    sourceHarness: "claude-code · mcp/bomcad",
    status: "verified",
    version: 1,
    checksPassed: 5,
    checksTotal: 5,
    summary: "Resolves MD07 exception EX-904 on Plant US01-01 before Haas VF-4SS run.",
    impactValue: "$937.80",
    deepLink: "bomcad://apex-precision/operations/proposals/PROP-2026-0184",
    createdAt: "2026-05-14 08:12",
    evidenceDigest: "sha256:f81a2c...901e",
  },
  {
    id: "PROP-2026-0185",
    area: "books",
    kind: "books.bank_rule_batch",
    title: "Auto-categorize 11 McMaster-Carr & Grainger card lines to 5120 Shop Supplies",
    sourceHarness: "antigravity · mcp/bomcad",
    status: "verified",
    version: 1,
    checksPassed: 4,
    checksTotal: 4,
    summary: "Matched 11 posted Chase Ink 2050 lines against verified vendor receipts.",
    impactValue: "$2,418.42",
    deepLink: "bomcad://apex-precision/books/proposals/PROP-2026-0185",
    createdAt: "2026-05-14 08:29",
    evidenceDigest: "sha256:c30d7b...42ab",
  },
  {
    id: "PROP-2026-0186",
    area: "engineering",
    kind: "eco.rev_bump",
    title: "ECO-2026-09: Increase Drive Spindle Shaft shoulder clearance by +0.08 mm",
    sourceHarness: "codex · cli/bomcad",
    status: "verified",
    version: 2,
    checksPassed: 6,
    checksTotal: 6,
    summary: "Eliminates -0.04 mm interference on PRT-SHF-405 Rev D; 4 WIP units reworkable.",
    impactValue: "$475.00 rework",
    deepLink: "bomcad://apex-precision/engineering/proposals/PROP-2026-0186",
    createdAt: "2026-05-14 09:04",
    evidenceDigest: "sha256:91e4ab...771c",
  },
  {
    id: "PROP-2026-0187",
    area: "operations",
    kind: "quality.coc_release",
    title: "Release CoC Packet for Shipment SHP-902 (Lot HT-174PH-2091)",
    sourceHarness: "opencode · mcp/bomcad",
    status: "blocked",
    version: 1,
    checksPassed: 2,
    checksTotal: 3,
    summary: "FAIL-CLOSED: COC_EVIDENCE_MISSING — 0 recorded CMM/QA physical inspections on WO-8824.",
    impactValue: "Blocked (422)",
    deepLink: "bomcad://apex-precision/operations/quality/SHP-902",
    createdAt: "2026-05-14 09:17",
    evidenceDigest: "sha256:000000...blocked",
  },
];

export interface DemoMd04Row {
  id: string;
  date: string;
  plant: string;
  partId: string;
  mrpElement: "Stock" | "SalesOrder" | "PlannedOrder" | "PurchaseOrder" | "WorkOrder";
  docRef: string;
  deltaQty: number;
  projectedAvail: number;
  peggedTo: string;
  exception: string | null;
}

export const DEMO_MD04_ROWS: DemoMd04Row[] = [
  { id: "MD04-1", date: "2026-05-14", plant: "US01-01", partId: "PRT-MNT-401", mrpElement: "Stock", docRef: "UNRESTRICTED", deltaQty: 18, projectedAvail: 18, peggedTo: "—", exception: null },
  { id: "MD04-2", date: "2026-05-16", plant: "US01-01", partId: "PRT-MNT-401", mrpElement: "SalesOrder", docRef: "SO-2026-104", deltaQty: -12, projectedAvail: 6, peggedTo: "CUST-AERO-01", exception: null },
  { id: "MD04-3", date: "2026-05-19", plant: "US01-01", partId: "PRT-MNT-401", mrpElement: "SalesOrder", docRef: "SO-2026-112", deltaQty: -20, projectedAvail: -14, peggedTo: "CUST-MED-08", exception: "SHORTAGE (-14)" },
  { id: "MD04-4", date: "2026-05-20", plant: "US01-01", partId: "PRT-MNT-401", mrpElement: "PlannedOrder", docRef: "PLO-5012", deltaQty: 25, projectedAvail: 11, peggedTo: "SO-2026-112", exception: "RESCHEDULE IN (2d)" },
  { id: "MD04-5", date: "2026-05-15", plant: "US01-01", partId: "PRT-CVR-402", mrpElement: "Stock", docRef: "UNRESTRICTED", deltaQty: 9, projectedAvail: 9, peggedTo: "—", exception: null },
  { id: "MD04-6", date: "2026-05-17", plant: "US01-01", partId: "PRT-CVR-402", mrpElement: "WorkOrder", docRef: "WO-8821", deltaQty: -12, projectedAvail: -3, peggedTo: "SO-2026-104", exception: "EX-904 CRITICAL" },
  { id: "MD04-7", date: "2026-05-21", plant: "US01-01", partId: "PRT-CVR-402", mrpElement: "PurchaseOrder", docRef: "PO-4418", deltaQty: 40, projectedAvail: 37, peggedTo: "WO-8821", exception: "EXPEDITE 4d" },
];

export interface DemoCm25WorkCenter {
  workCenterId: string;
  name: string;
  plant: string;
  utilizationPct: number;
  bars: Array<{
    id: string;
    label: string;
    kind: "job" | "pm-outage";
    startPct: number;
    widthPct: number;
    detail: string;
  }>;
}

export const DEMO_CM25_GANTT: DemoCm25WorkCenter[] = [
  {
    workCenterId: "WC-HAAS-VF4",
    name: "Haas VF-4SS (5-Axis)",
    plant: "US01-01",
    utilizationPct: 92,
    bars: [
      { id: "WO-8821-OP10", label: "WO-8821 · Op10 Rough", kind: "job", startPct: 4, widthPct: 26, detail: "PRT-MNT-401 (12 pcs) · 6.5 hrs" },
      { id: "PM-BD-404", label: "PM BREAKDOWN: Spindle Drawbar", kind: "pm-outage", startPct: 33, widthPct: 22, detail: "Persistent Maintenance Outage PM-404 (Down 5.5 hrs)" },
      { id: "WO-8829-OP10", label: "WO-8829 · Rescheduled", kind: "job", startPct: 58, widthPct: 34, detail: "Auto-pushed past PM-404 by finite capacity APS" },
    ],
  },
  {
    workCenterId: "WC-DMG-NLX",
    name: "DMG Mori NLX 2500 Lathe",
    plant: "US01-01",
    utilizationPct: 78,
    bars: [
      { id: "WO-8824-OP10", label: "WO-8824 · Shaft Turn", kind: "job", startPct: 8, widthPct: 35, detail: "PRT-SHF-405 (15 pcs) · 8.0 hrs" },
      { id: "WO-8833-OP10", label: "WO-8833 · Bushing", kind: "job", startPct: 48, widthPct: 29, detail: "PRT-BSH-110 (40 pcs) · 6.2 hrs" },
    ],
  },
  {
    workCenterId: "WC-CMM-ZEISS",
    name: "Zeiss Contura CMM Lab",
    plant: "US01-01",
    utilizationPct: 64,
    bars: [
      { id: "QA-FAI-8821", label: "AS9102 FAI · WO-8821", kind: "job", startPct: 20, widthPct: 22, detail: "18 ballooned dimensions verified" },
      { id: "PM-CAL-09", label: "PM: Probe Recalibration", kind: "pm-outage", startPct: 62, widthPct: 14, detail: "Scheduled ISO 17025 calibration block" },
    ],
  },
];

export interface DemoStockPosition {
  id: string;
  partId: string;
  plant: string;
  storageLocation: string;
  bucket: "Unrestricted" | "ProjectQStock" | "AtSubcontractor" | "QualityInspection";
  lotId: string;
  onHand: string;
  reserved: string;
  available: string;
  unitCost: string;
  totalValue: string;
}

export const DEMO_STOCK_POSITIONS: DemoStockPosition[] = [
  { id: "STK-01", partId: "PRT-MNT-401", plant: "US01-01", storageLocation: "FG-A01", bucket: "Unrestricted", lotId: "HT-AL6061-8841", onHand: "18.000000", reserved: "12.000000", available: "6.000000", unitCost: "84.50", totalValue: "1521.00" },
  { id: "STK-02", partId: "PRT-CVR-402", plant: "US01-01", storageLocation: "FG-A04", bucket: "Unrestricted", lotId: "HT-SS304-5520", onHand: "9.000000", reserved: "9.000000", available: "0.000000", unitCost: "52.10", totalValue: "468.90" },
  { id: "STK-03", partId: "PRT-SHF-405", plant: "US01-01", storageLocation: "SUB-ANO", bucket: "AtSubcontractor", lotId: "HT-174PH-2091", onHand: "15.000000", reserved: "15.000000", available: "0.000000", unitCost: "118.75", totalValue: "1781.25" },
  { id: "STK-04", partId: "RAW-AL6061-4X2", plant: "US01-01", storageLocation: "RACK-B2", bucket: "ProjectQStock", lotId: "HT-AL6061-9014", onHand: "144.250000", reserved: "48.000000", available: "96.250000", unitCost: "2.18", totalValue: "314.47" },
];

export interface DemoBarRemnant {
  id: string;
  material: string;
  profile: string;
  heatLot: string;
  mtrId: string;
  remainingIn: string;
  originalIn: string;
  rackBin: string;
  status: "Available" | "Allocated";
}

export const DEMO_REMNANTS: DemoBarRemnant[] = [
  { id: "REM-6061-014", material: "6061-T6 Aluminum", profile: "2.000 x 4.000 in Flat Bar", heatLot: "HT-AL6061-8841", mtrId: "MTR-2026-441", remainingIn: "38.750000", originalIn: "144.000000", rackBin: "RACK-B2-04", status: "Available" },
  { id: "REM-174PH-009", material: "17-4PH Stainless", profile: "1.750 in Round Bar", heatLot: "HT-174PH-2091", mtrId: "MTR-2026-508", remainingIn: "26.125000", originalIn: "72.000000", rackBin: "RACK-S1-02", status: "Available" },
  { id: "REM-304SS-022", material: "304 Stainless Steel", profile: "0.750 x 4.000 in Bar", heatLot: "HT-SS304-5520", mtrId: "MTR-2026-399", remainingIn: "19.500000", originalIn: "120.000000", rackBin: "RACK-S2-01", status: "Allocated" },
];

export interface DemoQualityCert {
  id: string;
  workOrderId: string;
  partId: string;
  lotId: string;
  qaInspectionCount: number;
  cocStatus: "PASS" | "COC_EVIDENCE_MISSING";
  faiStatus: "Verified (18/18)" | "Pending";
  mtrAttached: boolean;
  customer: string;
}

export const DEMO_QUALITY_CERTS: DemoQualityCert[] = [
  { id: "CERT-WO-8821", workOrderId: "WO-8821", partId: "PRT-MNT-401", lotId: "HT-AL6061-8841", qaInspectionCount: 18, cocStatus: "PASS", faiStatus: "Verified (18/18)", mtrAttached: true, customer: "AeroDynamics Systems" },
  { id: "CERT-WO-8824", workOrderId: "WO-8824", partId: "PRT-SHF-405", lotId: "HT-174PH-2091", qaInspectionCount: 0, cocStatus: "COC_EVIDENCE_MISSING", faiStatus: "Pending", mtrAttached: true, customer: "MedDevice Precision" },
  { id: "CERT-WO-8829", workOrderId: "WO-8829", partId: "PRT-CVR-402", lotId: "HT-SS304-5520", qaInspectionCount: 12, cocStatus: "PASS", faiStatus: "Verified (18/18)", mtrAttached: true, customer: "VoltTrack Robotics" },
];

export interface DemoGauge {
  id: string;
  name: string;
  serial: string;
  lastCalDate: string;
  nextCalDue: string;
  status: "Calibrated" | "Due Soon" | "Overdue";
}

export const DEMO_GAUGES: DemoGauge[] = [
  { id: "GAU-MIC-01", name: "Mitutoyo 0–1 in Digital Micrometer", serial: "MY-992140", lastCalDate: "2026-01-15", nextCalDue: "2027-01-15", status: "Calibrated" },
  { id: "GAU-CMM-01", name: "Zeiss Contura G2 CMM Probe", serial: "ZC-44028", lastCalDate: "2025-11-20", nextCalDue: "2026-05-25", status: "Due Soon" },
  { id: "GAU-THD-516", name: "5/16-18 Go/No-Go Thread Plug Gage", serial: "VT-7712", lastCalDate: "2025-04-01", nextCalDue: "2026-04-01", status: "Overdue" },
];

// ============================================================================
// Books & Finance Reference Data (Zero Em-Dash Bug, Full Balance Sheet, 42 Batch Properties)
// ============================================================================

export interface FinancialLineItem {
  code: string;
  name: string;
  section: "revenue" | "cogs" | "opex" | "asset_current" | "asset_fixed" | "liability_current" | "liability_long" | "equity";
  accrual: string;
  cash: string;
}

export const DEMO_ACCOUNT_LINES: FinancialLineItem[] = [
  // Revenue
  { code: "4000", name: "Precision CNC & Machining Revenue", section: "revenue", accrual: "184250.00", cash: "162800.00" },
  { code: "4050", name: "Recurring Property & Route Service Revenue", section: "revenue", accrual: "64890.00", cash: "61420.00" },
  { code: "4100", name: "Agricultural / Crop & Custom Work Revenue", section: "revenue", accrual: "42600.00", cash: "38900.00" },
  { code: "4200", name: "Expedite, Setup & NRE Engineering Fees", section: "revenue", accrual: "14500.00", cash: "14500.00" },
  // COGS
  { code: "5000", name: "Direct Raw Material & Bar Stock COGS", section: "cogs", accrual: "58420.00", cash: "56100.00" },
  { code: "5110", name: "Seed, Fertilizer & Field Consumables", section: "cogs", accrual: "16340.00", cash: "16340.00" },
  { code: "5200", name: "Outside Processing (Anodize / Heat Treat)", section: "cogs", accrual: "12850.00", cash: "11400.00" },
  { code: "5410", name: "Direct Shop & Crew Labor Applied", section: "cogs", accrual: "44200.00", cash: "44200.00" },
  // Operating Expenses (EVERY line rendered dynamically — zero em-dash!)
  { code: "6010", name: "Salaries, Wages & Officer Compensation", section: "opex", accrual: "48500.00", cash: "48500.00" },
  { code: "6020", name: "Employer Payroll Taxes (FICA / FUTA / SUTA)", section: "opex", accrual: "6940.00", cash: "5810.00" },
  { code: "6100", name: "Shop Rent, Utilities & Compressed Air", section: "opex", accrual: "19200.00", cash: "19200.00" },
  { code: "6120", name: "Fuel, Off-Road Diesel & Fleet Maintenance", section: "opex", accrual: "8420.00", cash: "8420.00" },
  { code: "6200", name: "CNC Tooling, Inserts & Coolant", section: "opex", accrual: "9185.00", cash: "8740.00" },
  { code: "6300", name: "MACRS / Book Depreciation Expense", section: "opex", accrual: "11450.00", cash: "11450.00" },
  { code: "6400", name: "Commercial Liability & Equipment Insurance", section: "opex", accrual: "4650.00", cash: "4650.00" },
  { code: "6500", name: "Merchant Processing & Bank Fees", section: "opex", accrual: "1985.00", cash: "1985.00" },
  { code: "6600", name: "Equipment Loan & LOC Interest Expense", section: "opex", accrual: "3120.00", cash: "3120.00" },
  // Assets — Current
  { code: "1100", name: "Operating Checking — First National Bank", section: "asset_current", accrual: "142840.50", cash: "142840.50" },
  { code: "1110", name: "Payroll & Tax Reserve Savings", section: "asset_current", accrual: "38500.00", cash: "38500.00" },
  { code: "1120", name: "Undeposited Funds", section: "asset_current", accrual: "6420.00", cash: "6420.00" },
  { code: "1200", name: "Accounts Receivable (AR)", section: "asset_current", accrual: "34620.00", cash: "0.00" },
  { code: "1300", name: "Raw Material & Bar Stock Inventory", section: "asset_current", accrual: "46280.00", cash: "46280.00" },
  { code: "1320", name: "Work in Process (WIP)", section: "asset_current", accrual: "19450.00", cash: "19450.00" },
  // Assets — Fixed & Accum Depr
  { code: "1510", name: "Machinery & Equipment (Haas VF-4SS, Skid Steer)", section: "asset_fixed", accrual: "248000.00", cash: "248000.00" },
  { code: "1520", name: "Service Fleet Trucks & Trailers", section: "asset_fixed", accrual: "94000.00", cash: "94000.00" },
  { code: "1590", name: "Accumulated Depreciation (Contra Asset)", section: "asset_fixed", accrual: "-52450.00", cash: "-52450.00" },
  // Liabilities — Current (explicitly includes 2050, 2200, 2230, 2250, 2310, 2400!)
  { code: "2000", name: "Accounts Payable (AP)", section: "liability_current", accrual: "18420.00", cash: "0.00" },
  { code: "2050", name: "Chase Ink Business Credit Card", section: "liability_current", accrual: "7842.50", cash: "7842.50" },
  { code: "2200", name: "State & Local Sales Tax Payable", section: "liability_current", accrual: "4128.00", cash: "4128.00" },
  { code: "2230", name: "Employer Payroll Tax Liability (941/SUTA)", section: "liability_current", accrual: "3690.00", cash: "2560.00" },
  { code: "2250", name: "Crew Tips Payable", section: "liability_current", accrual: "840.00", cash: "840.00" },
  { code: "2310", name: "Revolving Line of Credit (LOC)", section: "liability_current", accrual: "25000.00", cash: "25000.00" },
  { code: "2400", name: "Customer Deposits / Deferred Revenue", section: "liability_current", accrual: "12500.00", cash: "12500.00" },
  // Liabilities — Long Term
  { code: "2500", name: "Haas Equipment Term Loan (6.25% APR)", section: "liability_long", accrual: "148200.00", cash: "148200.00" },
  // Equity (explicitly includes 3000, 3300 Owner's Draw, plus dynamic Net Income!)
  { code: "3000", name: "Owner's Contributed Capital & Retained Earnings", section: "equity", accrual: "315060.00", cash: "323265.00" },
  { code: "3300", name: "Owner's Draw / Distributions", section: "equity", accrual: "-19000.00", cash: "-19000.00" },
];

export interface DemoDimensionPnlRow {
  dimension: string;
  revenue: string;
  cogs: string;
  grossMargin: string;
  opex: string;
  netIncome: string;
}

export const DEMO_DIMENSION_PNL: DemoDimensionPnlRow[] = [
  { dimension: "CNC Job Shop · Precision", revenue: "198750.00", cogs: "102180.00", grossMargin: "96570.00", opex: "61240.00", netIncome: "35330.00" },
  { dimension: "Commercial Turf & Routes", revenue: "64890.00", cogs: "13290.00", grossMargin: "51600.00", opex: "31420.00", netIncome: "20180.00" },
  { dimension: "Corn — North 160 Tract", revenue: "26400.00", cogs: "10210.00", grossMargin: "16190.00", opex: "12140.00", netIncome: "4050.00" },
  { dimension: "Soybeans — Creek 80 Tract", revenue: "16200.00", cogs: "6130.00", grossMargin: "10070.00", opex: "8650.00", netIncome: "1420.00" },
];

export interface DemoRecurringRoute {
  routeId: string;
  customer: string;
  propertyAddress: string;
  frequency: "Weekly" | "Biweekly";
  rate: string;
  unbilledVisits: number;
  lastVisitDate: string;
  crewId: string;
}

const PROPERTY_NAMES = [
  "Oakridge Business Park",
  "Cedar Creek HOA",
  "Summit Dental Plaza",
  "Harborview Apartments",
  "Maple Street Townhomes",
  "Riverside Medical Center",
  "Meadowbrook Estates",
  "Pinecrest Office Suites",
  "Westgate Self-Storage",
  "Northstar Auto Group",
  "Lakeview Commons",
  "Birchwood Senior Living",
  "Fox Hollow Villas",
  "Clearwater Church Campus",
];

// Generate all 42 Friday recurring properties so 1-Click Friday Batch Invoicing demonstrates killing 336 modals/mo!
export const DEMO_RECURRING_ROUTES: DemoRecurringRoute[] = Array.from({ length: 42 }, (_, idx) => {
  const baseName = PROPERTY_NAMES[idx % PROPERTY_NAMES.length];
  const lotNum = Math.floor(idx / PROPERTY_NAMES.length) + 1;
  const rate = (75 + (idx % 7) * 20).toFixed(2);
  return {
    routeId: `RTE-${String(idx + 1).padStart(3, "0")}`,
    customer: `${baseName} · Lot ${lotNum}`,
    propertyAddress: `${110 + idx * 14} Industrial Pkwy, Unit ${lotNum}`,
    frequency: idx % 3 === 0 ? "Biweekly" : "Weekly",
    rate,
    unbilledVisits: 1,
    lastVisitDate: "2026-05-15",
    crewId: `CREW-${(idx % 3) + 1}`,
  };
});

export interface DemoInvoice {
  id: string;
  customer: string;
  issueDate: string;
  dueDate: string;
  total: string;
  balanceDue: string;
  status: "Paid" | "Open" | "Overdue" | "Credit Memo";
  source: string;
}

export const DEMO_INVOICES: DemoInvoice[] = [
  { id: "INV-2026-0412", customer: "AeroDynamics Systems", issueDate: "2026-05-02", dueDate: "2026-06-01", total: "18450.00", balanceDue: "18450.00", status: "Open", source: "WO-8821 / SO-104" },
  { id: "INV-2026-0411", customer: "VoltTrack Robotics", issueDate: "2026-04-28", dueDate: "2026-05-28", total: "12840.00", balanceDue: "0.00", status: "Paid", source: "WO-8810 / SHP-899" },
  { id: "INV-2026-0410", customer: "Oakridge Business Park", issueDate: "2026-05-08", dueDate: "2026-05-22", total: "1420.00", balanceDue: "1420.00", status: "Open", source: "Friday Batch #19" },
  { id: "INV-2026-0409", customer: "MedDevice Precision", issueDate: "2026-04-10", dueDate: "2026-05-10", total: "14750.00", balanceDue: "14750.00", status: "Overdue", source: "WO-8802 / SO-098" },
  { id: "CM-2026-0014", customer: "MedDevice Precision", issueDate: "2026-05-04", dueDate: "2026-05-04", total: "-420.00", balanceDue: "0.00", status: "Credit Memo", source: "RMA-2026-04" },
];

export interface DemoVendorBill {
  id: string;
  vendor: string;
  billDate: string;
  dueDate: string;
  amount: string;
  category: string;
  status: "Open" | "Paid" | "Scheduled";
  is1099: boolean;
  poRef: string;
}

export const DEMO_BILLS: DemoVendorBill[] = [
  { id: "BILL-2026-0881", vendor: "OnlineMetals / ThyssenKrupp", billDate: "2026-05-04", dueDate: "2026-06-03", amount: "8420.00", category: "1300 Bar Stock", status: "Open", is1099: false, poRef: "PO-4418" },
  { id: "BILL-2026-0880", vendor: "Midwest Anodize & Plating LLC", billDate: "2026-05-06", dueDate: "2026-05-21", amount: "3850.00", category: "5200 Outside Process", status: "Open", is1099: true, poRef: "PO-4415" },
  { id: "BILL-2026-0879", vendor: "Miller Ag Custom Spraying LLC", billDate: "2026-05-01", dueDate: "2026-05-15", amount: "6150.00", category: "5110 Field Services", status: "Scheduled", is1099: true, poRef: "Direct" },
  { id: "BILL-2026-0878", vendor: "McMaster-Carr Supply Co.", billDate: "2026-04-29", dueDate: "2026-05-29", amount: "1418.42", category: "6200 Tooling", status: "Paid", is1099: false, poRef: "PO-4409" },
];

export interface DemoBankLine {
  id: string;
  date: string;
  account: string;
  payee: string;
  memo: string;
  amount: string;
  status: "Matched" | "Unmatched" | "Split" | "Undeposited Batch";
  suggestedRule?: string;
}

export const DEMO_BANK_LINES: DemoBankLine[] = [
  { id: "BNK-901", date: "2026-05-14", account: "1100 Operating Checking", payee: "MOBILE CHECK DEPOSIT BATCH", memo: "4 customer checks deposited", amount: "6420.00", status: "Undeposited Batch", suggestedRule: "Match 4 Undeposited Funds (1120)" },
  { id: "BNK-902", date: "2026-05-13", account: "2050 Chase Ink Card", payee: "HOME DEPOT #4102", memo: "Mulch + shop shelving", amount: "-684.50", status: "Unmatched", suggestedRule: "Split: 5110 ($420.00) + 6200 ($264.50)" },
  { id: "BNK-903", date: "2026-05-12", account: "1100 Operating Checking", payee: "VOLTTRACK ROBOTICS ACH", memo: "INV-2026-0411 settlement", amount: "12840.00", status: "Matched" },
  { id: "BNK-904", date: "2026-05-11", account: "2050 Chase Ink Card", payee: "MCMASTER-CARR", memo: "Carbide endmills & taps", amount: "-942.18", status: "Unmatched", suggestedRule: "Rule: 6200 CNC Tooling" },
  { id: "BNK-905", date: "2026-05-10", account: "1100 Operating Checking", payee: "CASEY'S FLEET FUEL", memo: "Off-road diesel + crew trucks", amount: "-512.40", status: "Split" },
];

export interface DemoFixedAsset {
  id: string;
  name: string;
  inServiceDate: string;
  costBasis: string;
  macrsClass: string;
  sec179Taken: string;
  accumDepr: string;
  netBookValue: string;
  status: "Active" | "Disposed (Form 4797)";
}

export const DEMO_FIXED_ASSETS: DemoFixedAsset[] = [
  { id: "FA-001", name: "Haas VF-4SS 5-Axis Vertical Machining Center", inServiceDate: "2024-03-15", costBasis: "168000.00", macrsClass: "7-Year GDS", sec179Taken: "25000.00", accumDepr: "36250.00", netBookValue: "131750.00", status: "Active" },
  { id: "FA-002", name: "Bobcat T76 Track Loader / Skid Steer", inServiceDate: "2025-02-01", costBasis: "80000.00", macrsClass: "5-Year GDS", sec179Taken: "0.00", accumDepr: "11200.00", netBookValue: "68800.00", status: "Active" },
  { id: "FA-003", name: "2025 Ford F-350 Crew Cab & 20ft Trailer", inServiceDate: "2025-04-10", costBasis: "94000.00", macrsClass: "5-Year GDS", sec179Taken: "0.00", accumDepr: "5000.00", netBookValue: "89000.00", status: "Active" },
];

export interface DemoLoan {
  id: string;
  lender: string;
  glAccount: string;
  kind: "Term Loan" | "Line of Credit";
  principalRemaining: string;
  aprPct: string;
  monthlyPayment: string;
  nextDueDate: string;
}

export const DEMO_LOANS: DemoLoan[] = [
  { id: "LOAN-2500-01", lender: "Haas Factory Outlet Finance", glAccount: "2500", kind: "Term Loan", principalRemaining: "148200.00", aprPct: "6.25", monthlyPayment: "3214.80", nextDueDate: "2026-06-01" },
  { id: "LOC-2310-01", lender: "First National Commercial LOC", glAccount: "2310", kind: "Line of Credit", principalRemaining: "25000.00", aprPct: "7.75", monthlyPayment: "161.46", nextDueDate: "2026-06-05" },
];

export const DEMO_MASTER_ROWS: Record<MasterEntitySlug, Array<{ id: string; code: string; name: string; status: string; version: number; meta: string }>> = {
  companies: [{ id: "US01", code: "US01", name: "Apex Precision CNC & Services LLC", status: "active", version: 3, meta: "USD · FY Jan · cnc_job_shop" }],
  plants: [
    { id: "US01-01", code: "US01-01", name: "Des Moines Main Machine Shop", status: "active", version: 2, meta: "IA, US · 5 Work Centers" },
    { id: "US01-02", code: "US01-02", name: "Ankeny Turf & Fleet Yard", status: "active", version: 1, meta: "IA, US · Field Dispatch" },
  ],
  bins: [
    { id: "RACK-B2-04", code: "RACK-B2-04", name: "Aluminum Flat Bar Rack B2", status: "active", version: 1, meta: "Plant US01-01 · 6-dp Remnants" },
    { id: "FG-A01", code: "FG-A01", name: "Finished Goods Aisle A1", status: "active", version: 1, meta: "Plant US01-01 · Serialized" },
  ],
  customers: [
    { id: "CUST-AERO-01", code: "AERO-01", name: "AeroDynamics Systems", status: "active", version: 4, meta: "Net 30 · AS9102 + CoC Required" },
    { id: "CUST-MED-08", code: "MED-08", name: "MedDevice Precision", status: "active", version: 2, meta: "Net 30 · Lot Traceable" },
    { id: "CUST-OAK-01", code: "OAK-01", name: "Oakridge Business Park", status: "active", version: 1, meta: "Friday Recurring Route · Net 15" },
  ],
  vendors: [
    { id: "VEND-TK-01", code: "TK-METAL", name: "OnlineMetals / ThyssenKrupp", status: "active", version: 2, meta: "Bar Stock · MTR Included" },
    { id: "VEND-ANO-02", code: "MW-ANO", name: "Midwest Anodize & Plating LLC", status: "active", version: 3, meta: "1099-NEC · Outside Process" },
  ],
  items: DEMO_ENGINEERING_PARTS.map((p, i) => ({
    id: p.id,
    code: p.id,
    name: `${p.name} (Rev ${p.revision})`,
    status: "active",
    version: i + 1,
    meta: `${p.material} · $${p.unitCost}`,
  })),
  "service-items": [
    { id: "SVC-MOW-COM", code: "MOW-COM", name: "Commercial Mowing & Edging", status: "active", version: 1, meta: "$95.00 / visit · Taxable IA" },
    { id: "SVC-FERT-4", code: "FERT-4", name: "4-Step Turf Fertilization", status: "active", version: 1, meta: "$140.00 / app" },
  ],
  boms: [{ id: "BOM-PUMP-ASM-C", code: "BOM-PUMP-C", name: "Pump Assembly Rev C (4 lines)", status: "released", version: 3, meta: "CAD-synced · SHA 9b4f2e8c" }],
  routings: [{ id: "RTG-MNT-401", code: "RTG-401", name: "Haas VF-4SS Op10/Op20 + CMM", status: "released", version: 2, meta: "17.5 min cycle · 2 setups" }],
  "work-centers": DEMO_CM25_GANTT.map((wc, i) => ({
    id: wc.workCenterId,
    code: wc.workCenterId,
    name: wc.name,
    status: "active",
    version: i + 1,
    meta: `Plant ${wc.plant} · ${wc.utilizationPct}% load`,
  })),
  "sales-orders": [
    { id: "SO-2026-104", code: "SO-104", name: "AeroDynamics Systems — 12x Pump Manifold", status: "open", version: 2, meta: "$18,450.00 · Due 2026-05-16" },
    { id: "SO-2026-112", code: "SO-112", name: "MedDevice Precision — 20x Pump Manifold", status: "open", version: 1, meta: "$30,100.00 · Due 2026-05-19" },
  ],
  quotes: [{ id: "QTE-2026-088", code: "QTE-088", name: "AeroDynamics Qty Break (10/25/100 pcs)", status: "sent", version: 1, meta: "Mutually exclusive CNC matrix" }],
  "work-orders": [
    { id: "WO-8821", code: "WO-8821", name: "PRT-MNT-401 · 12 pcs (AeroDynamics)", status: "in_progress", version: 4, meta: "WC-HAAS-VF4 · Lot HT-AL6061-8841" },
    { id: "WO-8824", code: "WO-8824", name: "PRT-SHF-405 · 15 pcs (MedDevice)", status: "qa_hold", version: 2, meta: "0 QA inspections · CoC blocked" },
  ],
  "purchase-orders": [{ id: "PO-4418", code: "PO-4418", name: "OnlineMetals — 40x 304SS Plates + Bar Stock", status: "open", version: 2, meta: "$8,420.00 · ETA 2026-05-21" }],
  requisitions: [{ id: "PR-2026-309", code: "PR-309", name: "Carbide End Mills Restock (12 pcs)", status: "pending", version: 1, meta: "$648.00 · Auto-MRP" }],
  "planned-orders": [{ id: "PLO-5012", code: "PLO-5012", name: "Make 25x PRT-MNT-401 for SO-2026-112", status: "planned", version: 1, meta: "Start 2026-05-15 · Ready to convert" }],
  "fixed-assets": DEMO_FIXED_ASSETS.map((fa, i) => ({ id: fa.id, code: fa.id, name: fa.name, status: "active", version: i + 1, meta: `${fa.macrsClass} · NBV $${fa.netBookValue}` })),
  loans: DEMO_LOANS.map((l, i) => ({ id: l.id, code: l.glAccount, name: l.lender, status: "active", version: i + 1, meta: `${l.aprPct}% APR · Bal $${l.principalRemaining}` })),
  "tax-profiles": [{ id: "TAX-IA-POLK", code: "IA-POLK", name: "Iowa State + Polk County Local Option (7.0%)", status: "active", version: 1, meta: "Economic Nexus Verified" }],
  "recurring-schedules": DEMO_RECURRING_ROUTES.slice(0, 6).map((r, i) => ({ id: r.routeId, code: r.routeId, name: r.customer, status: "active", version: i + 1, meta: `${r.frequency} · $${r.rate}` })),
  "bank-connections": [{ id: "BC-FNB-1100", code: "1100", name: "First National Operating Checking (OFX/CSV)", status: "active", version: 1, meta: "Last import 2026-05-14" }],
};
