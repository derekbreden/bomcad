/**
 * Customer #6 — Brenner-Kessler Industrial Systems (`BKQ` Production HANA SQL Full-Copy Sandbox)
 *
 * Deterministic fallback dataset matching every exact H6-01..H6-21 value from `customer_scenarios.md`
 * for Local Studio Preview mode. When `isLiveServerConnected === true`, views query the live
 * `/api/v2/tenants/{tenant}/hana/*` endpoints directly and surface honest red error toasts on 4xx/5xx.
 */

import type { EngineeringPart } from "./demoWorkspace";

export const HANA_SANDBOX_TENANT_SLUG = "brenner-kessler-bkq";

export function isHanaSandboxTenant(slug: string): boolean {
  const lower = slug.toLowerCase();
  return lower === HANA_SANDBOX_TENANT_SLUG || lower.includes("bkq") || lower.includes("hana");
}

// ============================================================================
// Persona 1 — Viktor Lindholm (Basis, Coverage, ZZ_* Search & Compare Source)
// ============================================================================

export interface HanaTableCoverageItem {
  table: string;
  domain: string;
  bucket: "mapped" | "raw_custom" | "unmapped";
  rows: number;
  columnsTotal: number;
  columnsMapped: number;
  columnsExtension: number;
  destination: string;
  reason?: string;
}

export interface HanaExtensionSearchMatch {
  id: string;
  table: string;
  column: string;
  value: string;
  entityKind: string;
  entityId: string;
  sapKey: string;
  summary: string;
  zzExtensions: Record<string, string>;
}

export interface HanaParityChecksumRow {
  id: string;
  scope: string;
  company: string;
  currency: "USD" | "EUR" | "JPY";
  tableGroup: string;
  sourceTotal: string;
  sandboxTotal: string;
  variance: string;
  scalingNote: string;
}

export const BKQ_COVERAGE_SUMMARY = {
  sid: "BKQ",
  schema: "SAPHANADB",
  mandt: "100",
  asOfDate: "2026-06-15",
  readOnlyUser: "BOMCAD_RO",
  piiMasked: true,
  tablesDiscovered: 64,
  tablesMapped: 52,
  tablesPreservedRaw: 12,
  tablesSilentDrops: 0,
  columnsTotal: 1840,
  columnsMappedFirstClass: 1412,
  columnsPreservedExtensions: 428,
  columnCoveragePct: "100.0%",
  decoyClientsExcluded: ["000 (999 EA MARD decoy)", "200 (€500,000 ACDOCA training decoy)"],
  tcurxNote: "TCURX JPY (CURRDEC 0) ×100 · PO 4500088104 RAW 125.00 → ¥12,500/ea · ACDOCA 1900004891 RAW 15425.00 → ¥1,542,500",
  tcurrNote: "TCURR GDATU 79739384 → 2026-06-15 · UKURS -154.25000 (1 USD = 154.25 JPY) · 1 EUR = 1.08500 USD",
  bpDualRoleNote: "BP-0000104200 (Nordic Marine Hydraulics AS) links Customer 0000104200 + Vendor 0000204200 · IBAN NO00-MASK-0042 · VAT NO-MASK-94200 · bp-0000104200@sandbox.invalid",
};

export const BKQ_TABLE_COVERAGE: HanaTableCoverageItem[] = [
  { table: "T001 / T001W / T001K / T001L", domain: "Basis & Org", bucket: "mapped", rows: 18, columnsTotal: 62, columnsMapped: 54, columnsExtension: 8, destination: "Operations → Master Data (21)" },
  { table: "TCURX / TCURR / TCURF", domain: "Currency & FX", bucket: "mapped", rows: 42, columnsTotal: 29, columnsMapped: 29, columnsExtension: 0, destination: "Operations → Integrations & Import" },
  { table: "BUT000 / BUT100 / BUT0BK / ADR6", domain: "Business Partners (PII Masked)", bucket: "mapped", rows: 164, columnsTotal: 96, columnsMapped: 78, columnsExtension: 18, destination: "Operations → Master Data (21)" },
  { table: "VBAK / VBAP / PRCD_ELEMENTS", domain: "Sales SD & Pricing", bucket: "mapped", rows: 312, columnsTotal: 148, columnsMapped: 112, columnsExtension: 36, destination: "Operations → Sales & CPQ" },
  { table: "VBPA / VBFA / VBEP / UKMBP_CMS_SGM", domain: "Partners, Flow & Credit", bucket: "mapped", rows: 486, columnsTotal: 114, columnsMapped: 96, columnsExtension: 18, destination: "Operations → Sales & CPQ" },
  { table: "MARD / MSLB / MSKA / MKOL / MCHB / QALS", domain: "5-Way Special Stock & Batches", bucket: "mapped", rows: 245, columnsTotal: 132, columnsMapped: 108, columnsExtension: 24, destination: "Operations → Inventory & Remnants" },
  { table: "MARA / MARC / STKO / STPO / EQUK / EQUP", domain: "MRP, Date-Effective BOM & Quotas", bucket: "mapped", rows: 528, columnsTotal: 196, columnsMapped: 152, columnsExtension: 44, destination: "Operations → Planning (MD04 / MD07 / APS)" },
  { table: "EKKO / EKPO / EKBE / EORD / RESB", domain: "Procurement & Subcontracting", bucket: "mapped", rows: 410, columnsTotal: 164, columnsMapped: 130, columnsExtension: 34, destination: "Operations → Planning (MD04 / MD07 / APS)" },
  { table: "ACDOCA / BKPF / RBKP / RSEG / SKA1", domain: "Dual-Ledger Finance & MIRO", bucket: "mapped", rows: 1280, columnsTotal: 268, columnsMapped: 204, columnsExtension: 64, destination: "Books → Reports & CPA" },
  { table: "CSKS / CEPC / PRPS / ANLA / ANLC / CKMLCR", domain: "CO, Dual-Book Assets & Material Ledger", bucket: "mapped", rows: 294, columnsTotal: 174, columnsMapped: 138, columnsExtension: 36, destination: "Books → Reports & CPA" },
  { table: "AENR / AEOI / AFKO / DRAW / DRAD / CABN / AUSP / T141", domain: "Engineering PLM, ECM & DMS", bucket: "mapped", rows: 368, columnsTotal: 218, columnsMapped: 171, columnsExtension: 47, destination: "Engineering → Changes & ECO / Parts & 3D" },
  { table: "ZBK_ECO_REDLINE", domain: "Custom Z* Table (Preserved Raw)", bucket: "raw_custom", rows: 14, columnsTotal: 12, columnsMapped: 0, columnsExtension: 12, destination: "Custom Z* Explorer (14 rows searchable)" },
  { table: "ZBK_ATEX_CERT_LOG", domain: "Custom Z* Table (Preserved Raw)", bucket: "raw_custom", rows: 28, columnsTotal: 10, columnsMapped: 0, columnsExtension: 10, destination: "Custom Z* Explorer (28 rows searchable)" },
  { table: "ZBK_VENDOR_SCORECARD", domain: "Custom Z* Table (Preserved Raw)", bucket: "raw_custom", rows: 19, columnsTotal: 9, columnsMapped: 0, columnsExtension: 9, destination: "Custom Z* Explorer (19 rows searchable)" },
  { table: "TST03", domain: "Basis Spool (Excluded)", bucket: "unmapped", rows: 412, columnsTotal: 14, columnsMapped: 0, columnsExtension: 0, destination: "Not Imported (Explicit)", reason: "Transient ABAP spool print blobs; no operational ERP or financial state needed in sandbox." },
  { table: "PCL2", domain: "HR Payroll Cluster (Excluded)", bucket: "unmapped", rows: 88, columnsTotal: 18, columnsMapped: 0, columnsExtension: 0, destination: "Not Imported (Explicit)", reason: "Restricted HR payroll cluster containing employee salary PII outside manufacturing/close scope." },
  { table: "BALHDR", domain: "Basis Application Log (Excluded)", bucket: "unmapped", rows: 1920, columnsTotal: 16, columnsMapped: 0, columnsExtension: 0, destination: "Not Imported (Explicit)", reason: "Ephemeral ABAP background job trace headers; replaced by deterministic Bomcad audit logs." },
];

export const BKQ_EXTENSION_SEARCH_INDEX: HanaExtensionSearchMatch[] = [
  {
    id: "ext-eccn-1",
    table: "MARA",
    column: "ZZ_EXPORT_ECCN",
    value: "2B201",
    entityKind: "Material",
    entityId: "BK-HSG-400",
    sapKey: "MARA / 100 / BK-HSG-400",
    summary: "ATEX Flameproof Housing 400 (Stuttgart Plant 2010 · Dual-Use Export Control)",
    zzExtensions: {
      ZZ_EXPORT_ECCN: "2B201",
      ZZ_ROHS_CERT: "ROHS3-2026-DE",
      Z_ALLOY: "316L-VAR",
    },
  },
  {
    id: "ext-tag-1",
    table: "VBAP",
    column: "ZZ_TAG_NO",
    value: "XV-4401A/B",
    entityKind: "Sales Order Line",
    entityId: "SO 0000501887",
    sapKey: "VBAP / 100 / 0000501887 / 000010",
    summary: "Chevron Gulf Offshore KMAT Servo Actuator Call-Off (Contract 40000112 · GULF-PLATFORM-7)",
    zzExtensions: {
      ZZ_TAG_NO: "XV-4401A/B",
      ZZ_END_USE_PROJECT: "GULF-PLATFORM-7",
      CUOBJ: "000000000000948120",
    },
  },
  {
    id: "ext-proj-1",
    table: "VBAK",
    column: "ZZ_END_USE_PROJECT",
    value: "GULF-PLATFORM-7",
    entityKind: "Sales Order Header",
    entityId: "SO 0000501887",
    sapKey: "VBAK / 100 / 0000501887",
    summary: "Offshore Energy Project Header Tag on Contract Call-Off 0000501887",
    zzExtensions: {
      ZZ_END_USE_PROJECT: "GULF-PLATFORM-7",
      ZZ_TAG_NO: "XV-4401A/B",
    },
  },
  {
    id: "ext-heat-1",
    table: "MCH1",
    column: "ZZ_HEAT_LOT",
    value: "HL-JP-88412",
    entityKind: "Batch",
    entityId: "B2026-099",
    sapKey: "MCHB / 3010 / 3001 / B2026-099",
    summary: "Valid Viton Seal Batch (50 EA · VFDAT 2028-05-31 · MTR-HL-JP-88412)",
    zzExtensions: {
      ZZ_HEAT_LOT: "HL-JP-88412",
      ZZ_MILL_CERT_URL: "dms://MTR-HL-JP-88412",
      VFDAT: "2028-05-31",
    },
  },
  {
    id: "ext-prodline-1",
    table: "ACDOCA",
    column: "ZZ_PRODUCT_LINE",
    value: "ACTUATORS",
    entityKind: "Universal Journal",
    entityId: "1500000912/000004",
    sapKey: "ACDOCA / 0L / 3000 / 2026 / 1500000912 / 000004",
    summary: "CO-PA Margin Slice ACTUATORS across BK-DE 2000 & BK-JP 3000",
    zzExtensions: {
      ZZ_PRODUCT_LINE: "ACTUATORS",
      PRCTR: "PC-DRIVES",
      RCNTR: "CC-2010-ASM",
    },
  },
  {
    id: "ext-custom-redline",
    table: "ZBK_ECO_REDLINE",
    column: "CUSTOM_TABLE (14 rows)",
    value: "ECM 5000000412 · 14 rows preserved",
    entityKind: "Custom Z* Table",
    entityId: "ZBK_ECO_REDLINE",
    sapKey: "SAPHANADB.ZBK_ECO_REDLINE / MANDT 100 (14 rows)",
    summary: "ATEX housing boss +4.5 mm redline markup notes linked to AENR 5000000412 & BK-HSG-400 Rev 03",
    zzExtensions: {
      TABLE_NAME: "ZBK_ECO_REDLINE",
      ROW_COUNT: "14",
      AENNR: "5000000412",
      MATNR: "BK-HSG-400",
    },
  },
];

export const BKQ_PARITY_CHECKSUMS: HanaParityChecksumRow[] = [
  {
    id: "chk-jp-acdoca",
    scope: "BK-JP (3000 · JPY)",
    company: "3000",
    currency: "JPY",
    tableGroup: "ACDOCA 0L AP Invoice 1900004891",
    sourceTotal: "¥1,542,500",
    sandboxTotal: "¥1,542,500",
    variance: "0.00",
    scalingNote: "TCURX JPY ×100 (RAW 15425.00 → ¥1,542,500; NOT ¥15,425)",
  },
  {
    id: "chk-jp-po",
    scope: "BK-JP (3000 · JPY)",
    company: "3000",
    currency: "JPY",
    tableGroup: "EKPO / EKBE PO 4500088104",
    sourceTotal: "¥1,250,000",
    sandboxTotal: "¥1,250,000",
    variance: "0.00",
    scalingNote: "TCURX JPY ×100 (RAW 125.00 × 100 EA → ¥1,250,000)",
  },
  {
    id: "chk-de-acdoca",
    scope: "BK-DE (2000 · EUR)",
    company: "2000",
    currency: "EUR",
    tableGroup: "ACDOCA 0L / 2L Dual-Ledger Tie-Out",
    sourceTotal: "€412,850.00",
    sandboxTotal: "€412,850.00",
    variance: "0.00",
    scalingNote: "0L IFRS & 2L US GAAP isolated (0 double-counting)",
  },
  {
    id: "chk-us-sd",
    scope: "BK-US (1000 · USD)",
    company: "1000",
    currency: "USD",
    tableGroup: "VBAP / PRCD_ELEMENTS + Consolidated BS",
    sourceTotal: "$1,482,910.00",
    sandboxTotal: "$1,482,910.00",
    variance: "0.00",
    scalingNote: "TCURR 79739384 (2026-06-15) · 1 EUR = 1.08500 USD",
  },
];

// ============================================================================
// Persona 2 — Elena Rostova (Sales SD, Pricing, VBPA, VBFA, KMAT & Returns)
// ============================================================================

export interface HanaPricingStep {
  step: number;
  kschl: string;
  label: string;
  rate: string;
  amount: string;
  currency: "EUR" | "USD";
  statistical?: boolean;
  isTotal?: boolean;
}

export interface HanaPartnerRow {
  parvw: "AG" | "WE" | "RE" | "RG";
  role: string;
  partnerId: string;
  name: string;
  city: string;
  provenance: string;
}

export interface HanaVbfaHop {
  seq: number;
  docNumber: string;
  vbtyp: string;
  docType: string;
  table: string;
  status: string;
  detail: string;
}

export interface HanaSalesOrderLine {
  posnr: string;
  matnr: string;
  description: string;
  orderedQty: number;
  shippedQty: number;
  openQty: number;
  unit: string;
  netValue: string;
  currency: "EUR" | "USD";
  deliveryBlock?: string;
  rejectionCode?: string;
  rejectionLabel?: string;
  cuobj?: string;
  zzTagNo?: string;
}

export interface HanaSalesOrder {
  vbeln: string;
  auart: "OR" | "RE" | "CR";
  company: string;
  vkorg: string;
  currency: "EUR" | "USD";
  customerId: string;
  customerName: string;
  knumv: string;
  vgbel?: string;
  zzEndUseProject?: string;
  cmgst?: "B" | "A";
  creditLimit?: string;
  creditExposure?: string;
  creditOverLimit?: string;
  lifsk?: string;
  faksk?: string;
  orderNetTotal: string;
  vprsCost?: string;
  marginAmount?: string;
  marginPct?: string;
  lines: HanaSalesOrderLine[];
  pricingWaterfall: HanaPricingStep[];
  partners: HanaPartnerRow[];
  vbfaFlow: HanaVbfaHop[];
  kmatConfig?: {
    cuobj: string;
    material: string;
    strategy: string;
    zzTagNo: string;
    characteristics: Array<{ name: string; value: string; surcharge?: string }>;
  };
  returnInfo?: {
    originalInvoice: string;
    returnDelivery: string;
    bwart: string;
    stockBucket: string;
    mrpOutboundDemand: number;
    creditMemoId: string;
    creditMemoFaksk: string;
    claimedAmount: string;
    netAfterRestock: string;
    restockCondition: string;
    disputeAmount: string;
    pendingVbrk: string;
  };
}

export const BKQ_SALES_ORDERS: HanaSalesOrder[] = [
  {
    vbeln: "0000501422",
    auart: "OR",
    company: "2000 BK-DE",
    vkorg: "2000",
    currency: "EUR",
    customerId: "0000104200",
    customerName: "Nordic Marine Hydraulics AS",
    knumv: "1000842110",
    cmgst: "B",
    creditLimit: "€300,000.00",
    creditExposure: "€318,400.00",
    creditOverLimit: "+€18,400.00",
    lifsk: "Z2",
    faksk: "02",
    orderNetTotal: "€68,760.00",
    vprsCost: "€47,680.00",
    marginAmount: "€21,080.00",
    marginPct: "30.66%",
    lines: [
      {
        posnr: "000010",
        matnr: "BK-VLV-400",
        description: "ATEX Proportional Hydraulic Valve 400",
        orderedQty: 4,
        shippedQty: 2,
        openQty: 2,
        unit: "EA",
        netValue: "€68,760.00",
        currency: "EUR",
      },
      {
        posnr: "000020",
        matnr: "BK-VLV-400-SPARE",
        description: "Spare Cartridge Assembly (Engineering Hold)",
        orderedQty: 2,
        shippedQty: 0,
        openQty: 2,
        unit: "EA",
        netValue: "€8,400.00",
        currency: "EUR",
        deliveryBlock: "LIFSK Z2 · Engineering Sign-Off Required",
      },
    ],
    pricingWaterfall: [
      { step: 10, kschl: "PR00", label: "Base List Price", rate: "€18,500.00 / EA", amount: "€74,000.00", currency: "EUR" },
      { step: 20, kschl: "K004", label: "Material Discount (-6.00%)", rate: "-€1,110.00 / EA", amount: "-€4,440.00", currency: "EUR" },
      { step: 30, kschl: "ZK07", label: "Frame-Contract Rebate", rate: "-€450.00 / EA", amount: "-€1,800.00", currency: "EUR" },
      { step: 40, kschl: "ZF00", label: "Export / Hazmat Crate Surcharge", rate: "Fixed", amount: "+€320.00", currency: "EUR" },
      { step: 50, kschl: "HD00", label: "Freight (Header Apportioned)", rate: "Apportioned", amount: "+€680.00", currency: "EUR" },
      { step: 60, kschl: "MWST", label: "Intra-EU / Export Tax (Code A0)", rate: "0.00%", amount: "€0.00", currency: "EUR" },
      { step: 70, kschl: "NETWR", label: "Net Value (VBAP.NETWR)", rate: "Active Total", amount: "€68,760.00", currency: "EUR", isTotal: true },
      { step: 80, kschl: "VPRS", label: "Internal Standard Cost (Statistical KSTAT=X)", rate: "€11,920.00 / EA", amount: "€47,680.00", currency: "EUR", statistical: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000104200", name: "Nordic Marine Hydraulics AS", city: "Bergen, NO", provenance: "BP-0000104200 (Dual-Role Customer/Vendor)" },
      { parvw: "WE", role: "Ship-To", partnerId: "0000104200", name: "Nordic Marine Bergen Wharf", city: "Bergen, NO", provenance: "Export A0 · DAP Bergen" },
      { parvw: "RE", role: "Bill-To", partnerId: "0000104200", name: "Nordic Marine Accounts Payable", city: "Bergen, NO", provenance: "Invoice Routing · Masked PII" },
      { parvw: "RG", role: "Payer", partnerId: "0000104200", name: "Nordic Marine Treasury", city: "Bergen, NO", provenance: "UKMBP_CMS_SGM 2000 Credit Segment" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "0000501422", vbtyp: "C", docType: "Sales Order", table: "VBAK/VBAP", status: "Credit Blocked", detail: "4 EA ordered · CMGST B (+€18,400 over limit)" },
      { seq: 2, docNumber: "0080019201", vbtyp: "J", docType: "Outbound Delivery", table: "LIKP/LIPS", status: "Partial 2 EA", detail: "2 EA shipped prior to hold · 2 EA remaining open" },
      { seq: 3, docNumber: "4900080910", vbtyp: "R", docType: "PGI Goods Issue", table: "MATDOC", status: "Posted (601)", detail: "2 EA BK-VLV-400 issued from Plant 2010" },
    ],
  },
  {
    vbeln: "0000501887",
    auart: "OR",
    company: "1000 BK-US",
    vkorg: "1000",
    currency: "USD",
    customerId: "0000108100",
    customerName: "Chevron Gulf Offshore Inc.",
    knumv: "1000849904",
    vgbel: "40000112",
    zzEndUseProject: "GULF-PLATFORM-7",
    cmgst: "B",
    creditLimit: "$750,000.00",
    creditExposure: "$778,200.00",
    creditOverLimit: "+$28,200.00",
    lifsk: "Z1",
    faksk: "02",
    orderNetTotal: "$111,700.00",
    vprsCost: "$74,200.00",
    marginAmount: "$37,500.00",
    marginPct: "33.57%",
    lines: [
      {
        posnr: "000010",
        matnr: "BK-ACT-SERVO-KMAT",
        description: "Explosion-Proof Servo Actuator (MTO Strategy 20)",
        orderedQty: 2,
        shippedQty: 1,
        openQty: 1,
        unit: "EA",
        netValue: "$111,700.00",
        currency: "USD",
        cuobj: "000000000000948120",
        zzTagNo: "XV-4401A/B",
      },
    ],
    pricingWaterfall: [
      { step: 10, kschl: "PR00", label: "KMAT Base Actuator Price", rate: "$50,000.00 / EA", amount: "$100,000.00", currency: "USD" },
      { step: 20, kschl: "VA00", label: "Variant Surcharge: ATEX_ZONE1", rate: "+$4,200.00 / EA", amount: "+$8,400.00", currency: "USD" },
      { step: 30, kschl: "VA00", label: "Variant Surcharge: NORSOK_M501 Coating", rate: "+$1,650.00 / EA", amount: "+$3,300.00", currency: "USD" },
      { step: 40, kschl: "MWST", label: "Export Tax (DAP Stavanger, NO)", rate: "0.00%", amount: "$0.00", currency: "USD" },
      { step: 50, kschl: "NETWR", label: "Net Value (VBAP.NETWR)", rate: "Active Total", amount: "$111,700.00", currency: "USD", isTotal: true },
      { step: 60, kschl: "VPRS", label: "Internal Standard Cost (Statistical KSTAT=X)", rate: "$37,100.00 / EA", amount: "$74,200.00", currency: "USD", statistical: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000108100", name: "Chevron Gulf Offshore Inc.", city: "Houston, TX", provenance: "Contract 40000112 Commercial Owner" },
      { parvw: "WE", role: "Ship-To", partnerId: "0000108104", name: "Stavanger Marine Yard AS", city: "Stavanger, NO", provenance: "Drives Export Tax 0% & DAP Stavanger" },
      { parvw: "RE", role: "Bill-To", partnerId: "0000108109", name: "Chevron Europe Shared Services Ltd", city: "London, UK", provenance: "Receives Commercial Invoice PDF" },
      { parvw: "RG", role: "Payer", partnerId: "0000108112", name: "Chevron Treasury B.V.", city: "Rotterdam, NL", provenance: "Owns AR Subledger Open Item 1400008812" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "40000112", vbtyp: "G", docType: "Value Contract", table: "VBAK", status: "Active", detail: "Master offshore frame agreement (VGBEL)" },
      { seq: 2, docNumber: "0000501887", vbtyp: "C", docType: "Sales Order", table: "VBAK/VBAP", status: "Open 1/2 EA", detail: "BK-ACT-SERVO-KMAT · ZZ_TAG_NO XV-4401A/B" },
      { seq: 3, docNumber: "0080019410", vbtyp: "J", docType: "Outbound Delivery", table: "LIKP/LIPS", status: "Partial 1 EA", detail: "Ship-To WE 0000108104 Stavanger Marine Yard" },
      { seq: 4, docNumber: "4900081204", vbtyp: "R", docType: "PGI MatDoc (601 E)", table: "MATDOC", status: "Posted", detail: "BWART 601 E consumed from MSKA MTO Stock" },
      { seq: 5, docNumber: "9000041920", vbtyp: "M", docType: "Billing Invoice", table: "VBRK/VBRP", status: "Billed", detail: "Bill-To RE 0000108109 London Shared Services" },
      { seq: 6, docNumber: "1400008812", vbtyp: "+", docType: "ACDOCA AR Doc", table: "ACDOCA", status: "Open AR", detail: "Posted to Payer RG 0000108112 Rotterdam Treasury" },
    ],
    kmatConfig: {
      cuobj: "000000000000948120",
      material: "BK-ACT-SERVO-KMAT",
      strategy: "MTO Strategy 20 (MSKA E-Stock)",
      zzTagNo: "XV-4401A/B",
      characteristics: [
        { name: "TORQUE_NM", value: "4500" },
        { name: "ATEX_ZONE", value: "ZONE1", surcharge: "VA00 +$4,200.00 / ea" },
        { name: "FLANGE_STD", value: "ISO5211_F16" },
        { name: "COATING", value: "NORSOK_M501", surcharge: "VA00 +$1,650.00 / ea" },
      ],
    },
  },
  {
    vbeln: "0000600311",
    auart: "RE",
    company: "2000 BK-DE",
    vkorg: "2000",
    currency: "EUR",
    customerId: "0000104200",
    customerName: "Nordic Marine Hydraulics AS",
    knumv: "1000851102",
    vgbel: "9000040991",
    faksk: "08",
    orderNetTotal: "€18,500.00",
    lines: [
      {
        posnr: "000010",
        matnr: "BK-VLV-400",
        description: "Returned Damaged Valve (PSTYV REN · BWART 651 → MARD.RETME)",
        orderedQty: 1,
        shippedQty: 1,
        openQty: 0,
        unit: "EA",
        netValue: "€18,500.00",
        currency: "EUR",
      },
      {
        posnr: "000020",
        matnr: "BK-ACT-SEAL-KIT",
        description: "Cancelled Seal Kit (Excluded from Open Backlog & Revenue)",
        orderedQty: 1,
        shippedQty: 0,
        openQty: 0,
        unit: "EA",
        netValue: "€0.00",
        currency: "EUR",
        rejectionCode: "04",
        rejectionLabel: "ABGRU 04 · Cancelled by Customer",
      },
    ],
    pricingWaterfall: [
      { step: 10, kschl: "PR00", label: "Customer Claimed Credit", rate: "Original Invoice", amount: "€22,400.00", currency: "EUR" },
      { step: 20, kschl: "ZRSK", label: "Restocking Fee Condition (-15% Dispute)", rate: "-15.00%", amount: "-€3,900.00", currency: "EUR" },
      { step: 30, kschl: "NETWR", label: "Approved Net Credit Pending QA", rate: "CR 0000700109", amount: "€18,500.00", currency: "EUR", isTotal: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000104200", name: "Nordic Marine Hydraulics AS", city: "Bergen, NO", provenance: "Original Invoice 9000040991" },
      { parvw: "WE", role: "Return Plant", partnerId: "2010", name: "Stuttgart Returns Inspection Dock", city: "Stuttgart, DE", provenance: "BWART 651 → MARD.RETME (Blocked ATP)" },
      { parvw: "RE", role: "Credit Memo", partnerId: "0000104200", name: "Nordic Marine AP", city: "Bergen, NO", provenance: "CR 0000700109 · FAKSK 08" },
      { parvw: "RG", role: "Payer", partnerId: "0000104200", name: "Nordic Marine Treasury", city: "Bergen, NO", provenance: "Pending VBRK 9000042105" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "9000040991", vbtyp: "M", docType: "Original Invoice", table: "VBRK", status: "Referenced", detail: "Source billing document for return" },
      { seq: 2, docNumber: "0000600311", vbtyp: "H", docType: "Return Order (RE)", table: "VBAK/VBAP", status: "0 MRP Demand", detail: "Line 20 rejected ABGRU=04 (€0.00 backlog)" },
      { seq: 3, docNumber: "0084001102", vbtyp: "T", docType: "Return Delivery", table: "LIKP/LIPS", status: "BWART 651", detail: "1 EA landed in MARD.RETME (blocked ATP)" },
      { seq: 4, docNumber: "0000700109", vbtyp: "K", docType: "Credit Memo Req", table: "VBAK", status: "FAKSK 08 Hold", detail: "€3,900 ZRSK restocking dispute awaiting QA" },
      { seq: 5, docNumber: "9000042105", vbtyp: "O", docType: "Credit Memo", table: "VBRK", status: "Pending QA", detail: "Will post €18,500.00 net upon QA verdict" },
    ],
    returnInfo: {
      originalInvoice: "9000040991",
      returnDelivery: "0084001102",
      bwart: "651",
      stockBucket: "CustomerReturns (MARD.RETME · Blocked from ATP)",
      mrpOutboundDemand: 0,
      creditMemoId: "0000700109",
      creditMemoFaksk: "08 (Check Credit Memo)",
      claimedAmount: "€22,400.00",
      netAfterRestock: "€18,500.00",
      restockCondition: "ZRSK (-15% Restocking)",
      disputeAmount: "€3,900.00",
      pendingVbrk: "9000042105",
    },
  },
];

// ============================================================================
// Persona 3 — Kenji Takahashi (5-Way MMBE, Batch Expiry, MD04 & EKBE/EORD)
// ============================================================================

export interface HanaSpecialStockRow {
  id: string;
  sapTable: "MARD" | "MSLB" | "MSKA" | "MKOL" | "MCHB";
  specialStockIndicator: string;
  bucketLabel: string;
  plant: string;
  sloc: string;
  material: string;
  batchOrOwner: string;
  qty: number;
  unit: string;
  nettableForMrp: boolean;
  glAccount: string;
  valuation: string;
  expiryDate?: string;
  expired?: boolean;
  qalsLot?: string;
  zzHeatLot?: string;
  note: string;
}

export const BKQ_SPECIAL_STOCK_ROWS: HanaSpecialStockRow[] = [
  {
    id: "mmbe-mard-unres",
    sapTable: "MARD",
    specialStockIndicator: "Own (LABST)",
    bucketLabel: "Unrestricted",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "Own Plant Stock",
    qty: 40,
    unit: "EA",
    nettableForMrp: true,
    glAccount: "1300",
    valuation: "$19,600.00",
    note: "Available for unrestricted Plant 1010 ATP & MRP netting",
  },
  {
    id: "mmbe-mard-insme",
    sapTable: "MARD",
    specialStockIndicator: "QM (INSME)",
    bucketLabel: "Quality Inspection",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "QALS 01000049210",
    qty: 12,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1300",
    valuation: "$5,880.00",
    qalsLot: "01000049210",
    note: "Open QALS Inspection Lot 01000049210 — Usage Decision pending",
  },
  {
    id: "mmbe-mard-speme",
    sapTable: "MARD",
    specialStockIndicator: "Blocked (SPEME)",
    bucketLabel: "Blocked Stock",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "MRB Quarantine",
    qty: 6,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1300",
    valuation: "$2,940.00",
    note: "Non-nettable blocked stock (MARD.SPEME)",
  },
  {
    id: "mmbe-mslb-o",
    sapTable: "MSLB",
    specialStockIndicator: "O · Subcontract",
    bucketLabel: "At Subcontractor (O)",
    plant: "3010",
    sloc: "SUB-JP",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "VEND-JP-COAT (Nagoya Plating)",
    qty: 25,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1315",
    valuation: "¥1,875,000",
    note: "Owned by BK-JP in GL 1315; excluded from Plant 1010 & unrestricted ATP",
  },
  {
    id: "mmbe-mska-e",
    sapTable: "MSKA",
    specialStockIndicator: "E · MTO Sales Order",
    bucketLabel: "MTO Sales Order (E)",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "SO 0000501887 / 000010",
    qty: 18,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1320",
    valuation: "$8,820.00",
    note: "Strictly pegged to Chevron Gulf Offshore SO 0000501887/000010 (invisible to MTS)",
  },
  {
    id: "mmbe-mkol-k",
    sapTable: "MKOL",
    specialStockIndicator: "K · Consignment",
    bucketLabel: "Vendor Consignment (K)",
    plant: "1010",
    sloc: "1001",
    material: "BK-SEAL-VITON-80",
    batchOrOwner: "VEND-PARKER (Parker Hannifin)",
    qty: 100,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "N/A (MRKO)",
    valuation: "$0.00",
    note: "Physically on shelf at $0.00 GL valuation until 411 K withdrawal triggers MRKO liability",
  },
  {
    id: "mmbe-mchb-expired",
    sapTable: "MCHB",
    specialStockIndicator: "Batch (VFDAT)",
    bucketLabel: "Expired Batch",
    plant: "3010",
    sloc: "3001",
    material: "BK-SEAL-VITON-80",
    batchOrOwner: "B2025-041",
    qty: 30,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1300",
    valuation: "¥270,000",
    expiryDate: "2026-05-31",
    expired: true,
    zzHeatLot: "HL-JP-77102",
    note: "EXPIRED 2026-05-31 (15 days past as-of 2026-06-15) — strictly excluded from MRP & ATP!",
  },
  {
    id: "mmbe-mchb-valid",
    sapTable: "MCHB",
    specialStockIndicator: "Batch (VFDAT)",
    bucketLabel: "Valid Batch",
    plant: "3010",
    sloc: "3001",
    material: "BK-SEAL-VITON-80",
    batchOrOwner: "B2026-099",
    qty: 50,
    unit: "EA",
    nettableForMrp: true,
    glAccount: "1300",
    valuation: "¥450,000",
    expiryDate: "2028-05-31",
    expired: false,
    zzHeatLot: "HL-JP-88412",
    note: "Nettable supply = 50 EA (out of 80 EA MARD.LABST; 30 EA expired B2025-041 excluded)",
  },
  {
    id: "mmbe-mard-retme",
    sapTable: "MARD",
    specialStockIndicator: "Returns (RETME)",
    bucketLabel: "Customer Returns",
    plant: "2010",
    sloc: "2001",
    material: "BK-VLV-400",
    batchOrOwner: "RE 0000600311 / BWART 651",
    qty: 1,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1350",
    valuation: "€11,920.00",
    note: "Customer return stock (MARD.RETME) — blocked from ATP & MRP",
  },
];

export interface HanaMrpExplosionRow {
  id: string;
  demandDate: string;
  plant: string;
  parentMaterial: string;
  component: string;
  ruleTag: string;
  reqQty: number;
  unit: string;
  plannedOrderOrPr: string;
  vendorOrSource: string;
  sapTable: string;
  sapKey: string;
  note: string;
}

export const BKQ_MRP_EXPLOSION_ROWS: HanaMrpExplosionRow[] = [
  {
    id: "mrp-bearing-june",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (10 EA)",
    component: "BK-BEARING-OLD",
    ruleTag: "AENR BOM · Valid <= 2026-06-30",
    reqQty: 10,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-601",
    vendorOrSource: "Legacy Bearing Stock / Buy",
    sapTable: "STPO / AENR",
    sapKey: "2010 / BK-ACT-4000 / 0010 (2024-01-01..2026-06-30)",
    note: "June demand (2026-06-22) explodes BK-BEARING-OLD prior to ECM 5000000412 cutover",
  },
  {
    id: "mrp-bearing-july",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (10 EA)",
    component: "BK-BEARING-CERAMIC",
    ruleTag: "AENR 5000000412 · DATUV 2026-07-01",
    reqQty: 10,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-701",
    vendorOrSource: "SKF Hybrid Ceramic",
    sapTable: "STPO / AENR",
    sapKey: "2010 / BK-ACT-4000 / 0015 · AENNR 5000000412",
    note: "July demand (2026-07-15) cuts over cleanly to BK-BEARING-CERAMIC (never silently dropped!)",
  },
  {
    id: "mrp-phantom-conn",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-PHANTOM-HARNESS (SOBSL 50)",
    component: "BK-CONN-M12",
    ruleTag: "Phantom Blow-Through (0 Phantom Orders)",
    reqQty: 40,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-610",
    vendorOrSource: "Phoenix Contact DE",
    sapTable: "MARC / STPO",
    sapKey: "2010 / BK-PHANTOM-HARNESS · SOBSL=50 DUMPS=X",
    note: "2× per actuator across 20 actuators; 0 planned orders generated for BK-PHANTOM-HARNESS",
  },
  {
    id: "mrp-phantom-cable",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-PHANTOM-HARNESS (SOBSL 50)",
    component: "BK-CABLE-SHLD",
    ruleTag: "Phantom Blow-Through (0 Phantom Orders)",
    reqQty: 30,
    unit: "M",
    plannedOrderOrPr: "PR-2010-611",
    vendorOrSource: "Lapp Kabel Stuttgart",
    sapTable: "MARC / STPO",
    sapKey: "2010 / BK-PHANTOM-HARNESS · SOBSL=50 DUMPS=X",
    note: "1.5 M per actuator across 20 actuators blown directly through phantom",
  },
  {
    id: "mrp-alpgr-heiden",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-ENC-HEIDEN",
    ruleTag: "ALPGR G1 · Priority 1 · EWAHR 70%",
    reqQty: 14,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-620 (Net 10)",
    vendorOrSource: "Heidenhain GmbH (4 EA on hand)",
    sapTable: "STPO (ALPGR/EWAHR)",
    sapKey: "2010 / BK-ACT-4000 / 0020 · ALPGR=G1 EWAHR=70",
    note: "14 + 6 = 20 encoders total across ALPGR G1 (never double-ordered as 40!)",
  },
  {
    id: "mrp-alpgr-renishaw",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-ENC-RENISHAW",
    ruleTag: "ALPGR G1 · Priority 2 · EWAHR 30%",
    reqQty: 6,
    unit: "EA",
    plannedOrderOrPr: "Covered by Stock (10 EA)",
    vendorOrSource: "Renishaw plc (10 EA on hand)",
    sapTable: "STPO (ALPGR/EWAHR)",
    sapKey: "2010 / BK-ACT-4000 / 0030 · ALPGR=G1 EWAHR=30",
    note: "30% share of 20 actuators = 6 EA (14 + 6 = 20 exact)",
  },
  {
    id: "mrp-quota-de",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-CASTING-400",
    ruleTag: "EQUK/EQUP Quota · 60% (QUPOS 001)",
    reqQty: 12,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-630",
    vendorOrSource: "VEND-DE-FOUNDRY (60%)",
    sapTable: "EQUK / EQUP",
    sapKey: "2010 / BK-CASTING-400 / QUPOS 001 (60%)",
    note: "60/40 quota split on 20 castings → 12 EA to VEND-DE-FOUNDRY",
  },
  {
    id: "mrp-quota-cz",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-CASTING-400",
    ruleTag: "EQUK/EQUP Quota · 40% (QUPOS 002)",
    reqQty: 8,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-631",
    vendorOrSource: "VEND-CZ-CAST (40%)",
    sapTable: "EQUK / EQUP",
    sapKey: "2010 / BK-CASTING-400 / QUPOS 002 (40%)",
    note: "60/40 quota split on 20 castings → 8 EA to VEND-CZ-CAST",
  },
];

export interface HanaProcureOrderRow {
  ebeln: string;
  plant: string;
  company: string;
  currency: "JPY" | "EUR" | "USD";
  vendorId: string;
  vendorName: string;
  material: string;
  pstyp: string;
  orderedQty: number;
  unitPrice: string;
  poTotal: string;
  netReceivedQty: number;
  openGrQty: number;
  invoicedQty: number;
  grIrImbalanceQty: number;
  grIrImbalanceValue: string;
  eordBlocked: boolean;
  eordNote: string;
  fixedAlternativeVendor?: string;
  ekbeTimeline: string[];
  subcontractSummary?: string;
  scalingNote: string;
}

export const BKQ_PROCURE_ORDERS: HanaProcureOrderRow[] = [
  {
    ebeln: "4500088104",
    plant: "3010",
    company: "3000 BK-JP",
    currency: "JPY",
    vendorId: "VEND-JP-THK",
    vendorName: "THK Precision Ballscrew K.K.",
    material: "BK-BALLSCREW-32",
    pstyp: "Standard (0)",
    orderedQty: 100,
    unitPrice: "¥12,500",
    poTotal: "¥1,250,000",
    netReceivedQty: 50,
    openGrQty: 50,
    invoicedQty: 60,
    grIrImbalanceQty: 10,
    grIrImbalanceValue: "¥125,000",
    eordBlocked: true,
    eordNote: "EORD BLOCKED (NOTKZ=X eff. 2026-06-10 recall) — New PRs routed to VEND-DE-REXROTH (FESKZ=X)",
    fixedAlternativeVendor: "VEND-DE-REXROTH",
    ekbeTimeline: [
      "5000112201 · VGABE 1 · BWART 101 GR: +60 EA (¥750,000)",
      "5000112244 · VGABE 1 · BWART 122 RTV: -10 EA (-¥125,000)",
      "5105609901 · VGABE 2 · MIRO IR: 60 EA (¥750,000)",
    ],
    scalingNote: "TCURX JPY ×100 · EKPO.NETPR RAW 125.00 → ¥12,500/ea",
  },
  {
    ebeln: "4500088299",
    plant: "3010",
    company: "3000 BK-JP",
    currency: "JPY",
    vendorId: "VEND-JP-COAT",
    vendorName: "Nagoya Precision Plating K.K.",
    material: "BK-VALVE-BODY-TIN",
    pstyp: "Subcontract (PSTYP 3)",
    orderedQty: 20,
    unitPrice: "¥8,500",
    poTotal: "¥170,000",
    netReceivedQty: 20,
    openGrQty: 0,
    invoicedQty: 20,
    grIrImbalanceQty: 0,
    grIrImbalanceValue: "¥0",
    eordBlocked: false,
    eordNote: "Active Subcontract Source · GL 1315 tie-out Δ 0.00",
    ekbeTimeline: [
      "BWART 541 Issued to MSLB (O): +22 EA BK-VALVE-BODY-316",
      "BWART 101 Finished Goods GR: +20 EA BK-VALVE-BODY-TIN",
      "BWART 543 O Component Consumption: -21 EA (+1 EA scrap variance)",
    ],
    subcontractSummary: "541 (+22) − 543 (-21) = 1 EA remaining in MSLB (25 EA total at VEND-JP-COAT · 0.00 GL 1315 delta)",
    scalingNote: "TCURX JPY ×100 · Subcontract Fee RAW 85.00 → ¥8,500/ea",
  },
];

// ============================================================================
// Persona 4 — Dr. Claudia Weber (0L/2L, FBL1N, MRBR, WRX, CO, Assets, CKM3N)
// ============================================================================

export interface HanaLedgerAccountRow {
  racct: string;
  name: string;
  type: "Asset" | "Liability" | "Equity" | "Revenue" | "Expense";
  ledger0lHsl: number;
  ledger2lHsl: number;
  ledger0lKsl: number;
  ledger2lKsl: number;
  docRef: string;
  note: string;
}

export const BKQ_DE_DUAL_LEDGER_ACCOUNTS: HanaLedgerAccountRow[] = [
  {
    racct: "1100",
    name: "Operating Cash (Deutsche Bank EUR)",
    type: "Asset",
    ledger0lHsl: 642000,
    ledger2lHsl: 642000,
    ledger0lKsl: 696570,
    ledger2lKsl: 696570,
    docRef: "1900004100",
    note: "Identical across 0L IFRS and 2L US GAAP",
  },
  {
    racct: "1550",
    name: "Capitalized R&D (IAS 38 · 0L IFRS Only)",
    type: "Asset",
    ledger0lHsl: 48000,
    ledger2lHsl: 0,
    ledger0lKsl: 52080,
    ledger2lKsl: 0,
    docRef: "1900004410",
    note: "Doc 1900004410 capitalized in 0L IFRS; expensed in 2L US GAAP",
  },
  {
    racct: "1600",
    name: "Machinery & Equipment Net (Asset 000001000420)",
    type: "Asset",
    ledger0lHsl: 420000,
    ledger2lHsl: 318000,
    ledger0lKsl: 455700,
    ledger2lKsl: 345030,
    docRef: "ANLC-000001000420",
    note: "Area 01 IFRS NBV €420,000 vs Area 30 Tax/HGB NBV €318,000 (Δ €102,000)",
  },
  {
    racct: "2100",
    name: "Accounts Payable Trade",
    type: "Liability",
    ledger0lHsl: -48000,
    ledger2lHsl: -48000,
    ledger0lKsl: -52080,
    ledger2lKsl: -52080,
    docRef: "1900004410",
    note: "Never double-counted (€48,000 in 0L and €48,000 in 2L; never €96,000!)",
  },
  {
    racct: "2110",
    name: "GR/IR Clearing Account (KTOSL WRX)",
    type: "Liability",
    ledger0lHsl: -412850,
    ledger2lHsl: -412850,
    ledger0lKsl: -447942.25,
    ledger2lKsl: -447942.25,
    docRef: "WRX-19-LINES",
    note: "Ties 0.00 to 19 (EBELN, EBELP) PO lines including €38,200 aged 90+ days",
  },
  {
    racct: "3000",
    name: "Retained Earnings & Statutory Equity",
    type: "Equity",
    ledger0lHsl: -563150,
    ledger2lHsl: -563150,
    ledger0lKsl: -611017.75,
    ledger2lKsl: -611017.75,
    docRef: "OPENING-2026",
    note: "Opening equity balance",
  },
  {
    racct: "4000",
    name: "Actuator & Hydraulic Valve Sales Revenue",
    type: "Revenue",
    ledger0lHsl: -286000,
    ledger2lHsl: -286000,
    ledger0lKsl: -310310,
    ledger2lKsl: -310310,
    docRef: "9000041100",
    note: "Third-party revenue (RASSC empty)",
  },
  {
    racct: "6300",
    name: "Depreciation Expense (Area 01 vs Area 30)",
    type: "Expense",
    ledger0lHsl: 200000,
    ledger2lHsl: 302000,
    ledger0lKsl: 217000,
    ledger2lKsl: 327670,
    docRef: "AFAB-2026-06",
    note: "Accelerated 7-yr DB in 2L adds €102,000 cumulative basis difference",
  },
  {
    racct: "6450",
    name: "R&D Expense (ASC 730 · 2L US GAAP)",
    type: "Expense",
    ledger0lHsl: 0,
    ledger2lHsl: 48000,
    ledger0lKsl: 0,
    ledger2lKsl: 52080,
    docRef: "1900004410",
    note: "Immediate expense in 2L US GAAP; €0.00 in 0L IFRS",
  },
];

export interface HanaFbl1nRow {
  belnr: string;
  buzei: string;
  blart: string;
  budat: string;
  vendor: string;
  status: "CLEARED" | "OPEN RESIDUAL" | "FX LOSS";
  augbl: string;
  augdt: string;
  rebzg: string;
  wslUsd: string;
  hslJpy: string;
  kslUsd: string;
  scalingNote: string;
  note: string;
}

export const BKQ_JP_FBL1N_ITEMS: HanaFbl1nRow[] = [
  {
    belnr: "1900004891",
    buzei: "000001",
    blart: "KR",
    budat: "2026-06-01",
    vendor: "VEND-US-MOOG (Moog Industrial US)",
    status: "CLEARED",
    augbl: "1500000912",
    augdt: "2026-06-12",
    rebzg: "—",
    wslUsd: "-$10,000.00",
    hslJpy: "-¥1,542,500",
    kslUsd: "-$10,000.00",
    scalingNote: "TCURX JPY ×100 · RAW -15425.00 → -¥1,542,500 (booked @ 154.25)",
    note: "Cleared via partial payment 1500000912 on 2026-06-12",
  },
  {
    belnr: "1500000912",
    buzei: "000002",
    blart: "KZ",
    budat: "2026-06-12",
    vendor: "GL 6100 Realized FX Loss",
    status: "FX LOSS",
    augbl: "1500000912",
    augdt: "2026-06-12",
    rebzg: "1900004891",
    wslUsd: "$0.00",
    hslJpy: "¥10,500",
    kslUsd: "$67.31",
    scalingNote: "TCURX JPY ×100 · $6,000 × (156.00 spot - 154.25 booked) = ¥10,500",
    note: "Realized FX loss posted to GL 6100 upon partial settlement of $6,000.00",
  },
  {
    belnr: "1500000912",
    buzei: "000004",
    blart: "KZ",
    budat: "2026-06-12",
    vendor: "VEND-US-MOOG (Moog Industrial US)",
    status: "OPEN RESIDUAL",
    augbl: "",
    augdt: "",
    rebzg: "1900004891",
    wslUsd: "$4,000.00",
    hslJpy: "¥617,000",
    kslUsd: "$4,000.00",
    scalingNote: "TCURX JPY ×100 · Residual $4,000.00 × 154.25 = ¥617,000 (never ¥6,170!)",
    note: "Open residual AP item referencing original invoice 1900004891 (REBZG)",
  },
];

export const BKQ_MRBR_BLOCKED_INVOICE = {
  belnr: "5105610402",
  gjahr: "2026",
  company: "2000 BK-DE",
  rbstat: "5 (Posted · Blocked for Payment)",
  zlspr: "R (Invoice Verification Block)",
  vendorId: "VEND-SEW",
  vendorName: "SEW-Eurodrive GmbH",
  lines: [
    {
      buzei: "0001",
      poRef: "4500088410 / 0010",
      material: "BK-SERVO-MTR-7KW",
      poQty: "10 EA",
      grQty: "10 EA",
      invQty: "10 EA",
      poPrice: "€1,240.00",
      invPrice: "€1,385.00",
      blockCode: "SPGRP",
      blockLabel: "PRICE BLOCK SPGRP (+11.69% · +€1,450.00)",
      varianceAmount: "+€1,450.00",
    },
    {
      buzei: "0002",
      poRef: "4500088410 / 0020",
      material: "BK-BRAKE-MOD-24V",
      poQty: "25 EA",
      grQty: "15 EA",
      invQty: "25 EA",
      poPrice: "€320.00",
      invPrice: "€320.00",
      blockCode: "SPGRM",
      blockLabel: "QTY BLOCK SPGRM (+10 EA over-billed)",
      varianceAmount: "+€3,200.00",
    },
  ],
};

export const BKQ_WRX_AGING = {
  glAccount: "2110",
  ktosl: "WRX",
  totalAmount: "€412,850.00",
  poLineCount: 19,
  acdocaTieOutDelta: "€0.00",
  buckets: [
    { label: "0–30 days", lines: 8, amount: "€214,200.00", action: "Normal Receiving Cycle" },
    { label: "31–60 days", lines: 4, amount: "€108,450.00", action: "Await Supplier Invoice" },
    { label: "61–90 days", lines: 3, amount: "€52,000.00", action: "AP Follow-Up" },
    { label: "90+ days", lines: 4, amount: "€38,200.00", action: "MR11 Write-Off Review Required" },
  ],
};

export const BKQ_CONSOLIDATED_BS_0L = {
  ledger: "0L IFRS",
  reportingCurrency: "USD",
  fxRateEurUsd: "1.08500",
  fxRateUsdJpy: "154.25",
  tradingPartnerPair: "RASSC 2000 BK-DE ↔ 1000 BK-US",
  icRevCogsEliminatedEur: "€96,000.00",
  icRevCogsEliminatedUsd: "$104,160.00",
  icUnrealizedProfitDetail: "3 EA unsold BK-GEAR-400 × €3,600/ea = €10,800.00 @ 1.085 = $11,718.00",
  icProfitEliminatedUsd: "$11,718.00",
  totalAssetsUsd: "$3,842,610.00",
  totalLiabilitiesUsd: "$1,491,240.00",
  totalEquityUsd: "$2,351,370.00",
  cta3200Usd: "$14,280.00",
  balanceDeltaUsd: "$0.00",
};

export const BKQ_CONTROLLING_PNL = [
  {
    id: "co-1",
    rcntr: "CC-2010-ASM",
    prctr: "PC-DRIVES",
    wbs: "P-2026-CHEV-01",
    zzProductLine: "ACTUATORS",
    revenue: "€418,500.00",
    cogs: "€274,100.00",
    margin: "€144,400.00",
    marginPct: "34.50%",
  },
  {
    id: "co-2",
    rcntr: "CC-2010-CNC",
    prctr: "PC-DRIVES",
    wbs: "P-2026-NORD-04",
    zzProductLine: "VALVE-DRIVES",
    revenue: "€268,760.00",
    cogs: "€186,420.00",
    margin: "€82,340.00",
    marginPct: "30.64%",
  },
  {
    id: "co-3",
    rcntr: "CC-1010-FIN",
    prctr: "PC-OFFSHORE",
    wbs: "P-2026-CHEV-01",
    zzProductLine: "ACTUATORS",
    revenue: "$312,400.00",
    cogs: "$206,850.00",
    margin: "$105,550.00",
    marginPct: "33.79%",
  },
];

export const BKQ_DUAL_BOOK_ASSET = {
  anln1: "000001000420",
  name: "DMG Mori DMU 75 monoBLOCK 5-Axis",
  company: "2000 BK-DE",
  capDate: "2023-01-01",
  acquisitionCost: "€600,000.00",
  area01Label: "Area 01 · 0L IFRS (10-yr SL)",
  area01AccumDepr: "€180,000.00",
  area01Nbv: "€420,000.00",
  area30Label: "Area 30 · 2L Tax / HGB (7-yr DB)",
  area30AccumDepr: "€282,000.00",
  area30Nbv: "€318,000.00",
  deferredTaxDelta: "€102,000.00",
};

export const BKQ_MATERIAL_LEDGER_CKM3N = {
  material: "BK-GEAR-400",
  plant: "2010",
  period: "2026-06",
  stprs: "€8,400.00",
  prdVariance: "+€385.00",
  pryVariance: "+€157.50",
  totalPriceDiff: "+€542.50",
  pupPvprs: "€8,942.50",
  glTieOut: "Tied 0.00 to GL 1350 / 5150 (CKMLHD / CKMLCR)",
};

// ============================================================================
// Persona 5 — Dr. Anika Lindner (ECM 5000000412, DRAW/AUSP, MMSTA & REVLV Drift)
// ============================================================================

export const BKQ_ENGINEERING_PARTS: EngineeringPart[] = [
  {
    id: "BK-HSG-400",
    name: "ATEX Flameproof Actuator Housing 400",
    revision: "03",
    category: "Machined",
    material: "316L-VAR Stainless Steel",
    alloyDensityGcm3: 8.0,
    obbMm: [240.0, 180.0, 145.0],
    billetMm: [254.0, 190.5, 152.4],
    volumeCm3: 1842.5,
    mrrPct: 58.4,
    holeCount: 16,
    setupCount: 3,
    cadSha256: "e7c4128a9f0b3d5e6a1c8b2d4f0e9a7c5b3d1f8a6c4e2b0d9f7a5c3e1b8d6f4a",
    stockOnHand: 14,
    stockReserved: 10,
    stockOnOrder: 25,
    unitCost: "1480.00",
    fitStatus: "in_range",
    minGapMm: 0.25,
    targetGapRangeMm: [0.15, 0.45],
    heatLot: "HL-JP-88412",
    colorHex: "#007A76",
  },
  {
    id: "BK-SEAL-VITON-70",
    name: "Legacy Viton-70 Housing Seal (Superseded)",
    revision: "03",
    category: "Purchased",
    material: "FKM Viton-70 Fluoroelastomer",
    alloyDensityGcm3: 1.85,
    obbMm: [118.0, 118.0, 12.0],
    billetMm: [120.0, 120.0, 14.0],
    volumeCm3: 24.6,
    mrrPct: 0,
    holeCount: 1,
    setupCount: 0,
    cadSha256: "4b91e0d3f7a2c8e5b1d4a9f0c6e3b8d2a5f1c7e4b9d0a3f6c2e8b4d1a7f3c9e0",
    stockOnHand: 42,
    stockReserved: 0,
    stockOnOrder: 0,
    unitCost: "34.50",
    fitStatus: "interference",
    minGapMm: -0.05,
    targetGapRangeMm: [0.05, 0.2],
    heatLot: "HL-DE-44108",
    colorHex: "#E5484D",
  },
  {
    id: "BK-GEAR-400",
    name: "Helical Reduction Gearhead 400",
    revision: "02",
    category: "Assembly",
    material: "18CrNiMo7-6 Case-Hardened Steel",
    alloyDensityGcm3: 7.85,
    obbMm: [195.0, 195.0, 110.0],
    billetMm: [203.2, 203.2, 114.3],
    volumeCm3: 1120.0,
    mrrPct: 44.2,
    holeCount: 12,
    setupCount: 2,
    cadSha256: "9c2e5a8d1f4b7c0e3a6d9f2b5c8e1a4d7f0b3c6e9a2d5f8b1c4e7a0d3f6b9c2e",
    stockOnHand: 8,
    stockReserved: 5,
    stockOnOrder: 12,
    unitCost: "8942.50",
    fitStatus: "in_range",
    minGapMm: 0.18,
    targetGapRangeMm: [0.1, 0.3],
    heatLot: "HL-DE-90211",
    colorHex: "#3589AF",
  },
  {
    id: "BK-ACT-SERVO-KMAT",
    name: "Offshore Servo Actuator KMAT (ISO5211 F16)",
    revision: "04",
    category: "Assembly",
    material: "316L-VAR / NORSOK M-501",
    alloyDensityGcm3: 7.9,
    obbMm: [310.0, 220.0, 190.0],
    billetMm: [320.0, 230.0, 200.0],
    volumeCm3: 3280.0,
    mrrPct: 38.0,
    holeCount: 20,
    setupCount: 4,
    cadSha256: "1a4d7f0b3c6e9a2d5f8b1c4e7a0d3f6b9c2e5a8d1f4b7c0e3a6d9f2b5c8e1a4d",
    stockOnHand: 2,
    stockReserved: 2,
    stockOnOrder: 4,
    unitCost: "37100.00",
    fitStatus: "tight",
    minGapMm: 0.14,
    targetGapRangeMm: [0.15, 0.35],
    heatLot: "HL-US-55102",
    colorHex: "#D17A49",
  },
];

export const BKQ_ECM_5000000412 = {
  aennr: "5000000412",
  datuv: "2026-07-01",
  aenst: "01 (Active)",
  rlkey: "X (Released)",
  material: "BK-HSG-400",
  fromRev: "02",
  toRev: "03",
  geometryKind: "Additive (+4.5 mm ATEX Flameproof Mounting Boss)",
  addedMm3: 18450,
  removedMm3: 0,
  aeoiLinks: [
    "MARA/MARC: BK-HSG-400 (REVLV 02 → 03)",
    "STPO BOM Swap: BK-BEARING-OLD → BK-BEARING-CERAMIC (DATUV 2026-07-01)",
    "DRAW/DRAD: DRW-BK-HSG-400 v03 [RL] & CAD-BK-HSG-400 v03 [RL]",
  ],
  affectedOrders: [
    {
      aufnr: "0001004421",
      plant: "2010",
      material: "BK-HSG-400",
      revlv: "02",
      qty: 10,
      dates: "2026-06-08 → 2026-06-24",
      scrapWipQty: 3,
      scrapCost: "€2,850.00",
      cutoverQty: 7,
      cutoverCost: "€0.00",
      replacementCastingsQty: 3,
      alertCode: null as string | null,
      disposition: "Split Disposition: 3 Scrap WIP (past CNC Milling Op 0020 — cannot add metal) / 7 Zero-Cost Cutover (unstarted castings) + 3 Replacement Castings",
    },
    {
      aufnr: "0001004498",
      plant: "2010",
      material: "BK-HSG-400",
      revlv: "02 (STALE)",
      qty: 15,
      dates: "2026-07-06 → 2026-07-18",
      scrapWipQty: 0,
      scrapCost: "€0.00",
      cutoverQty: 15,
      cutoverCost: "€0.00",
      replacementCastingsQty: 0,
      alertCode: "ECM-STALE-ORDER-REV",
      disposition: "Scheduled AFTER DATUV 2026-07-01 yet still holding stale Rev 02 RESB reservations (BK-BEARING-OLD instead of BK-BEARING-CERAMIC)!",
    },
  ],
};

export const BKQ_DMS_DOCUMENTS = [
  {
    dokar: "STP",
    doknr: "CAD-BK-HSG-400",
    dokvr: "03",
    dokst: "RL",
    label: "Released 3D STEP Assembly",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: true,
  },
  {
    dokar: "DRW",
    doknr: "DRW-BK-HSG-400",
    dokvr: "03",
    dokst: "RL",
    label: "Released 2D GD&T Manufacturing PDF",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: true,
  },
  {
    dokar: "DRW",
    doknr: "DRW-BK-HSG-400",
    dokvr: "04",
    dokst: "IA",
    label: "In-Work Engineering Draft (Blocked from Supplier Packet)",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: false,
  },
  {
    dokar: "MTR",
    doknr: "MTR-HL-JP-88412",
    dokvr: "00",
    dokst: "RL",
    label: "Mill Test Report (Heat Lot HL-JP-88412 · Batch B2026-099)",
    linkedObject: "MCH1 / B2026-099",
    supplierReleasable: true,
  },
];

export const BKQ_AUSP_CLASSIFICATION = {
  className: "001 · Z_HYD_METALLURGY",
  material: "BK-HSG-400",
  attributes: [
    { cabn: "Z_ALLOY", value: "316L-VAR" },
    { cabn: "Z_SURFACE_FINISH_RA", value: "0.8 um" },
    { cabn: "Z_PRESSURE_RATING_BAR", value: "420" },
    { cabn: "Z_ROHS_COMPLIANT", value: "YES" },
    { cabn: "Z_ATEX_CERT", value: "II 2G Ex db IIC T4" },
    { cabn: "MARA.ZZ_EXPORT_ECCN", value: "2B201" },
  ],
};

export const BKQ_PLANT_GOVERNANCE = {
  material: "BK-SEAL-VITON-70",
  maraMstae: "Active (Cross-Plant Empty)",
  driftAlertCode: "PLM-CROSS-PLANT-REVLV-DRIFT",
  driftSummary: "Stuttgart Plant 2010 is on REVLV 03 (MMSTA 04 Blocked) while Milwaukee Plant 1010 is still unblocked on REVLV 01 (2 revisions behind)!",
  plants: [
    {
      werks: "2010",
      city: "Stuttgart, DE",
      mmsta: "04",
      t141Text: "Blocked for Procurement & Production",
      mmstd: "2026-05-01",
      revlv: "03",
      orderAllowed: false,
    },
    {
      werks: "1010",
      city: "Milwaukee, WI",
      mmsta: "— (Unblocked)",
      t141Text: "Active — Drift Risk (2 revs behind 2010!)",
      mmstd: "—",
      revlv: "01",
      orderAllowed: true,
    },
    {
      werks: "3010",
      city: "Nagoya, JP",
      mmsta: "02",
      t141Text: "Spares Only — No New Production",
      mmstd: "2026-04-01",
      revlv: "02",
      orderAllowed: false,
    },
  ],
};
