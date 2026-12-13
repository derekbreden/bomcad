// BOMCAD ERP Workbench — Universal ⌘K Command Palette & SAP T-Code Muscle-Memory Launcher
// Pure catalog + fuzzy/prefix search engine (Node-testable) paired with accessible browser modal UI.

import { esc } from "./format.js";

export const SAP_TCODES = [
  // MRP & Production Planning (#mrp)
  { code: "MD04", title: "Stock/Requirements List", description: "Time-phased MRP horizon, pegging & exception messages", route: "mrp", system: "S/4HANA", keywords: "mrp planning requirements pegging shortage" },
  { code: "MD01N", title: "MRP Live Planning Run", description: "Execute MRP net requirements & What-If demand surge simulation", route: "mrp", system: "S/4HANA", keywords: "mrp live what-if simulation" },
  { code: "MD05", title: "Individual Display of MRP List", description: "Review planned orders, expedite & defer exception queue", route: "mrp", system: "S/4HANA", keywords: "mrp list exceptions expedite" },
  { code: "CM25", title: "Finite Capacity Leveling", description: "Work center load histograms & APS finite capacity dispatch", route: "mrp", system: "S/4HANA", keywords: "aps capacity work center overload" },
  { code: "OMRP", title: "MRP Scenarios & Recommendations", description: "SAP Business One MRP order recommendation wizard", route: "mrp", system: "SAP B1", keywords: "b1 mrp wizard planned orders" },

  // Stock Ledger, Inventory & Procurement (#ledger)
  { code: "MB51", title: "Material Document List", description: "Stock movement audit log, FIFO layers & lot history", route: "ledger", system: "S/4HANA", keywords: "stock movement goods receipt issue" },
  { code: "MMBE", title: "Stock Overview", description: "Multi-plant inventory across unrestricted, Q-stock & quarantine", route: "ledger", system: "S/4HANA", keywords: "inventory balance stock on hand" },
  { code: "MIGO", title: "Goods Movement", description: "Post goods receipts, issues, transfers & subledger valuation", route: "ledger", system: "S/4HANA", keywords: "goods receipt issue transfer" },
  { code: "MATDOC", title: "Material Documents Table", description: "S/4HANA inventory subledger with 0.00 GL tie-out proof", route: "ledger", system: "S/4HANA", keywords: "matdoc subledger reconciliation valuation" },
  { code: "MI01", title: "Create Physical Inventory Doc", description: "Cycle count adjustments & stock valuation variance review", route: "ledger", system: "S/4HANA", keywords: "cycle count physical inventory" },
  { code: "OITW", title: "Items by Warehouse", description: "SAP B1 warehouse inventory stock balances & cost layers", route: "ledger", system: "SAP B1", keywords: "b1 warehouse stock" },
  { code: "ME21N", title: "Create Purchase Order", description: "Procurement orders, vendor pricing & receiving pipeline", route: "ledger", system: "S/4HANA", keywords: "purchase order po procurement vendor" },
  { code: "ME23N", title: "Display Purchase Order", description: "Inspect open PO lines, received qty & invoiced status", route: "ledger", system: "S/4HANA", keywords: "po display purchasing" },
  { code: "ME41", title: "Create Request for Quotation", description: "Vendor sourcing & HomeSodaMachine real procurement audit", route: "ledger", system: "S/4HANA", keywords: "rfq sourcing hsm homesodamachine" },
  { code: "MIRO", title: "Enter Incoming Invoice", description: "Supplier 3-way match, GR/IR clearing & PPV posting", route: "ledger", system: "S/4HANA", keywords: "invoice verification gr/ir ap ppv" },
  { code: "OPOR", title: "SAP B1 Purchase Orders", description: "Business One purchasing header & line status", route: "ledger", system: "SAP B1", keywords: "b1 po procurement" },

  // Universal Journal & Financials (#finance)
  { code: "ACDOCA", title: "Universal Journal Ledger", description: "Append-only multi-entity double-entry accounting ledger", route: "finance", system: "S/4HANA", keywords: "universal journal gl accounting" },
  { code: "FB01", title: "Post Document", description: "Post balanced G/L journal entries with RBAC enforcement", route: "finance", system: "S/4HANA", keywords: "journal entry post debit credit" },
  { code: "FB50", title: "Enter G/L Account Document", description: "Multi-line G/L posting & account balance verification", route: "finance", system: "S/4HANA", keywords: "gl document journal entry" },
  { code: "FB03", title: "Display Accounting Document", description: "Inspect posted journal vouchers & immutable audit trail", route: "finance", system: "S/4HANA", keywords: "display document voucher" },
  { code: "FB08", title: "Reverse Document", description: "Reversing journal entry & period-safe audit correction", route: "finance", system: "S/4HANA", keywords: "reverse journal entry" },
  { code: "FAGLL03", title: "G/L Account Line Items", description: "Trial balance & account-level debit/credit drilldown", route: "finance", system: "S/4HANA", keywords: "trial balance gl line items" },
  { code: "F.01", title: "Financial Statements", description: "Income Statement, Balance Sheet & Cash Flow Statement", route: "finance", system: "S/4HANA", keywords: "p&l balance sheet cash flow" },
  { code: "OB52", title: "Open & Close Posting Periods", description: "Fiscal period controls & entity closing governance", route: "finance", system: "S/4HANA", keywords: "posting period close fiscal" },
  { code: "FAGL_FCV", title: "Foreign Currency Valuation", description: "Multi-currency consolidation, IC eliminations & CTA FX", route: "finance", system: "S/4HANA", keywords: "fx consolidation cta currency eliminations" },
  { code: "OJDT", title: "SAP B1 Journal Entries", description: "Business One journal ledger federated into Universal Journal", route: "finance", system: "SAP B1", keywords: "b1 journal gl" },

  // 3D Variant CPQ (#configurator)
  { code: "CU50", title: "Variant Configuration Simulation", description: "Live 3D CPQ configurator with real-time clash & fit verification", route: "configurator", system: "S/4HANA", keywords: "cpq variant configurator 3d clash fit quote" },
  { code: "CU41", title: "Configuration Profile", description: "Configurable product families, rules & characteristic domains", route: "configurator", system: "S/4HANA", keywords: "variant profile characteristics rules" },
  { code: "AVC", title: "Advanced Variant Configuration", description: "Geometry-verified BOM, routing & margin calculation engine", route: "configurator", system: "S/4HANA", keywords: "avc variant cpq pricing bom" },

  // ETO Projects & 3D ECO (#eto-ecm)
  { code: "CC01", title: "Create Engineering Change Master", description: "3D ECO blast radius: geometry volume delta & cost exposure", route: "eto-ecm", system: "S/4HANA", keywords: "eco ecm engineering change blast radius" },
  { code: "CS03", title: "Display Material BOM", description: "Multi-level progressive BOM & revision comparison", route: "eto-ecm", system: "S/4HANA", keywords: "bom bill of material diff" },
  { code: "CS15", title: "Material Where-Used List", description: "Affected stock, open POs & work orders impacted by an ECO", route: "eto-ecm", system: "S/4HANA", keywords: "where used impact analysis" },
  { code: "CJ20N", title: "Project Builder (WBS)", description: "Engineer-to-Order WBS hierarchy, Q-Stock & Earned Value CPI/SPI", route: "eto-ecm", system: "S/4HANA", keywords: "eto project wbs evm cpi spi q-stock" },
  { code: "AENR", title: "Change Master Header Table", description: "ECO revision effectivity & interchangeability classification", route: "eto-ecm", system: "S/4HANA", keywords: "eco table revision" },

  // SAP Federation, Multi-ATP & Wire Protocols (#sap-atp)
  { code: "VA01", title: "Create Sales Order", description: "Sales order availability & cross-plant global ATP allocation", route: "sap-atp", system: "S/4HANA", keywords: "sales order atp promise delivery" },
  { code: "CO09", title: "Availability Overview (ATP)", description: "Multi-plant ATP check & regional stockout STO rescue plans", route: "sap-atp", system: "S/4HANA", keywords: "atp availability stockout rescue sto" },
  { code: "LTMC", title: "Migration Cockpit & Data Audit", description: "SAP S/4HANA + B1 dirty-data anomaly detector & graduation", route: "sap-atp", system: "S/4HANA", keywords: "migration audit anomalies federation" },
  { code: "WE02", title: "Display IDoc List", description: "Inspect MATMAS05, BOMMAT04, ORDERS05 & INVOIC02 IDoc payloads", route: "sap-atp", system: "S/4HANA", keywords: "idoc wire matmas orders invoic" },
  { code: "BD87", title: "EDI / IDoc Status Monitor", description: "Parse & validate ANSI X12 EDI 850/855/856/810 & SAP IDocs", route: "sap-atp", system: "S/4HANA", keywords: "edi x12 idoc wire parser" },
  { code: "OITM", title: "SAP B1 Item Master Table", description: "Federated B1 item master cross-walk & UoM anomaly audit", route: "sap-atp", system: "SAP B1", keywords: "b1 item master federation audit" },
  { code: "ORDR", title: "SAP B1 Sales Orders Table", description: "Monterrey B1 sales order demand & blind ATP rescue", route: "sap-atp", system: "SAP B1", keywords: "b1 sales order monterrey rescue" },
  { code: "ODATA", title: "S/4HANA OData v4 Explorer", description: "Query live /sap/opu/odata4/bomcad enterprise API endpoints", route: "sap-atp", system: "S/4HANA", keywords: "odata v4 api metadata wire" },

  // Compliance & Printable PDFs (#compliance)
  { code: "EDOC", title: "eDocument Cockpit", description: "7-country statutory e-invoicing validation & XML inspection", route: "compliance", system: "SAP DRC", keywords: "einvoice xml compliance statutory" },
  { code: "DRC", title: "Document & Reporting Compliance", description: "Live schema & cryptographic signature validator across 7 countries", route: "compliance", system: "SAP DRC", keywords: "drc compliance tax validation" },
  { code: "CFDI", title: "Mexico SAT CFDI 4.0", description: "Signed CFDI 4.0 XML, fiscal UUID & OpenSSL verification", route: "compliance", system: "MX SAT", keywords: "mexico cfdi xml sat tax" },
  { code: "XRECHNUNG", title: "Germany XRechnung 3.0", description: "UBL 2.1 XSD & EN 16931 Schematron compliant e-invoice", route: "compliance", system: "DE UBL", keywords: "germany xrechnung ubl en16931" },
  { code: "FACTURX", title: "France Factur-X 1.07", description: "CII D16B XML & Hybrid PDF/A-3b embedded invoice", route: "compliance", system: "FR CII", keywords: "france facturx pdf/a-3b hybrid" },
  { code: "NFE", title: "Brazil NF-e 4.00", description: "SEFAZ NF-e 4.00 XML validation & access key verification", route: "compliance", system: "BR SEFAZ", keywords: "brazil nfe sefaz xml" },
  { code: "GST", title: "India GST e-Invoice v1.1", description: "NIC JSON Schema v1.1 & RS256 signed IRN verification", route: "compliance", system: "IN NIC", keywords: "india gst irn json" },

  // As-Built 3D Field Digital Twin (#field)
  { code: "IE01", title: "Equipment Master (Field Twin)", description: "Inspect serialized installed assets & immutable as-built BOM", route: "field", system: "S/4HANA", keywords: "equipment serialized asset twin" },
  { code: "IB51", title: "Installed Base (IBase)", description: "3D click-to-quote spare parts & multi-hop ECO supersession", route: "field", system: "S/4HANA", keywords: "ibase spare parts supersession 3d pick" },
  { code: "EQUI", title: "Equipment Master Table", description: "Field serial registry, warranty status & service certificates", route: "field", system: "S/4HANA", keywords: "equi serial field warranty" },
  { code: "OINS", title: "SAP B1 Customer Equipment Card", description: "Installed equipment cards & aftermarket service history", route: "field", system: "SAP B1", keywords: "b1 equipment service card" },

  // 3D Shop-Floor MES Kiosk (#mes)
  { code: "CO01", title: "Create / Dispatch Production Order", description: "Shop-floor work order dispatch queue & routing steps", route: "mes", system: "S/4HANA", keywords: "work order production dispatch" },
  { code: "CO11N", title: "Time Ticket Confirmation", description: "Glove-safe MES timer, labor efficiency, genealogy & QA gate", route: "mes", system: "S/4HANA", keywords: "confirmation mes timer labor qa ncr" },
  { code: "MES", title: "3D Shop-Floor MES Kiosk", description: "Touch kiosk with 3D clearance overlays & QR traveler PDF", route: "mes", system: "MES", keywords: "shop floor kiosk 3d clearance overlay" },
  { code: "OWOR", title: "SAP B1 Production Orders", description: "Business One shop-floor production order execution", route: "mes", system: "SAP B1", keywords: "b1 production order" },

  // WMS & Plant Maintenance (#wms-pm)
  { code: "LT01", title: "Create Transfer Order (Putaway)", description: "WMS directed putaway scoring & bin occupancy heatmap", route: "wms-pm", system: "S/4 EWM", keywords: "wms putaway transfer order bin" },
  { code: "VL06P", title: "Outbound Delivery Wave Picking", description: "Pick waves, SSCC-18 Handling Units & barcode scanner", route: "wms-pm", system: "S/4 EWM", keywords: "wave picking sscc18 handling unit scan" },
  { code: "EWM", title: "Extended Warehouse Management", description: "Live warehouse bin slotting, conservation proof & barcode scan", route: "wms-pm", system: "S/4 EWM", keywords: "ewm warehouse heatmap barcode" },
  { code: "IP01", title: "Create Maintenance Plan", description: "Preventive maintenance plans triggered by hours or cycles", route: "wms-pm", system: "S/4 PM", keywords: "preventive maintenance pm meter plan" },
  { code: "IW31", title: "Create Maintenance Order", description: "Equipment breakdown simulation & APS delivery slip impact", route: "wms-pm", system: "S/4 PM", keywords: "maintenance order breakdown downtime aps" },
  { code: "PM", title: "Plant Maintenance Console", description: "CNC/3D printer runtime meters, overdue PMs & outage sim", route: "wms-pm", system: "S/4 PM", keywords: "plant maintenance equipment meters" },

  // Agentic Copilots (#copilots)
  { code: "JOULE", title: "Agentic ERP Copilots", description: "Autonomous Shortage+3D Fit, 3-Way Match & SAP Repair copilots", route: "copilots", system: "Copilot", keywords: "ai agent copilot joule autonomous" },
  { code: "COPILOT", title: "Launch Agentic Analysis", description: "Run live evidence-backed AI proposals with 3D clearance proofs", route: "copilots", system: "Copilot", keywords: "copilot shortage invoice repair" },
  { code: "APPROVAL", title: "Human-in-the-Loop Approval Queue", description: "RBAC-enforced review, approve, reject & execute queue", route: "copilots", system: "Governance", keywords: "approval queue human rbac proposals" },

  // Part 360° Lookup (opens Part 360° Drawer)
  { code: "MM03", title: "Display Material Master (Part 360°)", description: "Open live Part 360° inspector: stock, MRP, cost & metadata", action: "part360", system: "S/4HANA", keywords: "material master part 360 lookup item" },
  { code: "MARA", title: "General Material Data (Part 360°)", description: "Search workspace material master & open Part 360° dossier", action: "part360", system: "S/4HANA", keywords: "mara material part lookup" },
];

export const WORKBENCH_MODULES = [
  { code: "01", route: "overview", title: "Executive Overview", description: "Workspace KPIs, reconciliation & multi-entity health", keywords: "dashboard home executive summary" },
  { code: "02", route: "configurator", title: "3D Variant CPQ", description: "Real-time 3D parametric fit verification, BOM & margin quote", keywords: "cpq configurator 3d cad quote" },
  { code: "03", route: "mrp", title: "MRP (MD04) & What-If", description: "Time-phased net requirements, pegging & capacity leveling", keywords: "mrp md04 planning what-if aps" },
  { code: "04", route: "ledger", title: "Stock Ledger & HSM", description: "MATDOC inventory subledger, POs & HomeSodaMachine audit", keywords: "stock inventory ledger procurement hsm" },
  { code: "05", route: "eto-ecm", title: "ETO Projects & 3D ECO", description: "WBS earned value, progressive BOM & 3D ECO blast radius", keywords: "eto wbs eco ecm change" },
  { code: "06", route: "finance", title: "Journal & Financials", description: "Universal Journal, Trial Balance, Statements & Consolidation", keywords: "finance accounting gl statements" },
  { code: "07", route: "compliance", title: "Compliance & PDFs", description: "7-country statutory e-invoicing & printable PDF/A-3b docs", keywords: "compliance tax xml pdf facturx" },
  { code: "08", route: "sap-atp", title: "SAP Audit, ATP & Wire", description: "S/4HANA + B1 federation audit, global ATP, EDI, IDoc & OData v4", keywords: "sap audit atp edi idoc odata" },
  { code: "09", route: "field", title: "3D Field Digital Twin", description: "Serialized as-built 3D twin & click-to-quote spare supersession", keywords: "field twin spare parts supersession" },
  { code: "10", route: "mes", title: "3D MES Kiosk", description: "Glove-safe shop-floor timer, 3D clearances, genealogy & QA gate", keywords: "mes shop floor kiosk timer qa" },
  { code: "11", route: "wms-pm", title: "WMS & Plant Maint", description: "Warehouse bin heatmap, barcode scanner, meters & breakdown sim", keywords: "wms warehouse pm maintenance" },
  { code: "12", route: "copilots", title: "Agentic Copilots", description: "Shortage, Invoice Match & SAP Repair agents with RBAC approval", keywords: "copilots ai agents approvals" },
];

export const PERSONA_COMMANDS = [
  { id: "engineer", code: "ROLE", title: "Switch Persona: Engineer", description: "Role: Engineer · Focus: 3D CPQ, ETO/ECO, Field Twin", keywords: "persona engineer cad eco" },
  { id: "buyer", code: "ROLE", title: "Switch Persona: Buyer", description: "Role: Buyer · Focus: Stock Ledger, POs, Copilots", keywords: "persona buyer procurement purchasing" },
  { id: "planner", code: "ROLE", title: "Switch Persona: Planner", description: "Role: Planner · Focus: MRP MD04, WMS/PM, SAP ATP", keywords: "persona planner mrp aps" },
  { id: "shop_floor", code: "ROLE", title: "Switch Persona: Shop Floor", description: "Role: Shop Floor · Focus: 3D MES Kiosk, WMS", keywords: "persona operator shop floor mes" },
  { id: "cfo", code: "ROLE", title: "Switch Persona: CFO", description: "Role: Accountant · Focus: Financials, Compliance, Overview", keywords: "persona cfo accountant finance" },
  { id: "mx_sales", code: "ROLE", title: "Switch Persona: MX Sales", description: "Role: Sales · Entity: MX01 · Focus: SAP ATP, Field, CPQ", keywords: "persona sales mx01 monterrey" },
];

export const DISPLAY_COMMANDS = [
  { id: "density:comfortable", code: "D", title: "Density: Comfortable", description: "Eyes-first calm reading · 45px table rows & airy cards", keywords: "density comfortable relaxed reading spacing" },
  { id: "density:dense", code: "D", title: "Density: Dense", description: "Veteran SAP GUI / Bloomberg power mode · 27px zebra rows & compact KPI ribbon", keywords: "density dense compact power factory table" },
  { id: "theme:light", code: "☀", title: "Theme: Light", description: "Studio precision daylight palette", keywords: "theme light day bright mode" },
  { id: "theme:dark", code: "☾", title: "Theme: Dark", description: "Calibrated multi-elevation dark studio palette", keywords: "theme dark night mode" },
  { id: "theme:system", code: "◐", title: "Theme: System", description: "Automatically follow OS light/dark appearance live", keywords: "theme system auto os appearance" },
  { id: "sidebar:toggle", code: "[", title: "Toggle Sidebar Rail", description: "Collapse or expand sidebar to 56px numbered rail for wide tables", keywords: "sidebar rail collapse expand wide table" },
];

const DEFAULT_ENTITIES = [
  { code: "", title: "All Entities", description: "Consolidated multi-entity view across all legal companies", keywords: "entity all consolidated" },
  { code: "US01", title: "Entity: US01", description: "Filter workbench to US01 (USD · SAP S/4HANA)", keywords: "entity us01 usa omaha usd" },
  { code: "DE01", title: "Entity: DE01", description: "Filter workbench to DE01 (EUR · SAP S/4HANA)", keywords: "entity de01 germany eur" },
  { code: "MX01", title: "Entity: MX01", description: "Filter workbench to MX01 (MXN · SAP Business One)", keywords: "entity mx01 mexico monterrey mxn" },
];

/**
 * Builds the full searchable command catalog from static SAP T-codes, modules, personas,
 * display toggles, live legal entities, and optional dynamic workspace parts.
 */
export function buildPaletteCatalog({ companies = [], parts = [] } = {}) {
  const items = [];

  for (const t of SAP_TCODES) {
    items.push({
      id: `tcode:${t.code}`,
      category: "SAP T-Codes",
      kind: t.action === "part360" ? "part360" : "route",
      code: t.code,
      badge: t.system,
      title: t.title,
      description: t.description,
      route: t.route || "",
      keywords: t.keywords || "",
    });
  }

  for (const m of WORKBENCH_MODULES) {
    items.push({
      id: `module:${m.route}`,
      category: "Modules",
      kind: "route",
      code: m.code,
      badge: `#${m.route}`,
      title: m.title,
      description: m.description,
      route: m.route,
      keywords: m.keywords || "",
    });
  }

  for (const p of PERSONA_COMMANDS) {
    items.push({
      id: `persona:${p.id}`,
      category: "Personas",
      kind: "persona",
      code: p.code,
      badge: "Cockpit",
      title: p.title,
      description: p.description,
      personaId: p.id,
      keywords: p.keywords || "",
    });
  }

  // Merge default entities with any live companies returned by /api/health
  const entityMap = new Map();
  for (const def of DEFAULT_ENTITIES) {
    entityMap.set(def.code, { ...def });
  }
  for (const c of Array.isArray(companies) ? companies : []) {
    const code = typeof c === "string" ? c : (c?.code || c?.company || c?.id || "");
    if (!code) continue;
    const ccy = typeof c === "object" ? (c.functional_currency || c.currency || "") : "";
    const name = typeof c === "object" ? (c.legal_name || c.name || "") : "";
    const origin = typeof c === "object" ? (c.erp_origin || "") : "";
    entityMap.set(code, {
      code,
      title: `Entity: ${code}`,
      description: [name, ccy, origin].filter(Boolean).join(" · ") || `Filter workbench to ${code}`,
      keywords: `entity company ${code} ${ccy} ${name}`.toLowerCase(),
    });
  }
  for (const ent of entityMap.values()) {
    items.push({
      id: `entity:${ent.code || "ALL"}`,
      category: "Entities",
      kind: "entity",
      code: ent.code || "ALL",
      badge: "Scope",
      title: ent.title,
      description: ent.description,
      entityCode: ent.code,
      keywords: ent.keywords || "",
    });
  }

  for (const d of DISPLAY_COMMANDS) {
    items.push({
      id: `display:${d.id}`,
      category: "Display",
      kind: "display",
      code: d.code,
      badge: "UX",
      title: d.title,
      description: d.description,
      commandId: d.id,
      keywords: d.keywords || "",
    });
  }

  for (const part of Array.isArray(parts) ? parts : []) {
    if (!part) continue;
    const partId = typeof part === "string" ? part : (part.part_id || part.id || part.code || "");
    if (!partId) continue;
    const desc = typeof part === "object" ? (part.description || part.name || part.title || "") : "";
    const rev = typeof part === "object" && part.revision ? `Rev ${part.revision}` : "";
    const cat = typeof part === "object" ? (part.category || part.kind || "") : "";
    items.push({
      id: `part:${partId}`,
      category: "Workspace Parts",
      kind: "part360",
      code: partId,
      badge: rev || "Part 360°",
      title: desc || partId,
      description: [cat, rev, "Open Part 360° live inspector"].filter(Boolean).join(" · "),
      partId,
      keywords: `part material mm03 mara ${partId} ${desc} ${cat}`.toLowerCase(),
    });
  }

  return items;
}

function fuzzySubsequenceScore(query, text) {
  if (!query || !text) return 0;
  let qi = 0;
  let score = 0;
  let consecutive = 0;
  let firstIdx = -1;
  let lastIdx = -1;

  for (let ti = 0; ti < text.length && qi < query.length; ti++) {
    if (text[ti] === query[qi]) {
      if (firstIdx === -1) firstIdx = ti;
      consecutive = lastIdx === ti - 1 ? consecutive + 1 : 1;
      const isBoundary = ti === 0 || /[\s\-_/:.()]/.test(text[ti - 1]);
      score += 12 + consecutive * 6 + (isBoundary ? 10 : 0);
      lastIdx = ti;
      qi++;
    }
  }
  if (qi < query.length) return 0;
  const spread = lastIdx - firstIdx + 1;
  return Math.max(1, 140 + score - Math.min(80, spread * 2));
}

/**
 * Scores a palette item against a user query. Returns 0 for non-matches.
 */
export function scorePaletteItem(item, rawQuery) {
  const q = String(rawQuery || "").trim().toLowerCase();
  if (!q) return 1;

  const code = String(item.code || "").toLowerCase();
  const title = String(item.title || "").toLowerCase();
  const desc = String(item.description || "").toLowerCase();
  const route = String(item.route || "").toLowerCase();
  const keywords = String(item.keywords || "").toLowerCase();
  const badge = String(item.badge || "").toLowerCase();

  // Highest priority: exact T-code / part ID match
  if (code === q) return 1200;
  if (code && code.startsWith(q)) return 960 - Math.min(80, (code.length - q.length) * 4);

  // Multi-token AND match (e.g., "density dense", "sap b1", "mx sales")
  const tokens = q.split(/\s+/).filter(Boolean);
  const haystack = `${code} ${title} ${desc} ${route} ${badge} ${keywords}`;

  if (tokens.length > 1) {
    let total = 0;
    for (const tok of tokens) {
      if (code === tok) total += 320;
      else if (code.startsWith(tok)) total += 240;
      else if (title.includes(tok)) total += 180;
      else if (haystack.includes(tok)) total += 110;
      else {
        const fz = fuzzySubsequenceScore(tok, haystack);
        if (!fz) return 0;
        total += Math.floor(fz * 0.4);
      }
    }
    return total;
  }

  if (title === q) return 840;
  if (title.startsWith(q)) return 760;
  if (route === q) return 720;
  if (code.includes(q)) return 680;
  if (title.includes(q)) return 620;
  if (route && route.includes(q)) return 560;
  if (keywords.includes(q)) return 480;
  if (desc.includes(q)) return 420;
  if (badge.includes(q)) return 360;

  // Fuzzy subsequence fallback on code first, then title, then combined
  const fzCode = fuzzySubsequenceScore(q, code);
  if (fzCode > 0) return 320 + fzCode;
  const fzTitle = fuzzySubsequenceScore(q, title);
  if (fzTitle > 0) return 220 + fzTitle;
  const fzAll = fuzzySubsequenceScore(q, `${code} ${title} ${keywords}`);
  return fzAll > 0 ? Math.floor(fzAll * 0.7) : 0;
}

const DEFAULT_CATEGORY_ORDER = [
  "SAP T-Codes",
  "Modules",
  "Personas",
  "Entities",
  "Display",
  "Workspace Parts",
];

/**
 * Filters and ranks palette items for a query.
 * With an empty query, returns a balanced curated overview across all categories
 * ordered strictly in DEFAULT_CATEGORY_ORDER so keyboard navigation matches visual order.
 */
export function searchPaletteItems(items, query = "", { limit = 48 } = {}) {
  const q = String(query || "").trim();
  if (!q) {
    const featuredTcodes = new Set(["MD04", "ACDOCA", "CU50", "MM03", "MB51", "VA01", "CO11N", "EDOC", "JOULE", "OITM"]);
    const curated = [];
    for (const cat of DEFAULT_CATEGORY_ORDER) {
      for (const it of items) {
        if (it.category !== cat) continue;
        if (it.category === "SAP T-Codes" && !featuredTcodes.has(it.code)) continue;
        curated.push({ ...it, _score: 1 });
      }
    }
    return curated.slice(0, limit);
  }

  const scored = [];
  for (const item of items) {
    const score = scorePaletteItem(item, q);
    if (score > 0) {
      scored.push({ ...item, _score: score });
    }
  }

  scored.sort((a, b) => {
    if (b._score !== a._score) return b._score - a._score;
    const ca = DEFAULT_CATEGORY_ORDER.indexOf(a.category);
    const cb = DEFAULT_CATEGORY_ORDER.indexOf(b.category);
    if (ca !== cb) return ca - cb;
    return String(a.code || a.title).localeCompare(String(b.code || b.title));
  });

  return scored.slice(0, limit);
}

/**
 * Mounts the interactive browser Command Palette modal onto `#command-palette` & `#command-palette-backdrop`.
 */
export function createCommandPalette({
  getCompanies = () => [],
  fetchParts = null,
  onNavigate,
  onPersona,
  onEntity,
  onDensity,
  onThemeMode,
  onToggleSidebar,
  onPart360,
}) {
  const backdrop = document.getElementById("command-palette-backdrop");
  const modal = document.getElementById("command-palette");
  const input = document.getElementById("palette-input");
  const listEl = document.getElementById("palette-results");
  const countEl = document.getElementById("palette-count");

  let isOpen = false;
  let activeIndex = 0;
  let visibleItems = [];
  let cachedParts = [];
  let partsLoaded = false;
  let partsFetching = false;

  async function ensurePartsLoaded() {
    if (partsLoaded || partsFetching || typeof fetchParts !== "function") return;
    partsFetching = true;
    try {
      const raw = await fetchParts();
      const list = Array.isArray(raw) ? raw : (raw?.parts || raw?.items || []);
      if (Array.isArray(list)) {
        cachedParts = list;
        partsLoaded = true;
        if (isOpen) renderList(input?.value || "");
      }
    } catch {
      // Optional endpoint: fail silently if workspace does not expose /api/parts yet.
      partsLoaded = true;
    } finally {
      partsFetching = false;
    }
  }

  function renderList(query) {
    if (!listEl) return;
    const catalog = buildPaletteCatalog({
      companies: getCompanies(),
      parts: cachedParts,
    });
    visibleItems = searchPaletteItems(catalog, query, { limit: 48 });
    if (activeIndex >= visibleItems.length) activeIndex = 0;
    if (activeIndex < 0) activeIndex = 0;

    if (countEl) {
      countEl.textContent = query.trim()
        ? `${visibleItems.length} match${visibleItems.length === 1 ? "" : "es"}`
        : `${catalog.length} commands · ${SAP_TCODES.length} SAP T-codes`;
    }

    if (!visibleItems.length) {
      listEl.innerHTML = `
        <div class="palette-empty">
          <strong>No matching SAP T-code, module, or part</strong>
          <div class="muted">Try <code>MD04</code>, <code>ACDOCA</code>, <code>CU50</code>, <code>MM03</code>, <code>CO11N</code>, <code>OITM</code>, or <code>dense</code>.</div>
        </div>
      `;
      return;
    }

    const q = String(query || "").trim();
    if (!q) {
      // Group cleanly by category on empty query
      let html = "";
      let flatIdx = 0;
      for (const cat of DEFAULT_CATEGORY_ORDER) {
        const group = visibleItems.filter((it) => it.category === cat);
        if (!group.length) continue;
        html += `<div class="palette-group-label">${esc(cat)}</div>`;
        for (const item of group) {
          const idx = visibleItems.indexOf(item);
          html += renderItemRow(item, idx, idx === activeIndex);
          flatIdx++;
        }
      }
      if (flatIdx === 0) {
        html = visibleItems.map((it, idx) => renderItemRow(it, idx, idx === activeIndex)).join("");
      }
      listEl.innerHTML = html;
    } else {
      listEl.innerHTML = visibleItems
        .map((it, idx) => renderItemRow(it, idx, idx === activeIndex))
        .join("");
    }
  }

  function renderItemRow(item, idx, isSelected) {
    const codeTone =
      item.category === "SAP T-Codes"
        ? "palette-code-sap"
        : item.category === "Workspace Parts"
          ? "palette-code-part"
          : item.category === "Display"
            ? "palette-code-ux"
            : "";
    return `
      <button
        type="button"
        class="palette-item${isSelected ? " active" : ""}"
        role="option"
        aria-selected="${isSelected ? "true" : "false"}"
        data-palette-idx="${idx}"
      >
        <span class="palette-code mono ${codeTone}">${esc(item.code)}</span>
        <span class="palette-item-main">
          <span class="palette-item-title">${esc(item.title)}</span>
          <span class="palette-item-desc">${esc(item.description)}</span>
        </span>
        <span class="palette-item-meta">
          ${item.badge ? `<span class="palette-tag mono">${esc(item.badge)}</span>` : ""}
          <span class="palette-cat">${esc(item.category)}</span>
        </span>
      </button>
    `;
  }

  function updateHighlight() {
    if (!listEl) return;
    const rows = listEl.querySelectorAll(".palette-item[data-palette-idx]");
    rows.forEach((row) => {
      const active = Number(row.dataset.paletteIdx) === activeIndex;
      row.classList.toggle("active", active);
      row.setAttribute("aria-selected", active ? "true" : "false");
      if (active && typeof row.scrollIntoView === "function") {
        row.scrollIntoView({ block: "nearest" });
      }
    });
  }

  function executeItem(item) {
    if (!item) return;
    close();
    if (item.kind === "route" && item.route) {
      onNavigate?.(item.route, item);
    } else if (item.kind === "persona" && item.personaId) {
      onPersona?.(item.personaId);
    } else if (item.kind === "entity") {
      onEntity?.(item.entityCode ?? "");
    } else if (item.kind === "part360") {
      onPart360?.(item.partId || "");
    } else if (item.kind === "display") {
      const cmd = item.commandId || "";
      if (cmd === "density:comfortable") onDensity?.("comfortable");
      else if (cmd === "density:dense") onDensity?.("dense");
      else if (cmd === "theme:light") onThemeMode?.("light");
      else if (cmd === "theme:dark") onThemeMode?.("dark");
      else if (cmd === "theme:system") onThemeMode?.("system");
      else if (cmd === "sidebar:toggle") onToggleSidebar?.();
    }
  }

  function open(initialQuery = "") {
    if (!modal || !backdrop) return;
    isOpen = true;
    activeIndex = 0;
    backdrop.hidden = false;
    modal.hidden = false;
    if (input) {
      input.value = String(initialQuery || "");
      renderList(input.value);
      requestAnimationFrame(() => {
        input.focus();
        input.select();
      });
    } else {
      renderList("");
    }
    ensurePartsLoaded();
  }

  function close() {
    if (!modal || !backdrop) return;
    isOpen = false;
    backdrop.hidden = true;
    modal.hidden = true;
  }

  function toggle() {
    if (isOpen) close();
    else open("");
  }

  input?.addEventListener("input", () => {
    activeIndex = 0;
    renderList(input.value);
  });

  input?.addEventListener("keydown", (ev) => {
    if (ev.key === "ArrowDown") {
      ev.preventDefault();
      if (visibleItems.length) {
        activeIndex = (activeIndex + 1) % visibleItems.length;
        updateHighlight();
      }
    } else if (ev.key === "ArrowUp") {
      ev.preventDefault();
      if (visibleItems.length) {
        activeIndex = (activeIndex - 1 + visibleItems.length) % visibleItems.length;
        updateHighlight();
      }
    } else if (ev.key === "Home") {
      ev.preventDefault();
      activeIndex = 0;
      updateHighlight();
    } else if (ev.key === "End") {
      ev.preventDefault();
      activeIndex = Math.max(0, visibleItems.length - 1);
      updateHighlight();
    } else if (ev.key === "Enter") {
      ev.preventDefault();
      executeItem(visibleItems[activeIndex]);
    } else if (ev.key === "Escape") {
      ev.preventDefault();
      close();
    }
  });

  listEl?.addEventListener("click", (ev) => {
    const btn = ev.target.closest(".palette-item[data-palette-idx]");
    if (!btn) return;
    executeItem(visibleItems[Number(btn.dataset.paletteIdx)]);
  });

  listEl?.addEventListener("mousemove", (ev) => {
    const btn = ev.target.closest(".palette-item[data-palette-idx]");
    if (!btn) return;
    const idx = Number(btn.dataset.paletteIdx);
    if (idx !== activeIndex) {
      activeIndex = idx;
      updateHighlight();
    }
  });

  backdrop?.addEventListener("click", close);
  document.getElementById("palette-close")?.addEventListener("click", close);

  return {
    open,
    close,
    toggle,
    isOpen: () => isOpen,
    refreshParts() {
      partsLoaded = false;
      return ensurePartsLoaded();
    },
  };
}
