// BOMCAD Command Palette — Area-Aware Navigation, Deep Links, Filters, Test Role Presets & Display
// Pure catalog + fuzzy/prefix search engine (Node-testable) paired with accessible browser modal UI.

import { esc } from "./format.js";

export const BOOKS_SECTIONS = [
  {
    code: "BOOKS",
    route: "books/review",
    title: "Review",
    description: "Profit & loss, balance sheet, cash position & company vault overview",
    keywords: "books review statements profit loss p&l balance sheet cash vault summary quickbooks",
  },
  {
    code: "BOOKS",
    route: "books/money_out",
    title: "Money out",
    description: "Purchase orders, vendor bills, receipt capture, card expenses & payroll",
    keywords: "books money out money_out bills vendors purchase orders po receipts expenses payroll ap",
  },
  {
    code: "BOOKS",
    route: "books/money_in",
    title: "Money in",
    description: "Shipments, customer invoices, payments, processor payouts, sales tax & estimates",
    keywords: "books money in money_in invoices customers shipments payments payouts sales tax estimates ar",
  },
  {
    code: "BOOKS",
    route: "books/banking",
    title: "Banking",
    description: "Import bank or card statements, match transactions & reconcile balances",
    keywords: "books banking bank statements csv ofx match reconcile checking credit card transfer",
  },
  {
    code: "BOOKS",
    route: "books/builds_close",
    title: "Builds & close",
    description: "Production build margins, future job quotes, month-end close & vault backups",
    keywords: "books builds close builds_close margin production quote month close backup export restore",
  },
];

export const WORKBENCH_MODULES = [
  {
    code: "01",
    route: "overview",
    title: "Overview",
    description: "Workspace summary, key metrics & multi-entity reconciliation health",
    keywords: "overview dashboard home executive summary kpi reconciliation operations",
  },
  {
    code: "02",
    route: "configurator",
    title: "Configurator",
    description: "Interactive 3D product options, fit verification, BOM & quote margin",
    keywords: "configurator cpq variant 3d cad quote cu50 avc",
  },
  {
    code: "03",
    route: "mrp",
    title: "Planning",
    description: "Time-phased material requirements, pegging, shortages & capacity leveling",
    keywords: "planning mrp md04 md01n cm25 what-if aps capacity",
  },
  {
    code: "04",
    route: "ledger",
    title: "Inventory",
    description: "Stock balances, goods movements, purchase orders & vendor sourcing",
    keywords: "inventory stock ledger procurement po matdoc mb51 migo miro hardware reconciliation",
  },
  {
    code: "05",
    route: "eto-ecm",
    title: "Engineering changes",
    description: "Change impact analysis, revision BOM diffs & engineer-to-order projects",
    keywords: "engineering changes eco ecm eto wbs cc01 cs03 cs15 cj20n blast radius",
  },
  {
    code: "06",
    route: "finance",
    title: "Journal",
    description: "General ledger entries, trial balance, financial statements & consolidation",
    keywords: "journal finance accounting gl statements trial balance acdoca fb01 f.01 consolidation",
  },
  {
    code: "07",
    route: "compliance",
    title: "Compliance",
    description: "Country e-invoicing validation, tax schemas & printable PDF documents",
    keywords: "compliance tax xml pdf einvoice drc edoc cfdi xrechnung facturx nfe gst",
  },
  {
    code: "08",
    route: "sap-atp",
    title: "Sales & availability",
    description: "Cross-plant delivery promises, stockout transfers, data audits & ERP links",
    keywords: "sales availability atp sap audit federation edi idoc odata va01 co09 oitm ltmc we02",
  },
  {
    code: "09",
    route: "field",
    title: "Field service",
    description: "Serialized equipment twins, as-built records & spare parts replacement",
    keywords: "field service twin equipment serialized spare parts supersession ie01 ib51 equi",
  },
  {
    code: "10",
    route: "mes",
    title: "Shop floor",
    description: "Work order dispatch, operator timer, 3D clearances, genealogy & QA checks",
    keywords: "shop floor mes kiosk timer work order production co01 co11n qa traveler",
  },
  {
    code: "11",
    route: "wms-pm",
    title: "Warehouse",
    description: "Bin storage heatmap, wave picking, barcode scans & equipment maintenance",
    keywords: "warehouse wms pm maintenance putaway picking bins meters breakdown lt01 vl06p ip01 iw31",
  },
  {
    code: "12",
    route: "copilots",
    title: "Approvals",
    description: "Review, approve or reject automated shortage, invoice & data proposals",
    keywords: "approvals copilots ai agents proposals queue review rbac joule",
  },
];

export const SAP_TCODES = [
  // Planning (#mrp)
  { code: "MD04", title: "Stock & requirements list", description: "Time-phased supply horizon, pegging & shortage alerts", route: "mrp", system: "S/4HANA", keywords: "mrp planning requirements pegging shortage s4hana" },
  { code: "MD01N", title: "Live planning run", description: "Run net requirements calculation & demand surge simulation", route: "mrp", system: "S/4HANA", keywords: "mrp live what-if simulation planning s4hana" },
  { code: "MD05", title: "Planning exception list", description: "Review planned orders, expedite & defer exception queue", route: "mrp", system: "S/4HANA", keywords: "mrp list exceptions expedite planning s4hana" },
  { code: "CM25", title: "Finite capacity leveling", description: "Work center load histograms & finite capacity dispatch", route: "mrp", system: "S/4HANA", keywords: "aps capacity work center overload planning s4hana" },
  { code: "OMRP", title: "Planning order recommendations", description: "Order recommendation wizard & planned replenishment", route: "mrp", system: "SAP B1", keywords: "sap b1 mrp wizard planned orders planning" },

  // Inventory & Procurement (#ledger)
  { code: "MB51", title: "Material movement list", description: "Stock movement audit log, FIFO layers & lot history", route: "ledger", system: "S/4HANA", keywords: "stock movement goods receipt issue inventory s4hana" },
  { code: "MMBE", title: "Multi-plant stock overview", description: "Inventory across unrestricted, project stock & quarantine", route: "ledger", system: "S/4HANA", keywords: "inventory balance stock on hand q-stock s4hana" },
  { code: "MIGO", title: "Post goods movement", description: "Post goods receipts, issues, transfers & inventory valuation", route: "ledger", system: "S/4HANA", keywords: "goods receipt issue transfer subledger inventory s4hana" },
  { code: "MATDOC", title: "Inventory movement subledger", description: "Material movement ledger with general ledger tie-out proof", route: "ledger", system: "S/4HANA", keywords: "matdoc subledger reconciliation valuation inventory s4hana" },
  { code: "MI01", title: "Physical inventory count", description: "Cycle count adjustments & stock valuation variance review", route: "ledger", system: "S/4HANA", keywords: "cycle count physical inventory s4hana" },
  { code: "OITW", title: "Items by warehouse", description: "Warehouse stock balances & unit cost layers", route: "ledger", system: "SAP B1", keywords: "sap b1 warehouse stock inventory" },
  { code: "ME21N", title: "Create purchase order", description: "Procurement orders, vendor pricing & receiving pipeline", route: "ledger", system: "S/4HANA", keywords: "purchase order po procurement vendor inventory s4hana" },
  { code: "ME23N", title: "Display purchase order", description: "Inspect open PO lines, received quantity & billed status", route: "ledger", system: "S/4HANA", keywords: "po display purchasing inventory s4hana" },
  { code: "ME41", title: "Vendor request for quotation", description: "Vendor sourcing & hardware procurement reconciliation", route: "ledger", system: "S/4HANA", keywords: "rfq sourcing hardware ledger inventory s4hana" },
  { code: "MIRO", title: "Incoming supplier invoice match", description: "Supplier 3-way match, receipt clearing & price variance posting", route: "ledger", system: "S/4HANA", keywords: "invoice verification gr/ir ap ppv inventory s4hana" },
  { code: "OPOR", title: "Purchase orders list", description: "Purchasing header & line receiving status", route: "ledger", system: "SAP B1", keywords: "sap b1 po procurement inventory" },

  // Journal & Financials (#finance)
  { code: "ACDOCA", title: "Universal journal ledger", description: "Append-only multi-entity double-entry accounting ledger", route: "finance", system: "S/4HANA", keywords: "universal journal gl accounting finance s4hana" },
  { code: "FB01", title: "Post journal document", description: "Post balanced journal entries with role permission checks", route: "finance", system: "S/4HANA", keywords: "journal entry post debit credit rbac finance s4hana" },
  { code: "FB50", title: "Enter general ledger document", description: "Multi-line journal posting & account balance verification", route: "finance", system: "S/4HANA", keywords: "gl document journal entry finance s4hana" },
  { code: "FB03", title: "Display accounting document", description: "Inspect posted journal vouchers & immutable audit trail", route: "finance", system: "S/4HANA", keywords: "display document voucher journal finance s4hana" },
  { code: "FB08", title: "Reverse accounting document", description: "Reversing journal entry & period-safe audit correction", route: "finance", system: "S/4HANA", keywords: "reverse journal entry finance s4hana" },
  { code: "FAGLL03", title: "Account line items & trial balance", description: "Trial balance & account-level debit and credit drilldown", route: "finance", system: "S/4HANA", keywords: "trial balance gl line items journal finance s4hana" },
  { code: "F.01", title: "Financial statements", description: "Income statement, balance sheet & cash flow statement", route: "finance", system: "S/4HANA", keywords: "p&l balance sheet cash flow journal finance s4hana" },
  { code: "OB52", title: "Open & close posting periods", description: "Fiscal period controls & entity closing governance", route: "finance", system: "S/4HANA", keywords: "posting period close fiscal journal finance s4hana" },
  { code: "FAGL_FCV", title: "Foreign currency valuation", description: "Multi-currency consolidation, eliminations & currency translation", route: "finance", system: "S/4HANA", keywords: "fx consolidation cta currency eliminations ic journal finance s4hana" },
  { code: "OJDT", title: "Federated journal entries", description: "External business journal entries federated into Universal Journal", route: "finance", system: "SAP B1", keywords: "sap b1 journal gl finance" },

  // Configurator (#configurator)
  { code: "CU50", title: "Variant configuration simulation", description: "Live 3D product configurator with clash & fit verification", route: "configurator", system: "S/4HANA", keywords: "cpq variant configurator 3d clash fit quote s4hana" },
  { code: "CU41", title: "Configuration profile & rules", description: "Configurable product families, rules & option domains", route: "configurator", system: "S/4HANA", keywords: "variant profile characteristics rules configurator s4hana" },
  { code: "AVC", title: "Advanced variant configuration", description: "Geometry-verified BOM, routing & margin quote engine", route: "configurator", system: "S/4HANA", keywords: "avc variant cpq pricing bom configurator s4hana" },

  // Engineering changes (#eto-ecm)
  { code: "CC01", title: "Engineering change impact", description: "3D change blast radius, geometry volume delta & cost exposure", route: "eto-ecm", system: "S/4HANA", keywords: "eco ecm engineering change blast radius s4hana" },
  { code: "CS03", title: "Material BOM comparison", description: "Multi-level progressive BOM & revision diff comparison", route: "eto-ecm", system: "S/4HANA", keywords: "bom bill of material diff engineering changes s4hana" },
  { code: "CS15", title: "Where-used impact list", description: "Affected stock, open purchase orders & work orders for a change", route: "eto-ecm", system: "S/4HANA", keywords: "where used impact analysis eco engineering changes s4hana" },
  { code: "CJ20N", title: "Project builder & WBS", description: "Engineer-to-order hierarchy, project stock & earned value metrics", route: "eto-ecm", system: "S/4HANA", keywords: "eto project wbs evm cpi spi q-stock engineering changes s4hana" },
  { code: "AENR", title: "Change revision effectivity", description: "Revision effectivity dates & part interchangeability rules", route: "eto-ecm", system: "S/4HANA", keywords: "eco table revision engineering changes s4hana" },

  // Sales & availability (#sap-atp)
  { code: "VA01", title: "Sales order & delivery promise", description: "Sales order availability & cross-plant delivery allocation", route: "sap-atp", system: "S/4HANA", keywords: "sales order atp promise delivery availability s4hana" },
  { code: "CO09", title: "Multi-plant availability check", description: "Global availability check & regional stockout transfer plans", route: "sap-atp", system: "S/4HANA", keywords: "atp availability stockout rescue sto sales s4hana" },
  { code: "LTMC", title: "Migration & data anomaly audit", description: "Cross-system dirty-data anomaly detector & migration checks", route: "sap-atp", system: "S/4HANA", keywords: "migration audit anomalies federation sap b1 s4hana" },
  { code: "WE02", title: "Outbound & inbound IDoc payloads", description: "Inspect material, BOM, order & invoice message payloads", route: "sap-atp", system: "S/4HANA", keywords: "idoc wire matmas05 bommat04 orders05 invoic02 s4hana" },
  { code: "BD87", title: "EDI & IDoc message monitor", description: "Parse & validate X12 EDI transactions and IDoc status", route: "sap-atp", system: "S/4HANA", keywords: "edi x12 850 855 856 810 idoc wire parser s4hana" },
  { code: "OITM", title: "Federated item master cross-walk", description: "Item master mapping & unit-of-measure anomaly audit", route: "sap-atp", system: "SAP B1", keywords: "sap b1 item master federation audit uom" },
  { code: "ORDR", title: "Regional sales order demand", description: "Regional sales order demand & cross-plant stockout rescue", route: "sap-atp", system: "SAP B1", keywords: "sap b1 sales order monterrey rescue atp" },
  { code: "ODATA", title: "Enterprise OData v4 explorer", description: "Query live enterprise API endpoints & service metadata", route: "sap-atp", system: "S/4HANA", keywords: "odata v4 api metadata wire s4hana" },

  // Compliance (#compliance)
  { code: "EDOC", title: "Electronic document cockpit", description: "7-country statutory e-invoicing validation & XML inspection", route: "compliance", system: "SAP DRC", keywords: "einvoice xml compliance statutory drc" },
  { code: "DRC", title: "Statutory reporting compliance", description: "Live schema & cryptographic signature validator across 7 countries", route: "compliance", system: "SAP DRC", keywords: "drc compliance tax validation sap" },
  { code: "CFDI", title: "Mexico CFDI 4.0 e-invoice", description: "Signed CFDI 4.0 XML, fiscal UUID & signature verification", route: "compliance", system: "MX SAT", keywords: "mexico cfdi xml sat tax compliance" },
  { code: "XRECHNUNG", title: "Germany XRechnung 3.0 e-invoice", description: "UBL 2.1 schema & EN 16931 rules compliant e-invoice", route: "compliance", system: "DE UBL", keywords: "germany xrechnung ubl en16931 schematron compliance" },
  { code: "FACTURX", title: "France Factur-X 1.07 hybrid PDF", description: "CII XML & embedded PDF/A-3b hybrid invoice document", route: "compliance", system: "FR CII", keywords: "france facturx pdf/a-3b hybrid cii compliance" },
  { code: "NFE", title: "Brazil NF-e 4.00 e-invoice", description: "SEFAZ NF-e 4.00 XML validation & access key verification", route: "compliance", system: "BR SEFAZ", keywords: "brazil nfe sefaz xml compliance" },
  { code: "GST", title: "India GST e-invoice v1.1", description: "NIC JSON schema v1.1 & signed IRN verification", route: "compliance", system: "IN NIC", keywords: "india gst irn json rs256 compliance" },

  // Field service (#field)
  { code: "IE01", title: "Serialized equipment master", description: "Inspect serialized installed assets & immutable as-built BOM", route: "field", system: "S/4HANA", keywords: "equipment serialized asset twin field service s4hana" },
  { code: "IB51", title: "Installed base & spare parts", description: "3D click-to-quote spare parts & multi-hop revision replacement", route: "field", system: "S/4HANA", keywords: "ibase spare parts supersession 3d pick field service s4hana" },
  { code: "EQUI", title: "Field serial & warranty registry", description: "Installed serial registry, warranty status & service certificates", route: "field", system: "S/4HANA", keywords: "equi serial field warranty service s4hana" },
  { code: "OINS", title: "Customer equipment service card", description: "Installed equipment cards & aftermarket service history", route: "field", system: "SAP B1", keywords: "sap b1 equipment service card field" },

  // Shop floor (#mes)
  { code: "CO01", title: "Production order dispatch", description: "Shop-floor work order dispatch queue & routing steps", route: "mes", system: "S/4HANA", keywords: "work order production dispatch shop floor mes s4hana" },
  { code: "CO11N", title: "Shop-floor time confirmation", description: "Glove-safe timer, labor efficiency, genealogy & QA gate", route: "mes", system: "S/4HANA", keywords: "confirmation mes timer labor qa ncr shop floor s4hana" },
  { code: "MES", title: "3D shop-floor execution kiosk", description: "Touch kiosk with 3D clearance overlays & QR traveler PDF", route: "mes", system: "MES", keywords: "shop floor kiosk 3d clearance overlay mes" },
  { code: "OWOR", title: "Shop-floor production orders", description: "Shop-floor production order tracking & completion", route: "mes", system: "SAP B1", keywords: "sap b1 production order shop floor mes" },

  // Warehouse (#wms-pm)
  { code: "LT01", title: "Directed putaway transfer order", description: "Directed bin putaway scoring & warehouse occupancy heatmap", route: "wms-pm", system: "S/4 EWM", keywords: "wms ewm putaway transfer order bin warehouse" },
  { code: "VL06P", title: "Outbound wave picking", description: "Pick waves, shipping handling units & barcode scanner", route: "wms-pm", system: "S/4 EWM", keywords: "wave picking sscc18 handling unit scan wms warehouse" },
  { code: "EWM", title: "Warehouse bin slotting & scan", description: "Live warehouse bin slotting, inventory conservation & scan", route: "wms-pm", system: "S/4 EWM", keywords: "ewm wms warehouse heatmap barcode" },
  { code: "IP01", title: "Preventive maintenance plans", description: "Scheduled maintenance plans triggered by runtime hours or cycles", route: "wms-pm", system: "S/4 PM", keywords: "preventive maintenance pm meter plan warehouse" },
  { code: "IW31", title: "Maintenance order & outage sim", description: "Equipment breakdown simulation & delivery schedule impact", route: "wms-pm", system: "S/4 PM", keywords: "maintenance order breakdown downtime aps pm warehouse" },
  { code: "PM", title: "Equipment meters & maintenance", description: "Machine runtime meters, overdue service & outage simulation", route: "wms-pm", system: "S/4 PM", keywords: "plant maintenance equipment meters cnc warehouse" },

  // Approvals (#copilots)
  { code: "JOULE", title: "Automated proposal copilots", description: "Shortage fit, invoice match & data repair proposal agents", route: "copilots", system: "Copilot", keywords: "ai agent copilot joule autonomous approvals" },
  { code: "COPILOT", title: "Run automated analysis proposals", description: "Generate evidence-backed proposals with 3D clearance proofs", route: "copilots", system: "Copilot", keywords: "copilot shortage invoice repair approvals" },
  { code: "APPROVAL", title: "Human-in-the-loop approval queue", description: "Role-checked review, approve, reject & execute queue", route: "copilots", system: "Governance", keywords: "approval queue human rbac proposals copilots" },

  // Part 360° Inspector (Operations only — opens Material Master drawer)
  { code: "MM03", title: "Material master inspector", description: "Open live Part 360° inspector for stock, planning, cost & specs", action: "part360", system: "S/4HANA", keywords: "material master part 360 lookup item mm03 s4hana" },
  { code: "MARA", title: "General material directory", description: "Search workspace materials and open Part 360° inspector", action: "part360", system: "S/4HANA", keywords: "mara material part 360 lookup s4hana" },
];

export const PERSONA_COMMANDS = [
  {
    id: "engineer",
    code: "TEST",
    title: "Test role preset: Engineer",
    description: "Simulate Engineer permissions · Focuses Configurator, Engineering changes, Field service",
    keywords: "test role preset persona switch engineer cad eco rbac",
  },
  {
    id: "buyer",
    code: "TEST",
    title: "Test role preset: Buyer",
    description: "Simulate Buyer permissions · Focuses Inventory, purchase orders, Approvals",
    keywords: "test role preset persona switch buyer procurement purchasing rbac",
  },
  {
    id: "planner",
    code: "TEST",
    title: "Test role preset: Planner",
    description: "Simulate Planner permissions · Focuses Planning, Warehouse, Sales & availability",
    keywords: "test role preset persona switch planner mrp md04 aps rbac",
  },
  {
    id: "shop_floor",
    code: "TEST",
    title: "Test role preset: Shop Floor",
    description: "Simulate Shop Floor permissions · Focuses Shop floor, Warehouse",
    keywords: "test role preset persona switch operator shop floor mes rbac",
  },
  {
    id: "cfo",
    code: "TEST",
    title: "Test role preset: CFO",
    description: "Simulate Accountant permissions · Focuses Journal, Compliance, Overview",
    keywords: "test role preset persona switch cfo accountant finance rbac",
  },
  {
    id: "mx_sales",
    code: "TEST",
    title: "Test role preset: MX Sales",
    description: "Simulate Sales permissions · Filters entity MX01 · Focuses Sales & availability, Field service, Configurator",
    keywords: "test role preset persona switch sales mx01 monterrey rbac",
  },
];

export const DISPLAY_COMMANDS = [
  {
    id: "density:comfortable",
    code: "D",
    title: "Density: Comfortable",
    description: "Roomy row spacing and 45px table rows for calm reading",
    keywords: "display density row spacing comfortable relaxed reading ui",
  },
  {
    id: "density:dense",
    code: "D",
    title: "Density: Dense",
    description: "Compact row spacing with 27px zebra rows & tight KPI strip",
    keywords: "display density row spacing dense compact power factory table sap gui bloomberg ui",
  },
  {
    id: "theme:light",
    code: "☀",
    title: "Theme: Light",
    description: "Switch appearance to daylight color palette",
    keywords: "display theme appearance light day bright mode ui",
  },
  {
    id: "theme:dark",
    code: "☾",
    title: "Theme: Dark",
    description: "Switch appearance to dark studio color palette",
    keywords: "display theme appearance dark night mode ui",
  },
  {
    id: "theme:system",
    code: "◐",
    title: "Theme: System",
    description: "Automatically follow your operating system light or dark appearance",
    keywords: "display theme appearance system auto os ui",
  },
  {
    id: "sidebar:toggle",
    code: "[",
    title: "Toggle sidebar rail",
    description: "Hide or show the left navigation sidebar for wider tables",
    keywords: "display sidebar rail hide show collapse expand wide table layout ui",
  },
];

const DEFAULT_ENTITIES = [{
  code: "",
  title: "Event history · All companies",
  description: "Show events for all companies in Overview",
  keywords: "filter data scope entity entities company companies all consolidated",
}];

const ENGINEERING = [
  ["parts", "Parts", "Inspect a project part or assembly"],
  ["parts?mode=3d", "3D", "Inspect CAD geometry and select bodies"],
  ["parts?mode=print", "Print", "Explore toolpaths in a sliced print"],
  ["parts?mode=fit", "Fit", "Measure clearance between two bodies"],
  ["materials", "Materials", "Plan a build and review stock and costs"],
  ["checks", "Checks", "Review project checks"],
  ["changes", "Changes", "Inspect design revisions"],
  ["guides", "Guides", "Read project documents"],
];

const ROUTE_LABELS = new Map([
  ...WORKBENCH_MODULES.map((m) => [m.route, m.title]),
  ...BOOKS_SECTIONS.map((b) => [b.route, b.title]),
]);

const OPERATIONS_CATEGORY_ORDER = [
  "Navigation · Operations",
  "Navigation · Books",
  "Navigation · Engineering",
  "Navigation · SAP shortcuts",
  "Data filters",
  "Test role presets",
  "Display",
  "Inspect · Parts",
];

const BOOKS_CATEGORY_ORDER = [
  "Navigation · Books",
  "Navigation · Engineering",
  "Display",
  "Operations (leaves Books)",
  "SAP shortcuts (leaves Books)",
];

const FEATURED_TCODES = new Set([
  "MD04",
  "ACDOCA",
  "CU50",
  "MM03",
  "MB51",
  "VA01",
  "CO11N",
  "JOULE",
]);

export function normalizeArea(area) {
  const name = String(area || "").trim().toLowerCase();
  return ["engineering", "books"].includes(name) ? name : "operations";
}

function categoryOrderForArea(area) {
  if (normalizeArea(area) === "engineering") {
    return ["Navigation · Engineering", "Display", "Navigation · Operations", "Navigation · Books", "Navigation · SAP shortcuts"];
  }
  return normalizeArea(area) === "books" ? BOOKS_CATEGORY_ORDER : OPERATIONS_CATEGORY_ORDER;
}

/**
 * Builds the area-aware searchable command catalog.
 * - In `"operations"` (default): includes all 12 Operations views, 5 Books sections, all SAP T-code deep links,
 *   Operations entity data filters, explicit test role presets, display preferences, and live workspace parts.
 * - In `"books"`: prioritizes the 5 Books sections and display preferences, labels every Operations view and
 *   route-based SAP deep link as leaving Books for Operations, and omits Operations entity filters, ERP parts,
 *   and persona test role actions.
 */
export function buildPaletteCatalog({ companies = [], parts = [], area = "operations" } = {}) {
  const activeArea = normalizeArea(area);
  const inBooks = activeArea === "books";
  const items = [];
  let order = 0;

  const inEngineering = activeArea === "engineering";
  for (const [key, title, description] of ENGINEERING) {
    const route = "engineering/" + key;
    const label = inEngineering ? "Engineering" : "Opens Engineering";
    items.push({
      id: "engineering:" + key, area: activeArea, targetArea: "engineering", route,
      leavesArea: !inEngineering, leavesBooks: inBooks, areaTransition: inEngineering ? "" : label,
      actionType: "navigate", actionLabel: label, category: "Navigation · Engineering",
      kind: "route", code: title, title, description, routeLabel: title, badge: label,
      badgeIsMono: false, secondaryMeta: "", metaLabel: "Engineering",
      keywords: "engineering project " + title + " " + description, _order: order++,
    });
  }
  // 1. Books sections (5 routes: books/review, books/money_out, books/money_in, books/banking, books/builds_close)
  for (const b of BOOKS_SECTIONS) {
    const leavesArea = !inBooks;
    items.push({
      id: `books:${b.route}`,
      area: activeArea,
      targetArea: "books",
      leavesArea,
      leavesBooks: false,
      areaTransition: leavesArea ? "Opens Books" : "",
      actionType: "navigate",
      actionLabel: leavesArea ? "Opens Books" : "Navigate",
      category: "Navigation · Books",
      kind: "route",
      code: b.code,
      badge: leavesArea ? "Opens Books" : "Books",
      badgeIsMono: false,
      secondaryMeta: `#${b.route}`,
      metaLabel: "Navigation · Books",
      title: b.title,
      description: b.description,
      route: b.route,
      routeLabel: b.title,
      keywords: `${b.keywords} ${b.route}`,
      _order: order++,
    });
  }

  // 2. Public Operations views (exact 12 labels in order)
  for (const m of WORKBENCH_MODULES) {
    const leavesBooks = inBooks;
    items.push({
      id: `module:${m.route}`,
      area: activeArea,
      targetArea: "operations",
      leavesArea: leavesBooks,
      leavesBooks,
      areaTransition: leavesBooks ? "Leaves Books → Operations" : "",
      actionType: "navigate",
      actionLabel: leavesBooks ? "Leaves Books → Operations" : "Navigate",
      category: leavesBooks ? "Operations (leaves Books)" : "Navigation · Operations",
      kind: "route",
      code: m.code,
      badge: leavesBooks ? "Leaves Books → Operations" : "Navigate",
      badgeIsMono: false,
      secondaryMeta: `#${m.route}`,
      metaLabel: `Operations · #${m.route}`,
      title: m.title,
      description: m.description,
      route: m.route,
      routeLabel: m.title,
      keywords: `${m.keywords} ${m.route} operations`,
      _order: order++,
    });
  }

  // 3. SAP T-code deep links (jargon preserved in secondary metadata & searchable keywords)
  for (const t of SAP_TCODES) {
    const isPartAction = t.action === "part360";
    // Inside Books, omit ERP parts / Part 360° drawer actions
    if ((inBooks || inEngineering) && isPartAction) continue;

    const targetLabel = t.route ? (ROUTE_LABELS.get(t.route) || t.route) : "Part 360°";
    const leavesBooks = inBooks;
    const secondary = t.route
      ? `${t.system} · ${targetLabel} · #${t.route}`
      : `${t.system} · Part 360°`;

    items.push({
      id: `tcode:${t.code}`,
      area: activeArea,
      targetArea: "operations",
      leavesArea: leavesBooks,
      leavesBooks,
      areaTransition: leavesBooks ? "Leaves Books → Operations" : "",
      actionType: isPartAction ? "inspect" : "navigate",
      actionLabel: leavesBooks
        ? "Leaves Books → Operations"
        : isPartAction
          ? "Inspect part"
          : "Navigate",
      category: leavesBooks
        ? "SAP shortcuts (leaves Books)"
        : isPartAction
          ? "Inspect · Parts"
          : "Navigation · SAP shortcuts",
      kind: isPartAction ? "part360" : "route",
      isSapTcode: true,
      system: t.system,
      code: t.code,
      badge: leavesBooks ? "Leaves Books → Operations" : `${t.system} · ${targetLabel}`,
      badgeIsMono: !leavesBooks,
      secondaryMeta: secondary,
      metaLabel: leavesBooks
        ? `SAP · ${t.system} · ${targetLabel}`
        : isPartAction
          ? "Inspect · SAP shortcut"
          : "Navigate · SAP shortcut",
      title: t.title,
      description: t.description,
      route: t.route || "",
      routeLabel: targetLabel,
      keywords: `${t.keywords || ""} ${t.system} ${targetLabel} ${t.route || ""} sap tcode`,
      _order: order++,
    });
  }

  // 4. Operations-only commands: Data filters (entities), Test role presets (personas), and ERP parts
  if (activeArea === "operations") {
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
      const detail = [name, ccy, origin].filter(Boolean).join(" · ");
      entityMap.set(code, {
        code,
        title: `Event history · ${code}`,
        description: `Show events for ${detail || code} in Overview`,
        keywords: `filter data scope entity company ${code} ${ccy} ${name} ${origin}`.toLowerCase(),
      });
    }
    for (const ent of entityMap.values()) {
      items.push({
        id: `entity:${ent.code || "ALL"}`,
        area: activeArea,
        targetArea: "operations",
        leavesArea: false,
        leavesBooks: false,
        areaTransition: "",
        actionType: "filter",
        actionLabel: "Data filter",
        category: "Data filters",
        kind: "entity",
        code: ent.code || "ALL",
        badge: "Data filter",
        badgeIsMono: false,
        secondaryMeta: ent.code ? `Scope ${ent.code}` : "All entities",
        metaLabel: "Filters event history",
        title: ent.title,
        description: ent.description,
        entityCode: ent.code,
        keywords: ent.keywords || "",
        _order: order++,
      });
    }

    for (const p of PERSONA_COMMANDS) {
      items.push({
        id: `persona:${p.id}`,
        area: activeArea,
        targetArea: "operations",
        leavesArea: false,
        leavesBooks: false,
        areaTransition: "",
        actionType: "test_role",
        actionLabel: "Test role preset",
        category: "Test role presets",
        kind: "persona",
        code: p.code,
        badge: "Test role preset",
        badgeIsMono: false,
        secondaryMeta: `Role preset · ${p.id}`,
        metaLabel: "Testing · Role preset",
        title: p.title,
        description: p.description,
        personaId: p.id,
        keywords: p.keywords || "",
        _order: order++,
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
        area: activeArea,
        targetArea: "operations",
        leavesArea: false,
        leavesBooks: false,
        areaTransition: "",
        actionType: "inspect",
        actionLabel: "Inspect part",
        category: "Inspect · Parts",
        kind: "part360",
        code: partId,
        badge: rev ? `Part 360° · ${rev}` : "Part 360°",
        badgeIsMono: false,
        secondaryMeta: [cat, rev].filter(Boolean).join(" · ") || "Part 360°",
        metaLabel: "Inspect · Part",
        title: desc || partId,
        description: [cat, rev, "Open live Part 360° inspector"].filter(Boolean).join(" · "),
        partId,
        keywords: `part material mm03 mara inspect ${partId} ${desc} ${cat}`.toLowerCase(),
        _order: order++,
      });
    }
  }

  // 5. Display preferences (available in both Books and Operations)
  for (const d of DISPLAY_COMMANDS) {
    items.push({
      id: `display:${d.id}`,
      area: activeArea,
      targetArea: null,
      leavesArea: false,
      leavesBooks: false,
      areaTransition: "",
      actionType: "display",
      actionLabel: "Display",
      category: "Display",
      kind: "display",
      code: d.code,
      badge: "Display",
      badgeIsMono: false,
      secondaryMeta: "Interface setting",
      metaLabel: "Interface setting",
      title: d.title,
      description: d.description,
      commandId: d.id,
      keywords: d.keywords || "",
      _order: order++,
    });
  }

  if (inEngineering) {
    for (const item of items) {
      if (item.targetArea !== "operations") continue;
      item.leavesArea = true;
      item.badge = item.areaTransition = item.actionLabel = "Opens Operations";
      item.badgeIsMono = false;
    }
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
  const secondaryMeta = String(item.secondaryMeta || "").toLowerCase();
  const category = String(item.category || "").toLowerCase();
  const actionLabel = String(item.actionLabel || "").toLowerCase();

  // Highest priority: exact T-code / part ID / entity code match
  if (code === q) return 1200;
  if (code && code.startsWith(q)) return 960 - Math.min(80, (code.length - q.length) * 4);

  // Exact public title or exact route match (supports multi-word titles like "Money out" or "Engineering changes")
  if (title === q) return 860;
  if (route && route === q) return 780;

  // Multi-token AND match (e.g., "density dense", "sap b1", "mx sales", "books banking", "test role")
  const tokens = q.split(/\s+/).filter(Boolean);
  const haystack = `${code} ${title} ${desc} ${route} ${badge} ${secondaryMeta} ${category} ${actionLabel} ${keywords}`;

  if (tokens.length > 1) {
    let total = 0;
    for (const tok of tokens) {
      if (code === tok) total += 320;
      else if (code.startsWith(tok)) total += 240;
      else if (route === tok) total += 220;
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

  if (title.startsWith(q)) return 760;
  if (code.includes(q)) return 680;
  if (title.includes(q)) return 620;
  if (route && route.includes(q)) return 560;
  if (keywords.includes(q)) return 480;
  if (desc.includes(q)) return 420;
  if (secondaryMeta.includes(q) || badge.includes(q) || category.includes(q)) return 360;

  // Fuzzy subsequence fallback on code first, then title, then combined
  const fzCode = fuzzySubsequenceScore(q, code);
  if (fzCode > 0) return 320 + fzCode;
  const fzTitle = fuzzySubsequenceScore(q, title);
  if (fzTitle > 0) return 220 + fzTitle;
  const fzAll = fuzzySubsequenceScore(q, `${code} ${title} ${keywords}`);
  return fzAll > 0 ? Math.floor(fzAll * 0.7) : 0;
}

function isDisallowedInBooks(item) {
  return item.kind === "entity" || item.kind === "persona" || item.kind === "part360";
}

/**
 * Filters and ranks palette items for a query.
 * With an empty query, returns a balanced curated overview ordered strictly in the active area's
 * category order so keyboard navigation matches visual order.
 */
export function searchPaletteItems(items, query = "", { limit = 48, area } = {}) {
  const activeArea = area != null
    ? normalizeArea(area)
    : normalizeArea(items[0]?.area || "operations");
  const inBooks = activeArea === "books";
  const categoryOrder = categoryOrderForArea(activeArea);
  const eligible = inBooks || activeArea === "engineering" ? items.filter((it) => !isDisallowedInBooks(it)) : items;

  const q = String(query || "").trim();
  if (!q) {
    const curated = [];
    for (const cat of categoryOrder) {
      let partCount = 0;
      for (const it of eligible) {
        if (it.category !== cat) continue;
        if (it.isSapTcode && !FEATURED_TCODES.has(it.code)) continue;
        if (it.category === "Inspect · Parts" && !it.isSapTcode) {
          if (partCount >= 6) continue;
          partCount++;
        }
        curated.push({ ...it, _score: 1 });
      }
    }
    return curated.slice(0, limit);
  }

  const scored = [];
  for (const item of eligible) {
    const baseScore = scorePaletteItem(item, q);
    if (baseScore > 0) {
      // Gently favor current-area matches on keyword/description ties without overriding exact codes/titles
      const areaBonus = item.targetArea === activeArea ? 40 : 0;
      scored.push({ ...item, _score: baseScore + areaBonus });
    }
  }

  scored.sort((a, b) => {
    if (b._score !== a._score) return b._score - a._score;
    const ca = categoryOrder.indexOf(a.category);
    const cb = categoryOrder.indexOf(b.category);
    const normA = ca === -1 ? categoryOrder.length : ca;
    const normB = cb === -1 ? categoryOrder.length : cb;
    if (normA !== normB) return normA - normB;
    if (typeof a._order === "number" && typeof b._order === "number" && a._order !== b._order) {
      return a._order - b._order;
    }
    return String(a.code || a.title).localeCompare(String(b.code || b.title));
  });

  return scored.slice(0, limit);
}

/**
 * Mounts the interactive browser Command Palette modal onto `#command-palette` & `#command-palette-backdrop`.
 */
export function createCommandPalette({
  getArea = () => "operations",
  access = null,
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

  function currentArea() {
    return normalizeArea(typeof getArea === "function" ? getArea() : getArea);
  }

  function syncInputCopy(area) {
    if (!input) return;
    if (area === "engineering") {
      input.placeholder = "Search Engineering, Operations, Books and display…";
      input.setAttribute("aria-label", "Search Engineering, Operations, Books and display");
    } else if (area === "books") {
      input.placeholder = "Search Books, Engineering, Operations views, SAP shortcuts, or display…";
      input.setAttribute(
        "aria-label",
        "Search Books, Engineering, Operations views, SAP shortcuts, and display settings",
      );
    } else {
      input.placeholder = "Search Operations, Engineering, Books, SAP shortcuts (MD04, ACDOCA), filters, test roles, or parts…";
      input.setAttribute(
        "aria-label",
        "Search Operations, Engineering, Books sections, SAP shortcuts, data filters, test role presets, display settings, and parts",
      );
    }
  }

  async function ensurePartsLoaded() {
    if (currentArea() !== "operations") return;
    if (partsLoaded || partsFetching || typeof fetchParts !== "function") return;
    partsFetching = true;
    try {
      const raw = await fetchParts();
      const list = Array.isArray(raw) ? raw : (raw?.parts || raw?.items || []);
      if (Array.isArray(list)) {
        cachedParts = list;
        partsLoaded = true;
        if (isOpen && currentArea() === "operations") renderList(input?.value || "");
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
    const area = currentArea();
    const inBooks = area === "books";
    syncInputCopy(area);

    const catalog = buildPaletteCatalog({
      companies: inBooks ? [] : getCompanies(),
      parts: inBooks ? [] : cachedParts,
      area,
    });
    const allowed = !access ? catalog : catalog.filter(item =>
      item.kind !== "persona" && (!item.targetArea || item.targetArea === "engineering" || access[item.targetArea])
    );
    visibleItems = searchPaletteItems(allowed, query, { limit: 48, area });
    if (activeIndex >= visibleItems.length) activeIndex = 0;
    if (activeIndex < 0) activeIndex = 0;

    if (countEl) {
      if (String(query || "").trim()) {
        countEl.textContent = `${visibleItems.length} match${visibleItems.length === 1 ? "" : "es"}`;
      } else if (area === "engineering") {
        countEl.textContent = `Engineering · ${allowed.length} commands`;
      } else if (inBooks) {
        countEl.textContent = `Books · ${BOOKS_SECTIONS.length} sections · ${allowed.length} commands`;
      } else {
        countEl.textContent = `Operations · ${WORKBENCH_MODULES.length} views · ${allowed.length} commands`;
      }
    }

    if (!visibleItems.length) {
      listEl.innerHTML = inBooks
        ? `
          <div class="palette-empty">
            <strong>No matching Books section, Operations view, or display setting</strong>
            <div class="muted">Try <code>Review</code>, <code>Money out</code>, <code>Money in</code>, <code>Banking</code>, <code>Builds &amp; close</code>, <code>Planning</code>, <code>MD04</code>, or <code>dark</code>.</div>
          </div>
        `
        : `
          <div class="palette-empty">
            <strong>No matching view, shortcut, filter, test role, or part</strong>
            <div class="muted">Try <code>Planning</code>, <code>Journal</code>, <code>Books</code>, <code>MD04</code>, <code>ACDOCA</code>, <code>US01</code>, <code>CFO</code>, or <code>dense</code>.</div>
          </div>
        `;
      return;
    }

    const q = String(query || "").trim();
    const categoryOrder = categoryOrderForArea(area);
    if (!q) {
      let html = "";
      let flatIdx = 0;
      for (const cat of categoryOrder) {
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
    const codeTone = item.isSapTcode
      ? "palette-code-sap"
      : item.targetArea === "books" || item.kind === "part360"
        ? "palette-code-part"
        : item.kind === "display" || item.kind === "entity" || item.kind === "persona"
          ? "palette-code-ux"
          : "";
    const tagClass = item.badgeIsMono ? "palette-tag mono" : "palette-tag";
    const metaLabel = item.metaLabel || item.category;

    return `
      <button
        type="button"
        class="palette-item${isSelected ? " active" : ""}"
        role="option"
        aria-selected="${isSelected ? "true" : "false"}"
        data-palette-idx="${idx}"
        data-kind="${esc(item.kind || "")}"
        data-action-type="${esc(item.actionType || "")}"
        data-target-area="${esc(item.targetArea || "")}"
        data-leaves-books="${item.leavesBooks ? "true" : "false"}"
      >
        <span class="palette-code mono ${codeTone}">${esc(item.code)}</span>
        <span class="palette-item-main">
          <span class="palette-item-title">${esc(item.title)}</span>
          <span class="palette-item-desc">${esc(item.description)}</span>
        </span>
        <span class="palette-item-meta">
          ${item.badge ? `<span class="${tagClass}">${esc(item.badge)}</span>` : ""}
          <span class="palette-cat">${esc(metaLabel)}</span>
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
      if (typeof requestAnimationFrame === "function") {
        requestAnimationFrame(() => {
          input.focus?.();
          input.select?.();
        });
      }
    } else {
      renderList("");
    }
    if (currentArea() === "operations") {
      ensurePartsLoaded();
    }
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
    getArea: currentArea,
    refresh() {
      if (isOpen) renderList(input?.value || "");
    },
    refreshParts() {
      partsLoaded = false;
      return currentArea() === "operations" ? ensurePartsLoaded() : Promise.resolve();
    },
  };
}
