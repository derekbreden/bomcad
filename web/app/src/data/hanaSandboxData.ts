/**
 * Brenner-Kessler Industrial Systems: a sample company whose records come from its SAP system (BKQ).
 * The app shows these records when it runs without a server; with a server, the same screens read
 * the company's own `/api/tenants/{tenant}/hana/*` routes instead.
 */

import type { EngineeringPart } from "./demoWorkspace";

export const HANA_SANDBOX_TENANT_SLUG = "brenner-kessler-bkq";

export function isHanaSandboxTenant(slug: string): boolean {
  const lower = slug.toLowerCase();
  return lower === HANA_SANDBOX_TENANT_SLUG || lower.includes("bkq") || lower.includes("hana");
}

// What came across from SAP, custom fields, and totals checked against SAP.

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
  piiMasked: true,
  tablesDiscovered: 64,
  tablesMapped: 52,
};

export const BKQ_TABLE_COVERAGE: HanaTableCoverageItem[] = [
  { table: "T001 / T001W / T001K / T001L", domain: "Companies, plants and storage locations", bucket: "mapped", rows: 18, columnsTotal: 62, columnsMapped: 54, columnsExtension: 8, destination: "Master Data" },
  { table: "TCURX / TCURR / TCURF", domain: "Currencies and exchange rates", bucket: "mapped", rows: 42, columnsTotal: 29, columnsMapped: 29, columnsExtension: 0, destination: "Integrations & Import" },
  { table: "BUT000 / BUT100 / BUT0BK / ADR6", domain: "Customers and suppliers", bucket: "mapped", rows: 164, columnsTotal: 96, columnsMapped: 78, columnsExtension: 18, destination: "Master Data" },
  { table: "VBAK / VBAP / PRCD_ELEMENTS", domain: "Sales orders and prices", bucket: "mapped", rows: 312, columnsTotal: 148, columnsMapped: 112, columnsExtension: 36, destination: "Sales & Orders" },
  { table: "VBPA / VBFA / VBEP / UKMBP_CMS_SGM", domain: "Order partners, deliveries and credit", bucket: "mapped", rows: 486, columnsTotal: 114, columnsMapped: 96, columnsExtension: 18, destination: "Sales & Orders" },
  { table: "MARD / MSLB / MSKA / MKOL / MCHB / QALS", domain: "Stock, batches and inspection lots", bucket: "mapped", rows: 245, columnsTotal: 132, columnsMapped: 108, columnsExtension: 24, destination: "Parts & Inventory" },
  { table: "MARA / MARC / STKO / STPO / EQUK / EQUP", domain: "Materials, bills of materials and supplier quotas", bucket: "mapped", rows: 528, columnsTotal: 196, columnsMapped: 152, columnsExtension: 44, destination: "Planning & MRP" },
  { table: "EKKO / EKPO / EKBE / EORD / RESB", domain: "Purchase orders and subcontracting", bucket: "mapped", rows: 410, columnsTotal: 164, columnsMapped: 130, columnsExtension: 34, destination: "Planning & MRP" },
  { table: "ACDOCA / BKPF / RBKP / RSEG / SKA1", domain: "Journal entries and supplier invoices", bucket: "mapped", rows: 1280, columnsTotal: 268, columnsMapped: 204, columnsExtension: 64, destination: "Books" },
  { table: "CSKS / CEPC / PRPS / ANLA / ANLC / CKMLCR", domain: "Cost centers, projects, assets and actual costs", bucket: "mapped", rows: 294, columnsTotal: 174, columnsMapped: 138, columnsExtension: 36, destination: "Books" },
  { table: "AENR / AEOI / AFKO / DRAW / DRAD / CABN / AUSP / T141", domain: "Engineering changes, drawings and classification", bucket: "mapped", rows: 368, columnsTotal: 218, columnsMapped: 171, columnsExtension: 47, destination: "Engineering" },
  { table: "ZBK_ECO_REDLINE", domain: "Your redline notes on engineering changes", bucket: "raw_custom", rows: 14, columnsTotal: 12, columnsMapped: 0, columnsExtension: 12, destination: "Kept as it is in SAP" },
  { table: "ZBK_ATEX_CERT_LOG", domain: "Your ATEX certificate log", bucket: "raw_custom", rows: 28, columnsTotal: 10, columnsMapped: 0, columnsExtension: 10, destination: "Kept as it is in SAP" },
  { table: "ZBK_VENDOR_SCORECARD", domain: "Your supplier scorecard", bucket: "raw_custom", rows: 19, columnsTotal: 9, columnsMapped: 0, columnsExtension: 9, destination: "Kept as it is in SAP" },
  { table: "TST03", domain: "Print spool files", bucket: "unmapped", rows: 412, columnsTotal: 14, columnsMapped: 0, columnsExtension: 0, destination: "Left in SAP", reason: "Old print jobs; nothing in them is needed to run the business." },
  { table: "PCL2", domain: "HR payroll results", bucket: "unmapped", rows: 88, columnsTotal: 18, columnsMapped: 0, columnsExtension: 0, destination: "Left in SAP", reason: "Holds employee salaries, which stay with payroll." },
  { table: "BALHDR", domain: "Background job logs", bucket: "unmapped", rows: 1920, columnsTotal: 16, columnsMapped: 0, columnsExtension: 0, destination: "Left in SAP", reason: "SAP's own job logs; Bomcad keeps its own history of every change." },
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
    summary: "ATEX flameproof housing 400, Stuttgart plant 2010, export controlled",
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
    summary: "Chevron Gulf Offshore servo actuator call-off on contract 40000112 for GULF-PLATFORM-7",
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
    summary: "Offshore project tag on order 0000501887",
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
    summary: "Viton seal batch, 50 EA, good until May 31, 2028, mill test report MTR-HL-JP-88412",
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
    summary: "Actuator margin across BK-DE (2000) and BK-JP (3000)",
    zzExtensions: {
      ZZ_PRODUCT_LINE: "ACTUATORS",
      PRCTR: "PC-DRIVES",
      RCNTR: "CC-2010-ASM",
    },
  },
  {
    id: "ext-custom-redline",
    table: "ZBK_ECO_REDLINE",
    column: "Your own table",
    value: "Change 5000000412",
    entityKind: "Your own table",
    entityId: "ZBK_ECO_REDLINE",
    sapKey: "ZBK_ECO_REDLINE, 14 rows",
    summary: "Redline notes for the +4.5 mm ATEX mounting boss on BK-HSG-400 Rev 03, change 5000000412",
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
    scope: "BK-JP (3000, yen)",
    company: "3000",
    currency: "JPY",
    tableGroup: "Supplier invoice 1900004891",
    sourceTotal: "¥1,542,500",
    sandboxTotal: "¥1,542,500",
    variance: "0.00",
    scalingNote: "",
  },
  {
    id: "chk-jp-po",
    scope: "BK-JP (3000, yen)",
    company: "3000",
    currency: "JPY",
    tableGroup: "Purchase order 4500088104",
    sourceTotal: "¥1,250,000",
    sandboxTotal: "¥1,250,000",
    variance: "0.00",
    scalingNote: "",
  },
  {
    id: "chk-de-acdoca",
    scope: "BK-DE (2000, euro)",
    company: "2000",
    currency: "EUR",
    tableGroup: "Both ledgers, IFRS and US GAAP",
    sourceTotal: "€412,850.00",
    sandboxTotal: "€412,850.00",
    variance: "0.00",
    scalingNote: "",
  },
  {
    id: "chk-us-sd",
    scope: "BK-US (1000, dollar)",
    company: "1000",
    currency: "USD",
    tableGroup: "Sales orders and the group balance sheet",
    sourceTotal: "$1,482,910.00",
    sandboxTotal: "$1,482,910.00",
    variance: "0.00",
    scalingNote: "",
  },
];

// Sales orders, their prices, partners and document flow.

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
        description: "Spare cartridge assembly",
        orderedQty: 2,
        shippedQty: 0,
        openQty: 2,
        unit: "EA",
        netValue: "€8,400.00",
        currency: "EUR",
        deliveryBlock: "Held until engineering signs off (Z2)",
      },
    ],
    pricingWaterfall: [
      { step: 10, kschl: "PR00", label: "List price", rate: "€18,500.00 / EA", amount: "€74,000.00", currency: "EUR" },
      { step: 20, kschl: "K004", label: "Material discount (6%)", rate: "-€1,110.00 / EA", amount: "-€4,440.00", currency: "EUR" },
      { step: 30, kschl: "ZK07", label: "Frame contract rebate", rate: "-€450.00 / EA", amount: "-€1,800.00", currency: "EUR" },
      { step: 40, kschl: "ZF00", label: "Export crate surcharge", rate: "Fixed", amount: "+€320.00", currency: "EUR" },
      { step: 50, kschl: "HD00", label: "Freight", rate: "Shared across lines", amount: "+€680.00", currency: "EUR" },
      { step: 60, kschl: "MWST", label: "Export, no tax", rate: "0.00%", amount: "€0.00", currency: "EUR" },
      { step: 70, kschl: "NETWR", label: "Net price", rate: "", amount: "€68,760.00", currency: "EUR", isTotal: true },
      { step: 80, kschl: "VPRS", label: "Our standard cost (not charged)", rate: "€11,920.00 / EA", amount: "€47,680.00", currency: "EUR", statistical: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000104200", name: "Nordic Marine Hydraulics AS", city: "Bergen, NO", provenance: "Also one of our suppliers" },
      { parvw: "WE", role: "Ship-To", partnerId: "0000104200", name: "Nordic Marine Bergen Wharf", city: "Bergen, NO", provenance: "Delivered to Bergen, export" },
      { parvw: "RE", role: "Bill-To", partnerId: "0000104200", name: "Nordic Marine Accounts Payable", city: "Bergen, NO", provenance: "Receives the invoice" },
      { parvw: "RG", role: "Payer", partnerId: "0000104200", name: "Nordic Marine Treasury", city: "Bergen, NO", provenance: "Credit limit set for BK-DE" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "0000501422", vbtyp: "C", docType: "Sales order", table: "VBAK/VBAP", status: "Credit hold", detail: "4 EA ordered; the customer is €18,400 over its credit limit" },
      { seq: 2, docNumber: "0080019201", vbtyp: "J", docType: "Delivery", table: "LIKP/LIPS", status: "2 of 4 shipped", detail: "2 EA shipped before the hold; 2 EA still to ship" },
      { seq: 3, docNumber: "4900080910", vbtyp: "R", docType: "Goods issue", table: "MATDOC", status: "Posted", detail: "2 EA BK-VLV-400 left plant 2010" },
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
        description: "Explosion-proof servo actuator, made to order",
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
      { step: 10, kschl: "PR00", label: "Actuator base price", rate: "$50,000.00 / EA", amount: "$100,000.00", currency: "USD" },
      { step: 20, kschl: "VA00", label: "ATEX zone 1 option", rate: "+$4,200.00 / EA", amount: "+$8,400.00", currency: "USD" },
      { step: 30, kschl: "VA00", label: "NORSOK M-501 coating option", rate: "+$1,650.00 / EA", amount: "+$3,300.00", currency: "USD" },
      { step: 40, kschl: "MWST", label: "Export to Stavanger, no tax", rate: "0.00%", amount: "$0.00", currency: "USD" },
      { step: 50, kschl: "NETWR", label: "Net price", rate: "", amount: "$111,700.00", currency: "USD", isTotal: true },
      { step: 60, kschl: "VPRS", label: "Our standard cost (not charged)", rate: "$37,100.00 / EA", amount: "$74,200.00", currency: "USD", statistical: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000108100", name: "Chevron Gulf Offshore Inc.", city: "Houston, TX", provenance: "Holds contract 40000112" },
      { parvw: "WE", role: "Ship-To", partnerId: "0000108104", name: "Stavanger Marine Yard AS", city: "Stavanger, NO", provenance: "Delivered to Stavanger, export, no tax" },
      { parvw: "RE", role: "Bill-To", partnerId: "0000108109", name: "Chevron Europe Shared Services Ltd", city: "London, UK", provenance: "Receives the commercial invoice" },
      { parvw: "RG", role: "Payer", partnerId: "0000108112", name: "Chevron Treasury B.V.", city: "Rotterdam, NL", provenance: "Owes invoice 1400008812" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "40000112", vbtyp: "G", docType: "Contract", table: "VBAK", status: "Active", detail: "Offshore frame agreement" },
      { seq: 2, docNumber: "0000501887", vbtyp: "C", docType: "Sales order", table: "VBAK/VBAP", status: "1 of 2 open", detail: "BK-ACT-SERVO-KMAT, tag XV-4401A/B" },
      { seq: 3, docNumber: "0080019410", vbtyp: "J", docType: "Delivery", table: "LIKP/LIPS", status: "1 of 2 shipped", detail: "To Stavanger Marine Yard" },
      { seq: 4, docNumber: "4900081204", vbtyp: "R", docType: "Goods issue", table: "MATDOC", status: "Posted", detail: "Taken from stock built for this order" },
      { seq: 5, docNumber: "9000041920", vbtyp: "M", docType: "Invoice", table: "VBRK/VBRP", status: "Billed", detail: "Sent to Chevron Europe Shared Services, London" },
      { seq: 6, docNumber: "1400008812", vbtyp: "+", docType: "Receivable", table: "ACDOCA", status: "Unpaid", detail: "Owed by Chevron Treasury, Rotterdam" },
    ],
    kmatConfig: {
      cuobj: "000000000000948120",
      material: "BK-ACT-SERVO-KMAT",
      strategy: "Made to order",
      zzTagNo: "XV-4401A/B",
      characteristics: [
        { name: "Torque", value: "4,500 N·m" },
        { name: "ATEX zone", value: "Zone 1", surcharge: "+$4,200.00 / ea" },
        { name: "Flange", value: "ISO 5211 F16" },
        { name: "Coating", value: "NORSOK M-501", surcharge: "+$1,650.00 / ea" },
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
        description: "Valve returned damaged",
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
        description: "Seal kit, cancelled by the customer",
        orderedQty: 1,
        shippedQty: 0,
        openQty: 0,
        unit: "EA",
        netValue: "€0.00",
        currency: "EUR",
        rejectionCode: "04",
        rejectionLabel: "Cancelled by the customer",
      },
    ],
    pricingWaterfall: [
      { step: 10, kschl: "PR00", label: "Credit the customer asked for", rate: "From the invoice", amount: "€22,400.00", currency: "EUR" },
      { step: 20, kschl: "ZRSK", label: "Restocking fee (15%, disputed)", rate: "-15.00%", amount: "-€3,900.00", currency: "EUR" },
      { step: 30, kschl: "NETWR", label: "Credit after inspection", rate: "", amount: "€18,500.00", currency: "EUR", isTotal: true },
    ],
    partners: [
      { parvw: "AG", role: "Sold-To", partnerId: "0000104200", name: "Nordic Marine Hydraulics AS", city: "Bergen, NO", provenance: "Bought it on invoice 9000040991" },
      { parvw: "WE", role: "Return Plant", partnerId: "2010", name: "Stuttgart Returns Inspection Dock", city: "Stuttgart, DE", provenance: "Holds the valve until inspection" },
      { parvw: "RE", role: "Credit Memo", partnerId: "0000104200", name: "Nordic Marine AP", city: "Bergen, NO", provenance: "Credit request 0000700109, on hold" },
      { parvw: "RG", role: "Payer", partnerId: "0000104200", name: "Nordic Marine Treasury", city: "Bergen, NO", provenance: "Credit memo 9000042105 to follow" },
    ],
    vbfaFlow: [
      { seq: 1, docNumber: "9000040991", vbtyp: "M", docType: "Invoice", table: "VBRK", status: "Paid", detail: "What the customer was billed" },
      { seq: 2, docNumber: "0000600311", vbtyp: "H", docType: "Return order", table: "VBAK/VBAP", status: "Open", detail: "The seal kit line was cancelled" },
      { seq: 3, docNumber: "0084001102", vbtyp: "T", docType: "Return delivery", table: "LIKP/LIPS", status: "Received", detail: "1 EA back in Stuttgart, kept out of sellable stock" },
      { seq: 4, docNumber: "0000700109", vbtyp: "K", docType: "Credit request", table: "VBAK", status: "On hold", detail: "The €3,900 restocking fee is disputed until inspection" },
      { seq: 5, docNumber: "9000042105", vbtyp: "O", docType: "Credit memo", table: "VBRK", status: "Waiting for inspection", detail: "Credits €18,500.00 once quality has looked at the valve" },
    ],
    returnInfo: {
      originalInvoice: "9000040991",
      returnDelivery: "0084001102",
      bwart: "651",
      stockBucket: "Customer return, not for sale",
      mrpOutboundDemand: 0,
      creditMemoId: "0000700109",
      creditMemoFaksk: "On hold for a check",
      claimedAmount: "€22,400.00",
      netAfterRestock: "€18,500.00",
      restockCondition: "15% restocking fee",
      disputeAmount: "€3,900.00",
      pendingVbrk: "9000042105",
    },
  },
];

// Stock by kind, planning results and purchase order history.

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
    specialStockIndicator: "Own stock",
    bucketLabel: "Free to use",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "Our stock",
    qty: 40,
    unit: "EA",
    nettableForMrp: true,
    glAccount: "1300",
    valuation: "$19,600.00",
    note: "Free to sell or use at plant 1010",
  },
  {
    id: "mmbe-mard-insme",
    sapTable: "MARD",
    specialStockIndicator: "Quality inspection",
    bucketLabel: "In inspection",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "Inspection lot 01000049210",
    qty: 12,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1300",
    valuation: "$5,880.00",
    qalsLot: "01000049210",
    note: "Inspection lot 01000049210 is waiting for a decision",
  },
  {
    id: "mmbe-mard-speme",
    sapTable: "MARD",
    specialStockIndicator: "Blocked",
    bucketLabel: "Blocked",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "Review board hold",
    qty: 6,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1300",
    valuation: "$2,940.00",
    note: "Blocked by the review board; not counted until released",
  },
  {
    id: "mmbe-mslb-o",
    sapTable: "MSLB",
    specialStockIndicator: "O",
    bucketLabel: "At a subcontractor",
    plant: "3010",
    sloc: "SUB-JP",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "VEND-JP-COAT (Nagoya Plating)",
    qty: 25,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1315",
    valuation: "¥1,875,000",
    note: "At Nagoya Plating for coating; BK-JP owns it, so plant 1010 cannot promise it",
  },
  {
    id: "mmbe-mska-e",
    sapTable: "MSKA",
    specialStockIndicator: "E",
    bucketLabel: "Built for a customer order",
    plant: "1010",
    sloc: "1001",
    material: "BK-VALVE-BODY-316",
    batchOrOwner: "SO 0000501887 / 000010",
    qty: 18,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1320",
    valuation: "$8,820.00",
    note: "Built for Chevron Gulf Offshore order 0000501887; no other order can use it",
  },
  {
    id: "mmbe-mkol-k",
    sapTable: "MKOL",
    specialStockIndicator: "K",
    bucketLabel: "Supplier's consignment",
    plant: "1010",
    sloc: "1001",
    material: "BK-SEAL-VITON-80",
    batchOrOwner: "VEND-PARKER (Parker Hannifin)",
    qty: 100,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "Not ours yet",
    valuation: "$0.00",
    note: "On our shelf but Parker's until we take it; we owe for it then",
  },
  {
    id: "mmbe-mchb-expired",
    sapTable: "MCHB",
    specialStockIndicator: "Batch",
    bucketLabel: "Expired batch",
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
    note: "Kept out of planning and promise dates",
  },
  {
    id: "mmbe-mchb-valid",
    sapTable: "MCHB",
    specialStockIndicator: "Batch",
    bucketLabel: "Batch",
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
    note: "Good until May 31, 2028; the only usable batch of the 80 EA on the shelf",
  },
  {
    id: "mmbe-mard-retme",
    sapTable: "MARD",
    specialStockIndicator: "Returns",
    bucketLabel: "Customer return",
    plant: "2010",
    sloc: "2001",
    material: "BK-VLV-400",
    batchOrOwner: "Return 0000600311",
    qty: 1,
    unit: "EA",
    nettableForMrp: false,
    glAccount: "1350",
    valuation: "€11,920.00",
    note: "Returned by Nordic Marine; waiting for inspection, not for sale",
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
    ruleTag: "Bill of materials until Jun 30",
    reqQty: 10,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-601",
    vendorOrSource: "Old bearing stock, then buy",
    sapTable: "STPO / AENR",
    sapKey: "2010 / BK-ACT-4000 / 0010 (2024-01-01..2026-06-30)",
    note: "Needed before change 5000000412 takes effect, so it uses the old bearing",
  },
  {
    id: "mrp-bearing-july",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (10 EA)",
    component: "BK-BEARING-CERAMIC",
    ruleTag: "Change 5000000412 from Jul 1",
    reqQty: 10,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-701",
    vendorOrSource: "SKF Hybrid Ceramic",
    sapTable: "STPO / AENR",
    sapKey: "2010 / BK-ACT-4000 / 0015 · AENNR 5000000412",
    note: "Needed after change 5000000412 takes effect on Jul 1, so it uses the ceramic bearing",
  },
  {
    id: "mrp-phantom-conn",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-PHANTOM-HARNESS",
    component: "BK-CONN-M12",
    ruleTag: "Assembled on the line",
    reqQty: 40,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-610",
    vendorOrSource: "Phoenix Contact DE",
    sapTable: "MARC / STPO",
    sapKey: "2010 / BK-PHANTOM-HARNESS · SOBSL=50 DUMPS=X",
    note: "2 per actuator for 20 actuators; the harness is assembled on the line, not ordered",
  },
  {
    id: "mrp-phantom-cable",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-PHANTOM-HARNESS",
    component: "BK-CABLE-SHLD",
    ruleTag: "Assembled on the line",
    reqQty: 30,
    unit: "M",
    plannedOrderOrPr: "PR-2010-611",
    vendorOrSource: "Lapp Kabel Stuttgart",
    sapTable: "MARC / STPO",
    sapKey: "2010 / BK-PHANTOM-HARNESS · SOBSL=50 DUMPS=X",
    note: "1.5 m per actuator for 20 actuators; the harness is assembled on the line, not ordered",
  },
  {
    id: "mrp-alpgr-heiden",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-ENC-HEIDEN",
    ruleTag: "First choice, 70% of use",
    reqQty: 14,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-620 for 10",
    vendorOrSource: "Heidenhain GmbH (4 EA on hand)",
    sapTable: "STPO (ALPGR/EWAHR)",
    sapKey: "2010 / BK-ACT-4000 / 0020 · ALPGR=G1 EWAHR=70",
    note: "Heidenhain covers 70% of the 20 actuators; Renishaw covers the rest",
  },
  {
    id: "mrp-alpgr-renishaw",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-ENC-RENISHAW",
    ruleTag: "Second choice, 30% of use",
    reqQty: 6,
    unit: "EA",
    plannedOrderOrPr: "Covered by stock",
    vendorOrSource: "Renishaw plc (10 EA on hand)",
    sapTable: "STPO (ALPGR/EWAHR)",
    sapKey: "2010 / BK-ACT-4000 / 0030 · ALPGR=G1 EWAHR=30",
    note: "Renishaw covers 30% of the 20 actuators, all from stock",
  },
  {
    id: "mrp-quota-de",
    demandDate: "2026-06-22",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-CASTING-400",
    ruleTag: "Supplier quota 60%",
    reqQty: 12,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-630",
    vendorOrSource: "VEND-DE-FOUNDRY (60%)",
    sapTable: "EQUK / EQUP",
    sapKey: "2010 / BK-CASTING-400 / QUPOS 001 (60%)",
    note: "VEND-DE-FOUNDRY gets 60% of the castings",
  },
  {
    id: "mrp-quota-cz",
    demandDate: "2026-07-15",
    plant: "2010",
    parentMaterial: "BK-ACT-4000 (20 EA)",
    component: "BK-CASTING-400",
    ruleTag: "Supplier quota 40%",
    reqQty: 8,
    unit: "EA",
    plannedOrderOrPr: "PR-2010-631",
    vendorOrSource: "VEND-CZ-CAST (40%)",
    sapTable: "EQUK / EQUP",
    sapKey: "2010 / BK-CASTING-400 / QUPOS 002 (40%)",
    note: "VEND-CZ-CAST gets the other 40%",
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
    pstyp: "Standard",
    orderedQty: 100,
    unitPrice: "¥12,500",
    poTotal: "¥1,250,000",
    netReceivedQty: 50,
    openGrQty: 50,
    invoicedQty: 60,
    grIrImbalanceQty: 10,
    grIrImbalanceValue: "¥125,000",
    eordBlocked: true,
    eordNote: "Blocked as a source since the Jun 10 recall; new requests go to VEND-DE-REXROTH",
    fixedAlternativeVendor: "VEND-DE-REXROTH",
    ekbeTimeline: [
      "Received 60 EA (¥750,000), receipt 5000112201",
      "Returned 10 EA to the supplier (-¥125,000), 5000112244",
      "Invoiced for 60 EA (¥750,000), invoice 5105609901",
    ],
    scalingNote: "",
  },
  {
    ebeln: "4500088299",
    plant: "3010",
    company: "3000 BK-JP",
    currency: "JPY",
    vendorId: "VEND-JP-COAT",
    vendorName: "Nagoya Precision Plating K.K.",
    material: "BK-VALVE-BODY-TIN",
    pstyp: "Subcontract",
    orderedQty: 20,
    unitPrice: "¥8,500",
    poTotal: "¥170,000",
    netReceivedQty: 20,
    openGrQty: 0,
    invoicedQty: 20,
    grIrImbalanceQty: 0,
    grIrImbalanceValue: "¥0",
    eordBlocked: false,
    eordNote: "Coats our valve bodies",
    ekbeTimeline: [
      "Sent 22 EA BK-VALVE-BODY-316 to the plater",
      "Received 20 EA BK-VALVE-BODY-TIN back, coated",
      "The plater used 21 EA, one of them scrapped",
    ],
    subcontractSummary: "1 EA from this order is still at the plater, 25 EA in all",
    scalingNote: "",
  },
];

// Two ledgers, supplier items, blocked invoices, goods received not invoiced, margins, assets and costs.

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
    note: "Same in both ledgers",
  },
  {
    racct: "1550",
    name: "Capitalized development (IFRS only)",
    type: "Asset",
    ledger0lHsl: 48000,
    ledger2lHsl: 0,
    ledger0lKsl: 52080,
    ledger2lKsl: 0,
    docRef: "1900004410",
    note: "Capitalized under IFRS, expensed under US GAAP (document 1900004410)",
  },
  {
    racct: "1600",
    name: "Machinery and equipment, net",
    type: "Asset",
    ledger0lHsl: 420000,
    ledger2lHsl: 318000,
    ledger0lKsl: 455700,
    ledger2lKsl: 345030,
    docRef: "ANLC-000001000420",
    note: "€420,000 under IFRS, €318,000 in the tax books; €102,000 apart",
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
    note: "€48,000 owed, the same in both ledgers",
  },
  {
    racct: "2110",
    name: "Goods received, not yet invoiced",
    type: "Liability",
    ledger0lHsl: -412850,
    ledger2lHsl: -412850,
    ledger0lKsl: -447942.25,
    ledger2lKsl: -447942.25,
    docRef: "WRX-19-LINES",
    note: "19 purchase order lines; €38,200 of it is more than 90 days old",
  },
  {
    racct: "3000",
    name: "Retained earnings",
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
    name: "Actuator and valve sales",
    type: "Revenue",
    ledger0lHsl: -286000,
    ledger2lHsl: -286000,
    ledger0lKsl: -310310,
    ledger2lKsl: -310310,
    docRef: "9000041100",
    note: "Sales to outside customers",
  },
  {
    racct: "6300",
    name: "Depreciation",
    type: "Expense",
    ledger0lHsl: 200000,
    ledger2lHsl: 302000,
    ledger0lKsl: 217000,
    ledger2lKsl: 327670,
    docRef: "AFAB-2026-06",
    note: "Faster depreciation in the tax books adds €102,000 so far",
  },
  {
    racct: "6450",
    name: "Development expense (US GAAP)",
    type: "Expense",
    ledger0lHsl: 0,
    ledger2lHsl: 48000,
    ledger0lKsl: 0,
    ledger2lKsl: 52080,
    docRef: "1900004410",
    note: "Expensed at once under US GAAP; nothing under IFRS",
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
    scalingNote: "Booked at 154.25 yen to the dollar",
    note: "Settled by payment 1500000912 on Jun 12",
  },
  {
    belnr: "1500000912",
    buzei: "000002",
    blart: "KZ",
    budat: "2026-06-12",
    vendor: "Exchange rate loss",
    status: "FX LOSS",
    augbl: "1500000912",
    augdt: "2026-06-12",
    rebzg: "1900004891",
    wslUsd: "$0.00",
    hslJpy: "¥10,500",
    kslUsd: "$67.31",
    scalingNote: "Paid $6,000 at 156.00 yen against 154.25 booked",
    note: "The yen moved before the $6,000.00 payment",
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
    scalingNote: "$4,000.00 at 154.25 yen to the dollar",
    note: "Still owed on invoice 1900004891",
  },
];

export const BKQ_MRBR_BLOCKED_INVOICE = {
  belnr: "5105610402",
  gjahr: "2026",
  company: "2000 BK-DE",
  rbstat: "Posted, held from payment",
  zlspr: "Held until the differences are settled",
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
      blockLabel: "Price €145 higher than the order (+11.69%)",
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
      blockLabel: "Billed for 10 more than received",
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
    { label: "0–30 days", lines: 8, amount: "€214,200.00", action: "Normal" },
    { label: "31–60 days", lines: 4, amount: "€108,450.00", action: "Wait for the invoice" },
    { label: "61–90 days", lines: 3, amount: "€52,000.00", action: "Ask accounts payable" },
    { label: "90+ days", lines: 4, amount: "€38,200.00", action: "Review for write-off" },
  ],
};

export const BKQ_CONSOLIDATED_BS_0L = {
  ledger: "IFRS",
  reportingCurrency: "USD",
  fxRateEurUsd: "1.08500",
  fxRateUsdJpy: "154.25",
  tradingPartnerPair: "BK-DE (2000) and BK-US (1000)",
  icRevCogsEliminatedEur: "€96,000.00",
  icRevCogsEliminatedUsd: "$104,160.00",
  icUnrealizedProfitDetail: "3 BK-GEAR-400 still unsold inside the group, €3,600 profit each (€10,800.00, $11,718.00)",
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
  area01Label: "IFRS books, 10 years straight line",
  area01AccumDepr: "€180,000.00",
  area01Nbv: "€420,000.00",
  area30Label: "Tax books, 7 years declining balance",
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
  glTieOut: "Matches accounts 1350 and 5150",
};

// Engineering parts, the change to BK-HSG-400, documents, classification and plant status.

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
    name: "Viton-70 housing seal (replaced)",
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
    name: "Offshore servo actuator, made to order (ISO 5211 F16)",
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
  aenst: "Active",
  rlkey: "Released",
  material: "BK-HSG-400",
  fromRev: "02",
  toRev: "03",
  geometryKind: "Adds a 4.5 mm ATEX mounting boss",
  addedMm3: 18450,
  removedMm3: 0,
  aeoiLinks: [
    "BK-HSG-400 moves from Rev 02 to Rev 03",
    "The bill of materials swaps BK-BEARING-OLD for BK-BEARING-CERAMIC from Jul 1",
    "Drawing DRW-BK-HSG-400 and model CAD-BK-HSG-400 are released at version 03",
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
      disposition: "Scrap the 3 already milled past op 0020, since metal cannot be added back; build the 7 not yet started to Rev 03; order 3 more castings",
    },
    {
      aufnr: "0001004498",
      plant: "2010",
      material: "BK-HSG-400",
      revlv: "02 (out of date)",
      qty: 15,
      dates: "2026-07-06 → 2026-07-18",
      scrapWipQty: 0,
      scrapCost: "€0.00",
      cutoverQty: 15,
      cutoverCost: "€0.00",
      replacementCastingsQty: 0,
      alertCode: "Still on Rev 02",
      disposition: "Starts after the Jul 1 change but still reserves the old bearing; switch it to BK-BEARING-CERAMIC",
    },
  ],
};

export const BKQ_DMS_DOCUMENTS = [
  {
    dokar: "STP",
    doknr: "CAD-BK-HSG-400",
    dokvr: "03",
    dokst: "RL",
    label: "Released 3D model (STEP)",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: true,
  },
  {
    dokar: "DRW",
    doknr: "DRW-BK-HSG-400",
    dokvr: "03",
    dokst: "RL",
    label: "Released drawing (PDF)",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: true,
  },
  {
    dokar: "DRW",
    doknr: "DRW-BK-HSG-400",
    dokvr: "04",
    dokst: "IA",
    label: "Drawing in work, not sent to suppliers",
    linkedObject: "MARA / BK-HSG-400",
    supplierReleasable: false,
  },
  {
    dokar: "MTR",
    doknr: "MTR-HL-JP-88412",
    dokvr: "00",
    dokst: "RL",
    label: "Mill test report for heat lot HL-JP-88412, batch B2026-099",
    linkedObject: "MCH1 / B2026-099",
    supplierReleasable: true,
  },
];

export const BKQ_AUSP_CLASSIFICATION = {
  className: "Hydraulic metallurgy",
  material: "BK-HSG-400",
  attributes: [
    { cabn: "Alloy", value: "316L-VAR" },
    { cabn: "Surface finish", value: "Ra 0.8 µm" },
    { cabn: "Pressure rating", value: "420 bar" },
    { cabn: "RoHS", value: "Compliant" },
    { cabn: "ATEX certificate", value: "II 2G Ex db IIC T4" },
    { cabn: "Export control number", value: "2B201" },
  ],
};

export const BKQ_PLANT_GOVERNANCE = {
  material: "BK-SEAL-VITON-70",
  maraMstae: "Active everywhere",
  driftAlertCode: "Plants on different revisions",
  driftSummary: "Stuttgart (2010) has moved to Rev 03 and blocked the part, while Milwaukee (1010) can still order Rev 01, two revisions behind.",
  plants: [
    {
      werks: "2010",
      city: "Stuttgart, DE",
      mmsta: "04",
      t141Text: "Blocked for buying and production",
      mmstd: "2026-05-01",
      revlv: "03",
      orderAllowed: false,
    },
    {
      werks: "1010",
      city: "Milwaukee, WI",
      mmsta: "—",
      t141Text: "Open, two revisions behind Stuttgart",
      mmstd: "—",
      revlv: "01",
      orderAllowed: true,
    },
    {
      werks: "3010",
      city: "Nagoya, JP",
      mmsta: "02",
      t141Text: "Spares only, no new production",
      mmstd: "2026-04-01",
      revlv: "02",
      orderAllowed: false,
    },
  ],
};
