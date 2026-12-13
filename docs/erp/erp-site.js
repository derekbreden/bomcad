import { screens, workflows } from "../erp-workflows.js?v=6";

const examples = [
  ...screens.map(({ id, name, code, aliases }) => ({
    title: name,
    sap: code,
    type: "Screen",
    keywords: aliases || [],
    link: "?screen=" + id + "#erp-workflows",
  })),
  ...workflows.flatMap((flow) =>
    flow.stages.map(({ sap, b1, task, outcome, label }) => ({
      title: task,
      sap,
      type: b1 ? "B1 · " + b1 : "Record",
      keywords: [flow.name, outcome, label],
      link: "?sap=" + encodeURIComponent(sap.split(" ")[0]) + "#erp-records",
    }))
  ),
];

const finder = document.getElementById("sample-search");
const results = document.getElementById("sample-results");
const browse = document.getElementById("sample-all");
const count = document.getElementById("sample-count");
function filterExamples() {
  if (!finder || !results || !browse || !count) return;
  const terms = finder.value.toLowerCase().trim().split(/\s+/);
  const expanded = browse.getAttribute("aria-expanded") === "true";
  const searching = Boolean(terms[0]);
  browse.hidden = searching;
  results.hidden = !expanded && !searching;
  if (results.hidden) {
    count.textContent = "";
    return;
  }
  const matches = examples.filter((row) => {
    const text = [row.title, row.sap, row.type, ...(row.keywords || [])].join(" ").toLowerCase();
    return terms.every((term) => text.includes(term));
  });
  results.innerHTML = matches
    .map(
      ({ link, title, type, sap }) =>
        `<li><a href="${link}"><b>${title}</b><span>${sap}<small>${type}</small></span><span aria-hidden="true">→</span></a></li>`
    )
    .join("");
  count.textContent = matches.length
    ? matches.length + (matches.length === 1 ? " result" : " results")
    : "No matches. Try MIGO, MD04, Books or sales.";
}
if (browse && finder) {
  browse.addEventListener("click", () => {
    const expand = browse.getAttribute("aria-expanded") !== "true";
    browse.setAttribute("aria-expanded", expand);
    browse.textContent = expand ? "Hide results" : "Browse all";
    filterExamples();
  });
  finder.addEventListener("input", filterExamples);
  filterExamples();
}

// bomcad.com/erp — Interactive Unified Platform Controller
// Zero external dependencies; pure vanilla ES module.

const THEME_STORAGE_KEY = "bomcad-erp-site-theme";

/* --------------------------------------------------------------------------
 * Complete Verified Bomcad Studio Catalog (../images/erp/*.webp)
 * -------------------------------------------------------------------------- */
const GALLERY = [
  // Front-Line Live Captures (Toast-Free, 1440×900 Desktop & 390×844 Phone)
  {
    id: "fl-books-checkbook",
    src: "../images/erp/fl-books-checkbook.webp",
    w: 1440,
    h: 900,
    title: "Books · Checkbook & Bank Register ($56,569.10 Running Balance)",
    caption: "Calm Books-focused workspace for Cedar Ridge Orchard & Cider Mill LLC showing 1100 Farm Checking ($56,569.10 running balance), + Write Check, + Record Deposit, + Transfer, and Upload OFX / QBO / CSV.",
    tcodes: ["Checkbook", "OFX / QBO / CSV", "Open SQLite"],
  },
  {
    id: "fl-books-coa",
    src: "../images/erp/fl-books-coa.webp",
    w: 1440,
    h: 900,
    title: "Books · Chart of Accounts (69) with Schedule F Tax Lines & View Register",
    caption: "All 69 accounts with live balances ($56,569.10 Farm Checking, $9,820.00 AR, $145,000.00 Machinery), Schedule F tax line mappings, instant category filters, + Add Account, and 1-click View Register into the General Ledger.",
    tcodes: ["Chart of Accounts", "Schedule F", "View Register"],
  },
  {
    id: "fl-books-pnl",
    src: "../images/erp/fl-books-pnl.webp",
    w: 1440,
    h: 900,
    title: "Books · Cash-Basis Profit & Loss ($13,769.10 Net Income) & CPA .zip",
    caption: "Decluttered Cash vs. Accrual Profit & Loss ($17,374.38 total revenue, $3,605.28 operating expenses, $13,769.10 net cash income) with local Backup (.tar.gz) and 1-click Download CPA .zip.",
    tcodes: ["Cash & Accrual", "Backup .tar.gz", "CPA .zip"],
  },
  {
    id: "fl-phone-390px",
    src: "../images/erp/fl-phone-390px.webp",
    w: 390,
    h: 844,
    title: "390px Phone · Checkbook & Bank Register (0px Overflow)",
    caption: "Mobile Checkbook & Bank for 1100 Business Checking ($26,400.00 balance) with Upload OFX / QBO / CSV, + Write Check, + Record Deposit, + Transfer, search, and zero horizontal overflow.",
    tcodes: ["390×844", "Checkbook", "0px Overflow"],
  },
  {
    id: "fl-sales-orders-top",
    src: "../images/erp/fl-sales-orders-top.webp",
    w: 1440,
    h: 900,
    title: "Sales · Sales Orders & Quotes ($26,730.00 Open Order Backlog)",
    caption: "Manage customer orders, requested ship dates, 1-click Ship and Edit controls, Order Detail with plain-English Sales and Operations blocker banners, and live Order Summary in the Properties Inspector.",
    tcodes: ["Sales Orders", "1-Click Ship", "Blockers"],
  },
  {
    id: "fl-sales-orders",
    src: "../images/erp/fl-sales-orders.webp",
    w: 1440,
    h: 900,
    title: "Sales · Order Detail, Stock Blockers & Internal Escalation Notes",
    caption: "Two-line customer order SO-2026-1002 ($9,030.00) with plain-English department blocker banners, cross-plant stock hints, Partners & Addresses credit limits ($250,000.00), and internal Operations escalation notes.",
    tcodes: ["Multi-Line Order", "Stock Checks", "Escalations"],
  },
  {
    id: "fl-sales-configurator",
    src: "../images/erp/fl-sales-configurator.webp",
    w: 1440,
    h: 900,
    title: "Sales · 3D Variant Configurator ($4,490.00 · 34.6% Margin · Fit Passed)",
    caption: "Interactive 3D product configurator verifying all 6 geometry fit checks live (VT-MCR-NONE-COMPACT-400-IEC80-4-20-230V), displaying $4,490.00 unit price and 34.6% gross margin, with 1-click Create Order from Configuration.",
    tcodes: ["3D Configurator", "6/6 Fit Passed", "34.6% Margin"],
  },
  {
    id: "fl-bom-stock-shelf",
    src: "../images/erp/fl-bom-stock-shelf.webp",
    w: 1440,
    h: 900,
    title: "BOM & Stock · Plain-English Parts & Stock on Shelf",
    caption: "Clean 6-column Parts & Stock table (Part & SKU, On Hand, On Order, Reorder, Status, Receive/Adjust/Order) with live Stock Summary ($2,007.50 shelf value) in the right-side Properties Inspector.",
    tcodes: ["Stock on Shelf", "Reorder Points", "Receive / Order"],
  },
  {
    id: "fl-ops-purchasing",
    src: "../images/erp/fl-ops-purchasing.webp",
    w: 1440,
    h: 900,
    title: "Operations · Purchasing & Purchase Orders",
    caption: "Order stock parts, shop supplies, or outside services from suppliers with promise dates, open PO spend ($1,920.00), 1-click Receive, Reschedule, Cancel actions, and Purchase Requisitions.",
    tcodes: ["Purchase Orders", "Receiving", "Requisitions"],
  },
  {
    id: "fl-ops-workorders",
    src: "../images/erp/fl-ops-workorders.webp",
    w: 1440,
    h: 900,
    title: "Operations · Work Orders, Shop Clocking & Quoted-vs-Actual Costing",
    caption: "Run WO-MH-3001 due 2026-12-19 with Setup/Run clocking, Unattended Spindle, Clock In, Complete Op, Scrap + Remake, Kit, Edit Components, Complete, and live Quoted-vs-Actual Job Costing.",
    tcodes: ["Work Orders", "Setup / Run", "Job Costing"],
  },
  {
    id: "fl-cad-3d-stage",
    src: "../images/erp/fl-cad-3d-stage.webp",
    w: 1440,
    h: 900,
    title: "CAD · Parts & 3D Studio Stage (WebGL2 + Dual in/mm Inspector)",
    caption: "Inspect pump-mount.mesh (6 solids, 10,400 tris) with Select, Pick Face/Edge, X-Ray, Frame, dual in + mm bounds, and SHA-256 always legible in the right-side Properties Inspector.",
    tcodes: ["WebGL2 3D", "Dual in + mm", "6 Solids"],
  },
  {
    id: "fl-cad-print-cost",
    src: "../images/erp/fl-cad-print-cost.webp",
    w: 1440,
    h: 900,
    title: "CAD · CNC G-Code Analysis, STEP DFM & 3D Print Costing",
    caption: "Analyze Haas/Fanuc .nc NC toolpaths against your CAD SHA-256, run STEP Part DFM, or switch to the Additive / 3D Print (FFF) tab right alongside measured in + mm bounds.",
    tcodes: ["CNC & G-Code", "STEP DFM", "3D Print FFF"],
  },
  {
    id: "fl-enterprise-cm25",
    src: "../images/erp/fl-enterprise-cm25.webp",
    w: 1440,
    h: 900,
    title: "Enterprise · Dense + Dark Finite-Capacity CM25 Dispatch Board",
    caption: "Midwest Hydraulic Controls Planning (MD04 / MD07 / CM25 APS) in Dense Dark mode showing Rush Expedite, Scheduled Job, and Persistent PM Breakdown lanes across WC-ASM-01 and WC-CNC-5X.",
    tcodes: ["CM25", "MD04 / MD07", "Dense · Dark", "PM Outage"],
  },

  // Rebuilt Bomcad Studio Live Captures (v2)
  {
    id: "v2-start-workspace",
    src: "../images/erp/v2-start-workspace.webp",
    w: 1440,
    h: 900,
    title: "Start Your Workspace — 5 Live SQLite Samples in 1 Click",
    caption: "Each company lives in its own open workspace.sqlite file on your computer. Create a clean-slate business with QuickBooks/Bank CSV or 3D CAD import, or click any of 5 persisted live samples.",
    tcodes: ["workspace.sqlite", "5 Live Samples", "Zero Lock-In"],
  },
  {
    id: "v2-welcome-auth",
    src: "../images/erp/v2-welcome-auth.webp",
    w: 1440,
    h: 900,
    title: "Minute-0 Local Owner Account Setup",
    caption: "Clean local owner onboarding after running bomcad serve — your data stays on your own computer in open SQLite files, exportable anytime with Comfortable/Dense and Light/Dark controls.",
    tcodes: ["Local-First", "Open SQLite", "Zero Lock-In"],
  },
  {
    id: "v2-eng-3d-stage",
    src: "../images/erp/v2-eng-3d-stage.webp",
    w: 1440,
    h: 900,
    title: "Engineering · Parts & 3D Studio Stage (WebGL2 + Dual in/mm Inspector)",
    caption: "Interactive WebGL2 3D stage (pump-mount.mesh, 6 solids, 10,400 tris) under the Company → Area → Destinations hierarchy, paired with the always-on right-side Properties Inspector showing dual inch/mm bounds and SHA-256.",
    tcodes: ["WebGL2 3D", "Dual in + mm", "Inspector", "6 Solids"],
  },
  {
    id: "v2-eng-print-costing",
    src: "../images/erp/v2-eng-print-costing.webp",
    w: 1440,
    h: 900,
    title: "Engineering · Exact ASA 3D Print Costing ($1.66 + $5.01 = $6.67) & CNC Quotes",
    caption: "Calculate weatherproof ASA, PETG, PLA, and PA12-CF print runs (52.0 g, 2h 0m/unit, 253 layers, $1.66 material + $5.01 machine = $6.67/unit) or CNC milling/turning toolpaths directly from uploaded 3D files.",
    tcodes: ["ASA $6.67", "253 Layers", "CNC + 3D Print"],
  },
  {
    id: "v2-books-orchard",
    src: "../images/erp/v2-books-orchard.webp",
    w: 1440,
    h: 900,
    title: "Books · Cash-Basis Farm P&L, Schedule F & 1-Click CPA .zip",
    caption: "Cedar Ridge Orchard & Cider Mill LLC showing live Cash-Basis Profit & Loss ($12,800 crop sales, $3,450 seeds & plants, $9,350 net income), Accrual toggle, Schedule F tax pack, Equipment & Loans, and 1-click CPA .zip export.",
    tcodes: ["Cash & Accrual", "Schedule F", "CPA .zip", "Open SQLite"],
  },
  {
    id: "v2-books-service-batch",
    src: "../images/erp/v2-books-service-batch.webp",
    w: 1440,
    h: 900,
    title: "Books · Local Service Friday Batch Billing & Clean 6-Column Invoices",
    caption: "Sparkline Exterior Services LLC Money In batching 4 completed field visits into customer invoices in 1 click ($720.00), with GL 1200 AR, 2400 Deposits, Offline Field Visits, and Service CRM.",
    tcodes: ["Batch Billing", "GL 1200 AR", "2400 Deposits"],
  },
  {
    id: "v2-ops-cnc-quality",
    src: "../images/erp/v2-ops-cnc-quality.webp",
    w: 1440,
    h: 900,
    title: "Operations · CNC Quality, ISO 17025 Calibrated Gauges & Honest CoCs",
    caption: "Redstone Precision CNC Quality & Certs keeping Certificates of Conformance and AS9102 FAI packets locked until calibrated ISO 17025 gauges, Final FAT ballooned plans, and physical measurements are logged.",
    tcodes: ["ISO 17025", "AS9102 FAI", "Gated CoC"],
  },
  {
    id: "v2-ops-dense-dark-cm25",
    src: "../images/erp/v2-ops-dense-dark-cm25.webp",
    w: 1440,
    h: 900,
    title: "Operations · Dense + Dark Finite-Capacity CM25 Dispatch Board",
    caption: "Midwest Hydraulic Controls Planning (MD04 / MD07 / CM25) in Dense Dark mode showing WC-ASM-01 at 100% bottleneck with clean non-overlapping Job and persistent PM Breakdown swimlanes.",
    tcodes: ["CM25", "MD04 / MD07", "Dense · Dark", "PM Outage"],
  },
  {
    id: "v2-ops-approvals",
    src: "../images/erp/v2-ops-approvals.webp",
    w: 1440,
    h: 900,
    title: "Operations · Human-Gated Approvals Inbox & Automated Verification",
    caption: "Drafts staged by your AI agents and automated shortage, 3-way invoice, and SAP shadow checks wait here with 2/2 verification checks (e.g. PROP-PO-PCBA-01 for $1,425.00) until you click Approve or Reject.",
    tcodes: ["Approvals", "62 MCP Tools", "2/2 Verified"],
  },
  {
    id: "v2-connect-agent",
    src: "../images/erp/v2-connect-agent.webp",
    w: 1440,
    h: 900,
    title: "Connect Your AI Agent — Screenshot + Inspector or 62-Tool MCP",
    caption: "Zero in-app AI chat drawers or pasted LLM keys. Use Option 1 Screenshot + Properties Inspector, or Option 2 1-click draft-only token (bca_...) with setup commands for Claude Code, Codex, Antigravity, and OpenCode.",
    tcodes: ["62 MCP Tools", "Draft-Only bca_...", "4 Harnesses"],
  },
  {
    id: "v2-phone-390px",
    src: "../images/erp/v2-phone-390px.webp",
    w: 390,
    h: 844,
    title: "390px Phone · Field Service Billing & Zero Horizontal Overflow",
    caption: "Full Money In, Friday Batch Billing ($720.00 in 1 tap), estimates, deposits, and customer invoices laid out cleanly on a 390px mobile screen with zero horizontal overflow.",
    tcodes: ["390×844", "Field View", "Zero Overflow"],
  },
  {
    id: "v2-phone-drawer-390px",
    src: "../images/erp/v2-phone-drawer-390px.webp",
    w: 390,
    h: 844,
    title: "390px Phone · Mobile Drawer (Company, Area, Search, Agents, Theme & Density)",
    caption: "Slide-out mobile drawer giving field operators one-tap access to Company switching, Engineering/Operations/Books areas, ⌘K Search, Agents, Light/Dark, and Comfy/Dense modes.",
    tcodes: ["390×844", "Company → Area", "Agents", "Theme/Density"],
  },

  // Operations Overview 2x2 Studio
  {
    id: "overview-light-comfortable",
    src: "../images/erp/overview-light-comfortable.webp",
    w: 1440,
    h: 900,
    title: "Operations Overview · Comfortable · Light",
    caption: "Consolidated 3-plant summary ($647,855.50 USD revenue, 3/3 reconciled inventory, 17/17 statutory checks, 650 recorded events) with the unified 12-destination Operations sidebar.",
    tcodes: ["T001", "T001W", "CXCD", "MATDOC", "⌘K"],
  },
  {
    id: "overview-light-dense",
    src: "../images/erp/overview-light-dense.webp",
    w: 1440,
    h: 900,
    title: "Operations Overview · Dense · Light",
    caption: "High-density layout compacting KPIs and plant reconciliation rows to surface the live append-only Event History table directly in one viewport.",
    tcodes: ["T001", "CDHDR", "ACDOCA", "MATDOC"],
  },
  {
    id: "overview-dark-comfortable",
    src: "../images/erp/overview-dark-comfortable.webp",
    w: 1440,
    h: 900,
    title: "Operations Overview · Comfortable · Dark",
    caption: "Low-glare dark mode across all Operations views keeping tabular financial figures and plant health crisp on engineering monitors.",
    tcodes: ["T001", "T001W", "CXCD", "Dark"],
  },
  {
    id: "overview-dark-dense",
    src: "../images/erp/overview-dark-dense.webp",
    w: 1440,
    h: 900,
    title: "Operations Overview · Dense · Dark",
    caption: "Compact dark view surfacing 3-plant KPIs, US/DE S/4HANA + MX Business One inventory reconciliation, and the append-only Event History feed simultaneously.",
    tcodes: ["T001", "CDHDR", "MATDOC", "ACDOCA"],
  },

  // Operations Core Destinations + Palette + Part 360
  {
    id: "ops-ledger",
    src: "../images/erp/ops-ledger.webp",
    w: 1440,
    h: 900,
    title: "Inventory (MATDOC) & 0.00 Subledger-to-GL Proof",
    caption: "29 live MATDOC stock positions across Unrestricted and Project Q-Stock (1330), reconciled to exact 0.00 variance against GL across DE01, MX01, and US01.",
    tcodes: ["MATDOC", "MB51", "MIGO 101", "ME21N", "MIRO"],
  },
  {
    id: "ops-part360-drawer",
    src: "../images/erp/ops-part360-drawer.webp",
    w: 1440,
    h: 900,
    title: "Material Master Part 360° Drawer (MM03 · CS03 · CS15 · CK11N · MD04)",
    caption: "Click any part ID anywhere in Operations to inspect live CK11N standard cost rollup, MATDOC stock pools, FIFO layers, BOM/where-used, and SAP health.",
    tcodes: ["MM03", "CS03", "CS15", "CK11N", "MD04"],
  },
  {
    id: "ops-palette",
    src: "../images/erp/ops-palette.webp",
    w: 1440,
    h: 900,
    title: "⌘K Command Palette (Operations, Engineering, Books & SAP Shortcuts)",
    caption: "Jump across Operations, Engineering, Books, 68 SAP T-code shortcuts, density toggle, and sidebar controls without touching the mouse.",
    tcodes: ["⌘K", "MD04", "CU50", "MIRO", "OB52"],
  },
  {
    id: "ops-mrp",
    src: "../images/erp/ops-mrp.webp",
    w: 1440,
    h: 900,
    title: "Planning — Time-Phased MRP (MD04), What-If & APS Loads",
    caption: "12 planned SKUs, 10 planned orders, non-mutating what-if branching for rush orders or supplier spikes, and 7 finite-capacity APS work centers.",
    tcodes: ["MD01N", "MD04", "MD09", "CM25", "MS01"],
  },
  {
    id: "ops-finance",
    src: "../images/erp/ops-finance.webp",
    w: 1440,
    h: 900,
    title: "Journal — Universal Journal (ACDOCA) & IAS 21 Consolidation",
    caption: "$647,855.50 USD group revenue, $5,132,108.43 consolidated assets balanced to 0.00, DE01/MX01/US01 FX translation with CTA (3200), and 9 automatic intercompany eliminations.",
    tcodes: ["ACDOCA", "CXCD", "FB03", "OB52", "FAGL_FCV"],
  },
  {
    id: "ops-compliance",
    src: "../images/erp/ops-compliance.webp",
    w: 1440,
    h: 900,
    title: "Compliance — 7-Country Statutory Checks (17/17) & Pure-Rust PDFs",
    caption: "100.0% offline validation across US, DE, MX, FR, IT, BR, and IN paired with 6 zero-external-binary PDF 1.7 & ISO 19005-3 Hybrid Factur-X PDF/A-3b documents.",
    tcodes: ["EDOC_COCKPIT", "J1BNFE", "NACE", "PDF/A-3b"],
  },
  {
    id: "ops-sap-atp",
    src: "../images/erp/ops-sap-atp.webp",
    w: 1440,
    h: 900,
    title: "Sales & Availability — Dual-SAP S/4HANA + Business One Audit & Global ATP",
    caption: "Federates DE01 (S/4), US01 (S/4), and MX01 (SAP B1) read-only into one graph: detects 26 discrepancies and computes cross-plant MIGO 641/101 STO rescues for MX-01.",
    tcodes: ["LTMC", "B1if", "CO09", "MIGO 641", "OData v4"],
  },
  {
    id: "ops-wms-pm",
    src: "../images/erp/ops-wms-pm.webp",
    w: 1440,
    h: 900,
    title: "Warehouse — Zone & Bin Occupancy Heatmap + Plant Maintenance",
    caption: "14 physical bins across 7 zones, 2 pick waves, 2 GS1 SSCC-18 Handling Units verified 100% against MATDOC, and Plant Maintenance equipment meters.",
    tcodes: ["/SCWM/PRDI", "LT01", "HU02", "IE01", "IW31"],
  },
  {
    id: "ops-configurator",
    src: "../images/erp/ops-configurator.webp",
    w: 1440,
    h: 900,
    title: "Configurator — 3D Variant Solver Verified with Live bomcad-fit (+2.42 mm)",
    caption: "Builds live watertight parametric .mesh geometry, runs all 6 bomcad-fit clearance checks (+2.42 mm tightest gap, 0 clashes), and blocks interfering configurations before quoting.",
    tcodes: ["CU41", "CU50", "AVC", "VA21", "bomcad-fit"],
  },
  {
    id: "ops-eto-ecm",
    src: "../images/erp/ops-eto-ecm.webp",
    w: 1440,
    h: 900,
    title: "Engineering Changes — ETO WBS / EVM & 3D ECO Blast Radius",
    caption: "Tracks Port of Tacoma crane electrification ($365,000 BAC, CPI 1.405, SPI 1.000, 6 WBS elements) alongside volumetric 3D ECO blast radius and stock/PO/WIP exposure.",
    tcodes: ["CJ20N", "CNE5", "CC01", "AENR", "bomcad-compare"],
  },
  {
    id: "ops-mes",
    src: "../images/erp/ops-mes.webp",
    w: 1440,
    h: 900,
    title: "Shop Floor — Live 3D MES Station Kiosk (STN-US-ASSY-01)",
    caption: "Glove-safe ≥48px Start/Pause/Resume/Complete targets paired with live 3D <bomcad-viewer> (Frame control), green clearances (+2.42 mm, +20.00 mm), and QR Traveler PDF.",
    tcodes: ["SAP DM", "CO11N", "CO27", "QA32"],
  },
  {
    id: "ops-field",
    src: "../images/erp/ops-field.webp",
    w: 1440,
    h: 900,
    title: "Field Service — 20-Year As-Built 3D Digital Twin & Pick-to-Spare",
    caption: "Select slip_ring_housing on 2014 crane reel VT-MCR-2014-0042 → walks 3-hop ECO chain (VT-BRUSH-V1 → V4) + 1 adapter kit → emits a $2,024.00 quote.",
    tcodes: ["IE01", "IB51", "IW51", "OINS"],
  },

  // Books Area (Owner-Facing Company Books)
  {
    id: "books-review-light",
    src: "../images/erp/books-review-light.webp",
    w: 1440,
    h: 900,
    title: "Books · Review (Light) — Balanced Statements & Cash",
    caption: "Owner-facing P&L and balance sheet built on the same balanced double-entry journal: $1,330.00 reconciled bank cash, $100.00 inventory, $600.00 revenue, $382.00 net income.",
    tcodes: ["Books", "P&L", "Balance Sheet", "Reconciled"],
  },
  {
    id: "books-review-dark",
    src: "../images/erp/books-review-dark.webp",
    w: 1440,
    h: 900,
    title: "Books · Review (Dark) — Balanced Statements in Dark Mode",
    caption: "Dark-mode owner review across Books with calibrated contrast and exact-cent balance sheet verification.",
    tcodes: ["Books", "Dark", "Ledger Balanced"],
  },
  {
    id: "books-banking",
    src: "../images/erp/books-banking.webp",
    w: 1440,
    h: 900,
    title: "Books · Banking & Statement Reconciliation",
    caption: "Match bank statements, clearing accounts, and cash activity against book balances with transparent reconciliation checks.",
    tcodes: ["Books", "Banking", "Reconciliation"],
  },
  {
    id: "books-builds-close",
    src: "../images/erp/books-builds-close.webp",
    w: 1440,
    h: 900,
    title: "Books · Builds & Close",
    caption: "Record hardware builds, track inventory on hand, compare supplier quotes, and review gross profit per build before closing the period.",
    tcodes: ["Books", "Builds", "COGS", "Close"],
  },

  // Engineering & Mobile Captures
  {
    id: "eng-parts-3d",
    src: "../images/erp/eng-parts-3d.webp",
    w: 1440,
    h: 900,
    title: "Engineering · Parts 3D (Pump Mount Assembly)",
    caption: "Interactive 3D assembly stage with Frame camera control, component breakdown, and linked materials.",
    tcodes: ["Engineering", "3D", "Frame", "PM-0001"],
  },
  {
    id: "eng-parts-fit",
    src: "../images/erp/eng-parts-fit.webp",
    w: 1440,
    h: 900,
    title: "Engineering · Parts Fit (Bracket PM-0003 · 0.20 mm Clearance)",
    caption: "Switch between 3D, Print, and Fit on the same selected part with Frame viewer control, Declared fit preset selector, and 0.20 mm clearance readout.",
    tcodes: ["Engineering", "Fit", "0.20 mm", "PM-0003"],
  },
  {
    id: "eng-materials-qty2",
    src: "../images/erp/eng-materials-qty2.webp",
    w: 1440,
    h: 900,
    title: "Engineering · Priced Materials (2 Builds · $105.23)",
    caption: "Roll up make/buy quantities, vendor lead times, unit prices, and stock coverage across build quantities ($52.62 for 1 build; $105.23 for 2 builds).",
    tcodes: ["Engineering", "Materials", "BOM", "PM-0001"],
  },
  {
    id: "phone-eng-fit",
    src: "../images/erp/phone-eng-fit.webp",
    w: 780,
    h: 1688,
    title: "390px Phone · Engineering Fit (0.20 mm Clearance Above the Fold)",
    caption: "Part title, [3D | Print | Fit], 3D stage with Frame control, and the 0.20 mm clearance verdict all render above the fold with zero horizontal overflow.",
    tcodes: ["390×844", "Fit", "0.20 mm", "Zero Overflow"],
  },
  {
    id: "phone-ops-mes",
    src: "../images/erp/phone-ops-mes.webp",
    w: 780,
    h: 1688,
    title: "390px Phone · Operations 3D Shop-Floor Kiosk",
    caption: "Touch-first station queue, QR Shop-Floor Traveler PDF action, and interactive 3D <bomcad-viewer> (Frame control) on a 390px phone screen.",
    tcodes: ["390×844", "Shop Floor", "3D MES"],
  },
  {
    id: "phone-books-review",
    src: "../images/erp/phone-books-review.webp",
    w: 780,
    h: 1688,
    title: "390px Phone · Company Books Review",
    caption: "Inspect cash, inventory value, sales revenue, net income, and accrual income statement from a mobile browser or native iOS client.",
    tcodes: ["390×844", "Books", "Mobile"],
  },

  // Paired Remote PWA (End-to-End Encrypted)
  {
    id: "remote-desktop-3d",
    src: "../images/erp/remote-desktop-3d.webp",
    w: 1280,
    h: 800,
    title: "Paired Remote PWA · Engineering 3D (Connected · Studio Mac)",
    caption: "End-to-end encrypted (P-256 + AES-256-GCM) browser client paired to a live Mac session with Frame camera button and per-device grants.",
    tcodes: ["Paired Remote", "E2EE", "Frame"],
  },
  {
    id: "remote-desktop-fit",
    src: "../images/erp/remote-desktop-fit.webp",
    w: 1280,
    h: 800,
    title: "Paired Remote PWA · Fit Clearance View (0.2 mm · 0 mm³ · 100 mm)",
    caption: "Inspect declared clearances, Seated/Apart/Heatmap views, pull travel, and jump straight to Open on Mac.",
    tcodes: ["Paired Remote", "Fit", "0.20 mm"],
  },
  {
    id: "remote-phone-fit",
    src: "../images/erp/remote-phone-fit.webp",
    w: 780,
    h: 1688,
    title: "Paired Remote PWA (Phone) · Fit Clearance",
    caption: "Install bomcad.com/remote to a phone Home Screen to review parts, checks, clearances, and guides directly from your Mac without cloud file storage.",
    tcodes: ["Remote PWA", "390×844", "Fit"],
  },

  // Native Mac Unified 3-Area Window (Bomcad.app)
  {
    id: "mac-engineering-light",
    src: "../images/erp/mac-engineering-light.webp",
    w: 1600,
    h: 1000,
    title: "Native Mac (Bomcad.app) · Engineering (Light)",
    caption: "Native SwiftUI + Metal stage with the unified Area switcher (Engineering | Operations | Books), parts catalog, and [3D | Print | Fit] inspection.",
    tcodes: ["Bomcad.app", "SwiftUI", "Metal", "Engineering"],
  },
  {
    id: "mac-engineering-dark",
    src: "../images/erp/mac-engineering-dark.webp",
    w: 1600,
    h: 1000,
    title: "Native Mac (Bomcad.app) · Engineering (Dark)",
    caption: "Dark-mode Metal 3D assembly viewport on Apple silicon with parts catalog, documents, containment tree, and encrypted remote pairing.",
    tcodes: ["Bomcad.app", "Dark", "Metal", "Engineering"],
  },
  {
    id: "mac-operations-dark",
    src: "../images/erp/mac-operations-dark.webp",
    w: 1600,
    h: 1000,
    title: "Native Mac (Bomcad.app) · Operations (Dark · 12 Destinations)",
    caption: "Switch the same Mac window into Operations to browse all 12 destinations — Overview, Approvals, Product, Production, Commercial, and Finance — or Open in Browser.",
    tcodes: ["Bomcad.app", "Operations", "12 Views", "Dark"],
  },
  {
    id: "mac-books-light",
    src: "../images/erp/mac-books-light.webp",
    w: 1600,
    h: 1000,
    title: "Native Mac (Bomcad.app) · Books (Light)",
    caption: "Owner-facing native SwiftUI Books area showing cash, inventory, revenue, banking, and builds on the shared Rust double-entry engine.",
    tcodes: ["Bomcad.app", "Books", "SwiftUI", "Light"],
  },
  {
    id: "mac-books-dark",
    src: "../images/erp/mac-books-dark.webp",
    w: 1600,
    h: 1000,
    title: "Native Mac (Bomcad.app) · Books (Dark)",
    caption: "Dark-mode native Books area with cash, inventory, sales tax, opening balance, and account setup on the shared Rust double-entry engine.",
    tcodes: ["Bomcad.app", "Books", "SwiftUI", "Dark"],
  },
];

const GALLERY_BY_ID = new Map(GALLERY.map((item) => [item.id, item]));

/* --------------------------------------------------------------------------
 * 1. Light / Dark / System Theme Controller + <bomcad-viewer> Sync
 * -------------------------------------------------------------------------- */
let activeViewer = null;
const prefersDarkMq = window.matchMedia("(prefers-color-scheme: dark)");

function resolveEffectiveTheme(mode) {
  if (mode === "light" || mode === "dark") return mode;
  return prefersDarkMq.matches ? "dark" : "light";
}

function getStoredTheme() {
  try {
    const val = localStorage.getItem(THEME_STORAGE_KEY);
    if (val === "light" || val === "dark" || val === "system") return val;
  } catch {
    // Storage unavailable in private contexts.
  }
  return "system";
}

function applySiteTheme(mode, persist = true) {
  const root = document.documentElement;
  if (mode === "light" || mode === "dark") {
    root.dataset.siteTheme = mode;
  } else {
    delete root.dataset.siteTheme;
  }
  if (persist) {
    try {
      localStorage.setItem(THEME_STORAGE_KEY, mode);
    } catch {
      // Ignore storage errors.
    }
  }
  document.querySelectorAll("[data-site-theme-btn]").forEach((btn) => {
    btn.setAttribute("aria-pressed", String(btn.dataset.siteThemeBtn === mode));
  });
  const effective = resolveEffectiveTheme(mode);
  if (activeViewer) {
    activeViewer.setAttribute("theme", effective);
  }
}

function initThemeToggle() {
  const current = getStoredTheme();
  applySiteTheme(current, false);
  document.querySelectorAll("[data-site-theme-btn]").forEach((btn) => {
    btn.addEventListener("click", () => {
      applySiteTheme(btn.dataset.siteThemeBtn, true);
    });
  });
  prefersDarkMq.addEventListener?.("change", () => {
    if (getStoredTheme() === "system" && activeViewer) {
      activeViewer.setAttribute("theme", resolveEffectiveTheme("system"));
    }
  });
}

/* --------------------------------------------------------------------------
 * 2. Sticky Section Anchor Rail Scroll-Spy
 * -------------------------------------------------------------------------- */
function initSubnavSpy() {
  const links = Array.from(document.querySelectorAll(".erp-subnav-links a[href^='#']"));
  const targets = links
    .map((link) => document.querySelector(link.getAttribute("href")))
    .filter(Boolean);
  if (!targets.length) return;

  const setActive = (id) => {
    links.forEach((link) => {
      const match = link.getAttribute("href") === `#${id}`;
      if (match) link.setAttribute("aria-current", "true");
      else link.removeAttribute("aria-current");
    });
  };

  const observer = new IntersectionObserver(
    (entries) => {
      const visible = entries
        .filter((e) => e.isIntersecting)
        .sort((a, b) => a.boundingClientRect.top - b.boundingClientRect.top);
      if (visible[0]) setActive(visible[0].target.id);
    },
    { rootMargin: "-18% 0px -68% 0px", threshold: 0 }
  );

  targets.forEach((el) => observer.observe(el));
}

/* --------------------------------------------------------------------------
 * 3. Interactive 2x2 Ergonomic Studio Switcher (Operations | Books | Engineering | Mac)
 * -------------------------------------------------------------------------- */
const STUDIO_MATRIX = {
  "books|comfortable|light": {
    galleryId: "fl-books-checkbook",
    badge: "Books · Light · Checkbook Register",
    headline: "Calm Books-focused Checkbook & Bank ($56,569.10 running balance)",
    note: "Write checks, record deposits, transfer funds, and upload OFX / QBO / CSV bank files in one local SQLite file with zero manufacturing clutter.",
    rowHeight: "Checkbook register",
    sidebar: "Books-only shell",
    kioskRule: "OFX / QBO / CSV",
  },
  "books|dense|light": {
    galleryId: "fl-books-coa",
    badge: "Books · Light · Chart of Accounts",
    headline: "Chart of Accounts (69) with Schedule F tax lines & 1-click Register",
    note: "Browse live account balances, filter by Asset/Liability/Equity/Revenue/Expense, add accounts, and jump straight into any account's General Ledger register.",
    rowHeight: "69 live accounts",
    sidebar: "Open SQLite Books",
    kioskRule: "Schedule F ready",
  },
  "books|comfortable|dark": {
    galleryId: "books-review-dark",
    badge: "Books · Dark · Review",
    headline: "Company Books Review in calibrated Dark mode",
    note: "Inspect cash, inventory value, revenue, accrual net income, and reconciled bank balances in low-glare dark mode.",
    rowHeight: "Owner-friendly view",
    sidebar: "Open SQLite Books",
    kioskRule: "Ledger balanced",
  },
  "books|dense|dark": {
    galleryId: "fl-books-pnl",
    badge: "Books · Cash P&L & CPA .zip",
    headline: "Decluttered Cash-Basis Profit & Loss ($13,769.10 net income)",
    note: "Flip live between Cash and Accrual statements, save a local Backup (.tar.gz), and hand your accountant a 1-click Download CPA .zip package.",
    rowHeight: "Cash & Accrual P&L",
    sidebar: "Open SQLite Books",
    kioskRule: "1-click CPA .zip",
  },
  "overview|comfortable|light": {
    galleryId: "fl-bom-stock-shelf",
    badge: "Operations · Light · Stock on Shelf",
    headline: "Plain-English Parts & Stock on Shelf with 1-click Receive & Order",
    note: "Track On Hand, On Order, Reorder points, and shelf value in a clean 6-column table — with Stock Movements and GL Proof neatly tucked in secondary tabs.",
    rowHeight: "Comfortable rows",
    sidebar: "Company → Area",
    kioskRule: "Receive / Order",
  },
  "overview|dense|light": {
    galleryId: "fl-sales-orders-top",
    badge: "Operations · Light · Sales Orders",
    headline: "Sales Orders & Quotes ($26,730.00 backlog) with readiness banners",
    note: "Manage multi-line customer orders, requested ship dates, 1-click Ship & Edit, and plain-English department blocker alerts.",
    rowHeight: "Order workbench",
    sidebar: "Company → Area",
    kioskRule: "Live blockers",
  },
  "overview|comfortable|dark": {
    galleryId: "overview-dark-comfortable",
    badge: "Operations · Dark · Multi-Plant",
    headline: "Low-glare dark surface for engineering bays and control rooms",
    note: "Calibrated dark slate elevation keeps tabular financial figures and multi-plant health badges legible without harsh glare.",
    rowHeight: "Comfortable rows",
    sidebar: "Company → Area",
    kioskRule: "MES ≥48px locked",
  },
  "overview|dense|dark": {
    galleryId: "fl-enterprise-cm25",
    badge: "Dense · Dark · CM25 Dispatch",
    headline: "Power-user Dense + Dark finite-capacity CM25 dispatch board",
    note: "Non-overlapping Rush Expedite, Scheduled Job, and Persistent PM Breakdown lanes, MD04 pegging, and MD07 exception queues in calibrated dark mode.",
    rowHeight: "Compact dense rows",
    sidebar: "Company → Area",
    kioskRule: "MES ≥48px locked",
  },
  "engineering|comfortable|light": {
    galleryId: "fl-cad-3d-stage",
    badge: "CAD · Light · WebGL2 3D Stage",
    headline: "Interactive 3D Studio Stage + always-on dual in/mm Properties Inspector",
    note: "Inspect 6-solid pump-mount.mesh assemblies with Select, Pick Face/Edge, X-Ray, Frame, and SHA-256 bounds always legible on the right.",
    rowHeight: "WebGL2 3D Stage",
    sidebar: "Company → Area",
    kioskRule: "Dual in + mm",
  },
  "engineering|dense|light": {
    galleryId: "fl-cad-print-cost",
    badge: "CAD · Light · CNC & 3D Print",
    headline: "Haas/Fanuc G-Code analysis, STEP DFM & 3D print costing",
    note: "Verify CNC milling/turning .nc toolpaths against your CAD SHA-256, analyze STEP parts, or switch to Additive / 3D Print costing on the same file.",
    rowHeight: "CNC & FFF costing",
    sidebar: "Company → Area",
    kioskRule: "CAD SHA-256 check",
  },
  "engineering|comfortable|dark": {
    galleryId: "mac-engineering-dark",
    badge: "CAD · Dark · Native Metal 3D",
    headline: "Dark-mode 3D assembly viewport on Apple silicon",
    note: "Inspect multi-solid assemblies, containment trees, clearances, and linked documents in calibrated dark mode.",
    rowHeight: "Native Metal 3D",
    sidebar: "Company → Area",
    kioskRule: "1600×1000 Retina",
  },
  "engineering|dense|dark": {
    galleryId: "v2-ops-cnc-quality",
    badge: "Quality · ISO 17025 · AS9102 FAI",
    headline: "Honest CNC quality gates, calibrated gauges & CoC packets",
    note: "Certificates of Conformance stay locked until ISO 17025 calibrated gauge measurements and ballooned Final FAT inspection plans are recorded.",
    rowHeight: "Quality registry",
    sidebar: "Company → Area",
    kioskRule: "CoC gated",
  },
  "mac|comfortable|light": {
    galleryId: "mac-books-light",
    badge: "Native Mac · Light · Books",
    headline: "Native Mac Books area for calm local accounting",
    note: "Review cash, inventory, sales tax, opening balances, and accounts directly inside Bomcad for Mac over the shared Rust double-entry engine.",
    rowHeight: "Native SwiftUI",
    sidebar: "Open SQLite Books",
    kioskRule: "1600×1000 Retina",
  },
  "mac|dense|light": {
    galleryId: "mac-engineering-light",
    badge: "Native Mac · Light · Engineering",
    headline: "Unified SwiftUI + Metal window across Engineering, Operations & Books",
    note: "Inspect 3D assemblies, sliced prints, and clearances natively on Apple silicon — then switch the same window into Operations or Books.",
    rowHeight: "Native SwiftUI",
    sidebar: "3 Unified Areas",
    kioskRule: "1600×1000 Retina",
  },
  "mac|comfortable|dark": {
    galleryId: "mac-engineering-dark",
    badge: "Native Mac · Dark · Engineering",
    headline: "Dark-mode Metal 3D viewport with encrypted remote pairing",
    note: "Inspect assemblies, measure clearances, and pair remote devices over an end-to-end encrypted tunnel.",
    rowHeight: "Native SwiftUI",
    sidebar: "3 Unified Areas",
    kioskRule: "1600×1000 Retina",
  },
  "mac|dense|dark": {
    galleryId: "mac-operations-dark",
    badge: "Native Mac · Dark · Operations",
    headline: "Native Mac Operations with all destinations in one sidebar",
    note: "Browse Overview, Approvals, Configurator, Engineering changes, Planning, Inventory, Shop floor, Warehouse, Sales, Field service, Journal, and Compliance natively.",
    rowHeight: "Native SwiftUI",
    sidebar: "Operations views",
    kioskRule: "1600×1000 Retina",
  },
};

function initErgonomicStudio() {
  const state = { density: "comfortable", theme: "light", surface: "books" };
  const img = document.getElementById("studio-img");
  const trigger = document.getElementById("studio-trigger");
  const badge = document.getElementById("studio-badge");
  const headline = document.getElementById("studio-headline");
  const note = document.getElementById("studio-note");
  const specRow = document.getElementById("studio-spec-row");
  const specSide = document.getElementById("studio-spec-side");
  const specTouch = document.getElementById("studio-spec-touch");
  const tcodeBox = document.getElementById("studio-tcodes");

  if (!img || !trigger) return;

  function render() {
    const key = `${state.surface}|${state.density}|${state.theme}`;
    const entry = STUDIO_MATRIX[key] || STUDIO_MATRIX["overview|comfortable|light"];
    const asset = GALLERY_BY_ID.get(entry.galleryId);
    if (!asset) return;

    img.src = asset.src;
    img.width = asset.w;
    img.height = asset.h;
    img.alt = asset.title;
    trigger.dataset.lightbox = asset.id;

    badge.textContent = entry.badge;
    headline.textContent = entry.headline;
    note.textContent = entry.note;
    specRow.textContent = entry.rowHeight;
    specSide.textContent = entry.sidebar;
    specTouch.textContent = entry.kioskRule;

    tcodeBox.innerHTML = asset.tcodes
      .map((code) => `<span class="tcode teal">${escapeHtml(code)}</span>`)
      .join("");

    document.querySelectorAll("[data-studio-density]").forEach((b) => {
      b.setAttribute("aria-pressed", String(b.dataset.studioDensity === state.density));
    });
    document.querySelectorAll("[data-studio-theme]").forEach((b) => {
      b.setAttribute("aria-pressed", String(b.dataset.studioTheme === state.theme));
    });
    document.querySelectorAll("[data-studio-surface]").forEach((b) => {
      b.setAttribute("aria-pressed", String(b.dataset.studioSurface === state.surface));
    });
  }

  document.querySelectorAll("[data-studio-density]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.density = btn.dataset.studioDensity;
      render();
    });
  });
  document.querySelectorAll("[data-studio-theme]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.theme = btn.dataset.studioTheme;
      render();
    });
  });
  document.querySelectorAll("[data-studio-surface]").forEach((btn) => {
    btn.addEventListener("click", () => {
      state.surface = btn.dataset.studioSurface;
      render();
    });
  });

  render();
}

/* --------------------------------------------------------------------------
 * 4. Interactive 3D Stage (<bomcad-viewer src="./vt-mcr-valid.mesh">)
 * -------------------------------------------------------------------------- */
function init3DStage() {
  const box = document.getElementById("erp-viewer-box");
  const gate = document.getElementById("erp-viewer-gate");
  const gateLabel = gate?.querySelector("span");
  const done = document.getElementById("erp-viewer-done");
  const pickLine = document.getElementById("erp-pick-line");
  const pickCopy = document.getElementById("erp-pick-copy");
  const errorEl = document.getElementById("erp-viewer-error");

  if (!box || !gate || !done) return;

  function activate() {
    gate.hidden = true;
    done.hidden = false;
    activeViewer.inert = false;
    done.focus({ preventScroll: true });
  }

  function unavailable() {
    activeViewer?.remove();
    activeViewer = null;
    gate.disabled = false;
    gate.hidden = false;
    if (gateLabel) gateLabel.textContent = "Retry 3D Motorized Cable Reel";
    if (errorEl) {
      errorEl.textContent =
        "The 3D viewer could not initialize. Confirm WebGL 2 is enabled and serve this site over HTTP(S).";
    }
  }

  async function launch() {
    if (gate.disabled) return;
    if (activeViewer) return activate();
    gate.disabled = true;
    if (gateLabel) gateLabel.textContent = "Loading VT-MCR-600-ATEX mesh…";
    if (errorEl) errorEl.textContent = "";
    try {
      await import("../viewer/bomcad-viewer.js");
      const viewer = document.createElement("bomcad-viewer");
      viewer.setAttribute("src", "./vt-mcr-valid.mesh");
      viewer.setAttribute("file", "cad/vt-mcr-valid.mesh");
      viewer.setAttribute("transparent", "");
      viewer.setAttribute("theme", resolveEffectiveTheme(getStoredTheme()));
      viewer.inert = true;
      viewer.addEventListener(
        "load",
        () => {
          box.classList.add("loaded");
          gate.disabled = false;
          if (gateLabel) gateLabel.textContent = "Resume 3D Motorized Cable Reel";
          activate();
        },
        { once: true }
      );
      viewer.addEventListener("error", unavailable, { once: true });
      viewer.addEventListener("pick", ({ detail }) => {
        if (pickLine) pickLine.textContent = detail.text;
        if (pickCopy) pickCopy.hidden = false;
      });
      activeViewer = viewer;
      box.insertBefore(viewer, gate);
      if (!viewer.shadowRoot?.querySelector("canvas")) unavailable();
    } catch {
      unavailable();
    }
  }

  gate.addEventListener("click", launch);
  done.addEventListener("click", () => {
    if (!activeViewer) return;
    activeViewer.inert = true;
    done.hidden = true;
    gate.hidden = false;
    gate.focus({ preventScroll: true });
  });

  if (pickCopy && pickLine) {
    pickCopy.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(pickLine.textContent);
        pickCopy.textContent = "Copied";
      } catch {
        pickCopy.textContent = "Select text";
      }
      setTimeout(() => {
        pickCopy.textContent = "Copy coordinates";
      }, 2000);
    });
  }
}

/* --------------------------------------------------------------------------
 * 5. Inline Card Toggles on Optional 3D Proof Cards (Configurator/Fit, MES Desktop/Phone)
 * -------------------------------------------------------------------------- */
function initCardToggles() {
  // Card 1: Configurator (VT-MCR) vs Engineering Fit (Pump Mount)
  const cpqImg = document.getElementById("cpq-proof-img");
  const cpqTrigger = document.getElementById("cpq-proof-trigger");
  const cpqStatus = document.getElementById("cpq-proof-status");
  const cpqNote = document.getElementById("cpq-proof-note");
  document.querySelectorAll("[data-cpq-mode]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const mode = btn.dataset.cpqMode;
      const isCpq = mode === "cpq";
      const asset = GALLERY_BY_ID.get(isCpq ? "fl-sales-configurator" : "eng-parts-fit");
      if (!asset || !cpqImg || !cpqTrigger) return;
      cpqImg.src = asset.src;
      cpqImg.width = asset.w;
      cpqImg.height = asset.h;
      cpqImg.alt = asset.title;
      cpqTrigger.dataset.lightbox = asset.id;
      if (cpqStatus) {
        cpqStatus.className = "tcode ok";
        cpqStatus.textContent = isCpq
          ? "6/6 Fit Passed · $4,490 · 34.6% Margin"
          : "Fits · 0.20 mm · Pump vs Bracket";
      }
      if (cpqNote) {
        cpqNote.textContent = isCpq
          ? "Configure drum diameter, motor frame, bracket, travel, voltage, and ATEX rating — Bomcad runs all 6 geometry fit checks live, prices margin at 34.6%, and creates a Sales Order in one click."
          : "The exact same bomcad-fit engine powers Engineering Parts Fit mode: switch 3D, Print, and Fit on the selected part with Frame camera controls and Declared fit checks.";
      }
      document.querySelectorAll("[data-cpq-mode]").forEach((b) => {
        b.setAttribute("aria-pressed", String(b === btn));
      });
    });
  });

  // Card 3: MES Desktop vs 390px Phone toggle
  const mesImg = document.getElementById("mes-proof-img");
  const mesTrigger = document.getElementById("mes-proof-trigger");
  const mesStatus = document.getElementById("mes-proof-status");
  document.querySelectorAll("[data-mes-mode]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const isPhone = btn.dataset.mesMode === "phone";
      const asset = GALLERY_BY_ID.get(isPhone ? "phone-ops-mes" : "ops-mes");
      if (!asset || !mesImg || !mesTrigger) return;
      mesImg.src = asset.src;
      mesImg.width = asset.w;
      mesImg.height = asset.h;
      mesImg.alt = asset.title;
      mesTrigger.dataset.lightbox = asset.id;
      mesTrigger.classList.toggle("portrait-fit", isPhone);
      if (mesStatus) {
        mesStatus.textContent = isPhone
          ? "390×844 Phone Kiosk · Touch ≥48px"
          : "1440×900 Station Kiosk · GREEN +2.42 mm";
      }
      document.querySelectorAll("[data-mes-mode]").forEach((b) => {
        b.setAttribute("aria-pressed", String(b === btn));
      });
    });
  });
}

/* --------------------------------------------------------------------------
 * 6. Complete Unified Application Tour (Operations, Books & Engineering)
 * -------------------------------------------------------------------------- */
function initModuleTour() {
  const tabs = Array.from(document.querySelectorAll("[data-tour-tab]"));
  const panels = Array.from(document.querySelectorAll("[data-tour-panel]"));
  const moduleChips = Array.from(document.querySelectorAll("[data-module-jump]"));

  function selectTab(tabId) {
    tabs.forEach((tab) => {
      const active = tab.dataset.tourTab === tabId;
      tab.setAttribute("aria-selected", String(active));
    });
    panels.forEach((panel) => {
      panel.hidden = panel.dataset.tourPanel !== tabId;
    });
    moduleChips.forEach((chip) => {
      chip.classList.toggle("active", chip.dataset.moduleJump === tabId);
    });
  }

  tabs.forEach((tab) => {
    tab.addEventListener("click", () => selectTab(tab.dataset.tourTab));
  });

  moduleChips.forEach((chip) => {
    chip.addEventListener("click", () => {
      const target = chip.dataset.moduleJump;
      if (target.startsWith("#")) {
        const el = document.querySelector(target);
        el?.scrollIntoView({ behavior: "smooth", block: "start" });
      } else {
        selectTab(target);
        document.getElementById("tour-stage")?.scrollIntoView({ behavior: "smooth", block: "nearest" });
      }
    });
  });
}

/* --------------------------------------------------------------------------
 * 7. 7-Country Statutory Compliance Interactive Selector
 * -------------------------------------------------------------------------- */
const COUNTRIES = {
  US: {
    title: "United States — Destination Sales Tax & Nexus Returns",
    badge: "4 / 4 Checks Passed",
    crate: "bomcad-compliance (UsSalesTaxPack)",
    format: "Destination state / county / city tax schedule + structured multi-state JSON return",
    validator: "Exact Decimal tax rate & nexus engine + industrial exemption certificate verification (Nebraska Form 13)",
    artifacts: "us-sales-tax-return.json (US-RETURN-FY2026) · nexus & Form 13 exemption records",
    replaces: "External tax add-ons + SAP FTXP manual tax codes",
  },
  DE: {
    title: "Germany & EU — XRechnung 3.0, Peppol BIS 3.0 & GoBD / GDPdU",
    badge: "4 / 4 Checks Passed",
    crate: "bomcad-compliance (DeEuCompliancePack)",
    format: "OASIS UBL 2.1 XML (XRechnung 3.0 & Peppol BIS 3.0) + GoBD / GDPdU audit archive (index.xml + 5 CSVs)",
    validator: "Offline xmllint against vendored OASIS UBL 2.1 XSD + EN 16931 ISO Schematron rules + gdpdu-01-08-2002.dtd",
    artifacts: "de-xrechnung-2026-001.xml (19% USt) · de-xrechnung-export-us-2026.xml (G) · EU B2B reverse charge (AE) · GoBD pack",
    replaces: "SAP DRC EDOC_COCKPIT + SAP DART / DATEV export add-ons",
  },
  MX: {
    title: "Mexico — SAT CFDI 4.0, Pagos 2.0 (PPD) & Cancellation Motivos 01–04",
    badge: "4 / 4 Checks Passed",
    crate: "bomcad-compliance (MxCfdiPack)",
    format: "SAT CFDI 4.0 XML + TimbreFiscalDigital 1.1 UUID + Complemento de Pago 2.0 + Acuse de Cancelación",
    validator: "Offline xmllint against official SAT cfdv40.xsd / Pagos20.xsd / TimbreFiscalDigitalv11.xsd + Annex 20 cadena original + OpenSSL RSA-2048 X.509 CSD signing",
    artifacts: "mx-cfdi-domestic-2026-001.xml · mx-pagos20-2026-001.xml · mx-cancel-2026-001.xml",
    replaces: "SAP DRC Mexico eDocument + external PAC connector licensing",
  },
  FR: {
    title: "France — Factur-X 1.07 EN 16931 CII, Hybrid PDF/A-3b & DGFiP FEC",
    badge: "2 / 2 Checks Passed",
    crate: "bomcad-compliance (FrFacturXPack) + bomcad-docs-pdf",
    format: "UN/CEFACT Cross-Industry Invoice (CII D16B) XML + ISO 19005-3 Hybrid PDF/A-3b + 18-column DGFiP FEC",
    validator: "Offline xmllint against official UN/CEFACT CrossIndustryInvoice_100pD16B.xsd + Factur-X EN 16931 profile + dgfip-fec-a47-a1-lpf schema",
    artifacts: "fr-facturx-2026-001.xml · docs/hybrid-facturx-2026-0001.pdf (byte-identical embedded factur-x.xml) · 732829320FEC20261231.txt",
    replaces: "SAP DRC France + RFUMSV00 / FAGL_FEC + Adobe Document Services",
  },
  IT: {
    title: "Italy — FatturaPA v1.2.2 SDI XML (FPR12 / FPA12)",
    badge: "1 / 1 Check Passed",
    crate: "bomcad-compliance (ItFatturaPaPack)",
    format: "FatturaPA v1.2.2 XML with Partita IVA, Codice Fiscale, Codice Destinatario, and Natura VAT codes",
    validator: "Offline xmllint against official Agenzia delle Entrate Schema_del_file_xml_FatturaPA_v1.2.2.xsd",
    artifacts: "it-fatturapa-2026-001.xml (IT-FPA-2026-0001)",
    replaces: "SAP DRC Italy SDI / Sistema di Interscambio pack",
  },
  BR: {
    title: "Brazil — SEFAZ NF-e 4.00 (PL_009) Fiscal Note XML",
    badge: "1 / 1 Check Passed",
    crate: "bomcad-compliance-global (BrNfePack)",
    format: "SEFAZ NF-e 4.00 XML with IBGE municipality, CNPJ/NCM validation, Mod-11 44-digit Chave de Acesso, ICMS/IPI/PIS/COFINS",
    validator: "Offline xmllint against official SEFAZ procNFe_v4.00.xsd + nfe_v4.00.xsd + Mod-11 Chave check + XMLDSig verification",
    artifacts: "br-nfe-2026-001.xml (BR-NFE-2026-0001 · Chave 35260911222333000181550010000010011718268624)",
    replaces: "SAP GRC NF-e / J1BNFE Nota Fiscal Eletrônica",
  },
  IN: {
    title: "India — NIC GST e-Invoice v1.1 JSON (IRN + Signed QR)",
    badge: "1 / 1 Check Passed",
    crate: "bomcad-compliance-global (InGstPack)",
    format: "NIC GST e-Invoice v1.1 JSON payload with GSTIN Mod-36 check digit, HSN codes, SHA-256 IRN, and RS256 signed QR",
    validator: "Offline JSON Schema validation against official nic-einvoice-v1.1 schema + GSTIN Mod-36 + SHA-256 IRN + RS256 JWT check",
    artifacts: "in-gst-2026-001.json (IN-GST-2026-0001 · IRN 19c2b321b62227a1de439bd705925ec78ed9c1cb76984afedb2…)",
    replaces: "SAP DRC India GST e-Invoice / GSP connector add-on",
  },
};

function initCountryTabs() {
  const buttons = Array.from(document.querySelectorAll("[data-country]"));
  const titleEl = document.getElementById("country-title");
  const badgeEl = document.getElementById("country-badge");
  const formatEl = document.getElementById("country-format");
  const validatorEl = document.getElementById("country-validator");
  const artifactsEl = document.getElementById("country-artifacts");
  const crateEl = document.getElementById("country-crate");
  const replacesEl = document.getElementById("country-replaces");

  if (!buttons.length || !titleEl) return;

  function render(code) {
    const c = COUNTRIES[code] || COUNTRIES.DE;
    titleEl.textContent = c.title;
    badgeEl.textContent = c.badge;
    formatEl.textContent = c.format;
    validatorEl.textContent = c.validator;
    artifactsEl.textContent = c.artifacts;
    crateEl.textContent = c.crate;
    replacesEl.textContent = c.replaces;
    buttons.forEach((b) => b.setAttribute("aria-selected", String(b.dataset.country === code)));
  }

  buttons.forEach((btn) => btn.addEventListener("click", () => render(btn.dataset.country)));
  render("DE");
}

/* --------------------------------------------------------------------------
 * 8. All-Clients Showcase (Web Studio, 390px Phone, Native Mac & Paired Remote)
 * -------------------------------------------------------------------------- */
const CLIENT_SHOWCASE = {
  "fl-books-checkbook": {
    title: "Books · Checkbook & Bank Register ($56,569.10 Running Balance)",
    desc: "Calm Books-focused workspace for Cedar Ridge Orchard showing 1100 Farm Checking, + Write Check, + Record Deposit, + Transfer, and OFX / QBO / CSV bank import.",
    pills: ["Checkbook", "OFX / QBO / CSV", "Open SQLite"],
  },
  "fl-books-coa": {
    title: "Books · Chart of Accounts (69) & Schedule F Tax Lines",
    desc: "Live account balances, Schedule F tax line mappings, instant category filters, and 1-click View Register straight into the General Ledger.",
    pills: ["69 Accounts", "Schedule F", "View Register"],
  },
  "fl-books-pnl": {
    title: "Books · Cash-Basis Profit & Loss & 1-Click CPA .zip",
    desc: "Clean Cash vs. Accrual Profit & Loss ($17,374.38 revenue, $13,769.10 net cash income) with local Backup (.tar.gz) and Download CPA .zip.",
    pills: ["Cash & Accrual", "Backup .tar.gz", "CPA .zip"],
  },
  "fl-sales-orders-top": {
    title: "Sales · Sales Orders & Quotes ($26,730.00 Backlog)",
    desc: "Track open customer orders, requested ship dates, 1-click Ship and Edit controls, and plain-English department blocker banners.",
    pills: ["Sales Orders", "1-Click Ship", "Blockers"],
  },
  "fl-sales-configurator": {
    title: "Sales · 3D Variant Configurator ($4,490.00 · 34.6% Margin)",
    desc: "Configure options live, verify all 6 geometry fit checks automatically, inspect unit margin, and click Create Order from Configuration.",
    pills: ["3D Configurator", "6/6 Fit Passed", "34.6% Margin"],
  },
  "fl-bom-stock-shelf": {
    title: "BOM & Stock · Plain-English Parts & Stock on Shelf",
    desc: "Clean 6-column shelf view (Part & SKU, On Hand, On Order, Reorder, Status, Receive/Adjust/Order) with live shelf value in the Properties Inspector.",
    pills: ["Stock on Shelf", "Reorder Points", "Receive / Order"],
  },
  "fl-ops-purchasing": {
    title: "Operations · Purchasing & Purchase Orders",
    desc: "Manage open supplier POs ($1,920.00 promise 2026-12-20), stock & non-stock lines, requisitions, and 1-click Receive, Reschedule, or Cancel.",
    pills: ["Purchase Orders", "Receiving", "Requisitions"],
  },
  "fl-ops-workorders": {
    title: "Operations · Work Orders, Shop Clocking & Job Costing",
    desc: "Clock Setup/Run or unattended spindle time, kit components, complete work orders, and track quoted vs. actual job cost live.",
    pills: ["Work Orders", "Setup / Run", "Job Costing"],
  },
  "fl-cad-3d-stage": {
    title: "CAD · Parts & 3D Studio Stage + Always-On Properties Inspector",
    desc: "Interactive WebGL2 3D stage (pump-mount.mesh, 6 solids, 10,400 tris) with Select, Pick Face/Edge, X-Ray, and dual in + mm bounds on the right.",
    pills: ["WebGL2 3D", "Dual in + mm", "Properties Inspector"],
  },
  "fl-cad-print-cost": {
    title: "CAD · CNC G-Code Analysis, STEP DFM & 3D Print Costing",
    desc: "Verify Haas/Fanuc NC toolpaths against your CAD SHA-256, run STEP part DFM, or switch to Additive / 3D Print costing on the same part.",
    pills: ["CNC & G-Code", "STEP DFM", "3D Print FFF"],
  },
  "fl-enterprise-cm25": {
    title: "Enterprise · Dense + Dark Finite-Capacity CM25 Dispatch Board",
    desc: "Midwest Hydraulic Controls Planning in Dense Dark mode showing Rush Expedite, Scheduled Job, and Persistent PM Breakdown lanes.",
    pills: ["Dense · Dark", "CM25 Dispatch", "MD04 / MD07"],
  },
  "fl-phone-390px": {
    title: "390px Phone · Checkbook & Bank Register (0px Overflow)",
    desc: "Write checks, record deposits, transfer funds, and upload bank files cleanly on a 390px phone screen with zero horizontal overflow.",
    pills: ["390×844 Phone", "0px Overflow", "Checkbook"],
    portrait: true,
  },
  "v2-ops-cnc-quality": {
    title: "Operations · CNC Quality, ISO 17025 Gauges & Honest CoCs",
    desc: "Redstone Precision Quality & Certs keeping Certificates of Conformance and AS9102 FAI packets locked until calibrated gauge measurements are recorded.",
    pills: ["ISO 17025", "AS9102 FAI", "Locked CoC"],
  },
  "mac-books-light": {
    title: "Native Mac (Bomcad.app) · Books (Light)",
    desc: "Owner-facing native Books view with live cash, inventory, revenue, banking, and builds over the shared Rust double-entry engine.",
    pills: ["Double-Entry Engine", "Native SwiftUI", "Light Theme"],
  },
  "mac-engineering-light": {
    title: "Native Mac (Bomcad.app) · Engineering (Light · 1600×1000 Retina)",
    desc: "Native SwiftUI + Metal viewport with the unified Area switcher (Engineering | Operations | Books), parts catalog, and [3D | Print | Fit] inspection.",
    pills: ["SwiftUI + Metal", "3 Unified Areas", "Retina"],
  },
  "remote-desktop-3d": {
    title: "Paired Remote PWA · Engineering 3D (Connected · Studio Mac)",
    desc: "End-to-end encrypted (P-256 + AES-256-GCM) web client paired to a live Mac session via one-time QR code with per-device scopes and zero cloud file storage.",
    pills: ["E2EE Tunnel", "QR Pair", "Per-Device Grants"],
  },
};

function initMacShowcase() {
  const buttons = Array.from(document.querySelectorAll("[data-mac-shot]"));
  const img = document.getElementById("mac-stage-img");
  const trigger = document.getElementById("mac-stage-trigger");
  const titleEl = document.getElementById("mac-stage-title");
  const descEl = document.getElementById("mac-stage-desc");
  const pillsEl = document.getElementById("mac-stage-pills");

  if (!buttons.length || !img || !trigger) return;

  function select(id) {
    const asset = GALLERY_BY_ID.get(id);
    const meta = CLIENT_SHOWCASE[id];
    if (!asset || !meta) return;
    img.src = asset.src;
    img.width = asset.w;
    img.height = asset.h;
    img.alt = asset.title;
    trigger.dataset.lightbox = asset.id;
    trigger.classList.toggle("portrait-fit", Boolean(meta.portrait));
    titleEl.textContent = meta.title;
    descEl.textContent = meta.desc;
    pillsEl.innerHTML = meta.pills.map((p) => `<span class="tcode teal">${escapeHtml(p)}</span>`).join("");
    buttons.forEach((b) => b.setAttribute("aria-selected", String(b.dataset.macShot === id)));
  }

  buttons.forEach((b) => b.addEventListener("click", () => select(b.dataset.macShot)));
  select("fl-books-checkbook");
}

/* --------------------------------------------------------------------------
 * 9. Interactive Searchable SAP S/4HANA & Business One -> BOMCAD Crosswalk (64 Rows)
 * -------------------------------------------------------------------------- */
const CROSSWALK_ROWS = [
  // FI/CO (14 rows)
  { mod: "FI/CO", sap: "ACDOCA / BKPF", desc: "Universal Journal", b1: "OJDT / JDT1", bomcad: "⌘K → ACDOCA · Journal (#finance) · GET /api/finance/journal · bomcad-finance", upgrade: "Every stock, PO, WO, sales, ETO & FX event writes balanced Dr == Cr Decimal lines in transaction + functional currency." },
  { mod: "FI/CO", sap: "FB01 / FB50", desc: "Post Manual G/L Document", b1: "OJDT Journal Entry", bomcad: "⌘K → FB50 · Journal (#finance) · POST /api/finance/journal · bomcad-finance", upgrade: "Enforces Permission::PostJournal, OB52 open-period lock, and exact Decimal zero-balance check before append." },
  { mod: "FI/CO", sap: "FB03 / FAGLL03", desc: "Display Document & G/L Line Items", b1: "General Ledger Report", bomcad: "⌘K → FAGLL03 · Journal (#finance) · GET /api/finance/trial-balance · bomcad-finance", upgrade: "Full drill-down from Trial Balance back to originating EventEnvelope, git_commit, PO, WO, or WBS." },
  { mod: "FI/CO", sap: "FB08", desc: "Reverse Accounting Document", b1: "Cancel / Reverse JE", bomcad: "⌘K → FB08 · Journal (#finance) · POST /api/finance/journal/reverse · bomcad-finance", upgrade: "Immutable append-only reversal (reverses: Some(orig_id)) preserving tamper-evident GoBD / SOX audit trail." },
  { mod: "FI/CO", sap: "OB52 / MMPV", desc: "Open / Close Posting Periods", b1: "OFPR Posting Periods", bomcad: "⌘K → OB52 · Journal (#finance) · GET /api/finance/periods · bomcad-finance", upgrade: "13-period entity lock matrix with monthly checkpoints rejecting backdated postings to closed periods." },
  { mod: "FI/CO", sap: "FAGL_FCV", desc: "Foreign Currency Valuation", b1: "Exchange Rate Diffs", bomcad: "⌘K → FAGL_FCV · Journal (#finance) · fx.revalued · bomcad-finance", upgrade: "Non-mutating preview + period-end unrealized FX revaluation (6110) on open AR/AP/cash with next-period auto-reversal." },
  { mod: "FI/CO", sap: "CXCD / Group Reporting", desc: "Multi-Entity Consolidation", b1: "External Excel / Add-on", bomcad: "⌘K → CXCD · Journal (#finance) · GET /api/finance/consolidation · bomcad-finance", upgrade: "Real-time IAS 21 / ASC 830 USD/EUR/MXN consolidation, CTA (3200), and 9 automatic 0.00 IC eliminations." },
  { mod: "FI/CO", sap: "CK11N / CK40N", desc: "Standard Cost Estimate & Rollup", b1: "BOM Cost Rollup", bomcad: "⌘K → CK11N · Part 360° · Journal (#finance) · bomcad-finance", upgrade: "Multi-level BOM + routing rollup separating material, scrap, direct labor (5200) & machine overhead (5210) to exact cents." },
  { mod: "FI/CO", sap: "F.01 / FAGLB03", desc: "Financial Statements & Trial Balance", b1: "BS / P&L / Cash Flow", bomcad: "⌘K → F.01 · Journal (#finance) · Books Review · GET /api/finance/statements", upgrade: "Live replayed Trial Balance, Income Statement, Balance Sheet (Assets == L+E to 0.00), Cash Flow, and WBS Margin." },
  { mod: "FI/CO", sap: "FBL1N / F110", desc: "Vendor Open Items & AP Payment", b1: "OPCH / OVPM AP Aging", bomcad: "⌘K → FBL1N · Journal (#finance) · Books Money out · bomcad-finance", upgrade: "AP open-item subledger (2100), aging buckets, payment clearing, and automatic realized FX gain/loss (6100)." },
  { mod: "FI/CO", sap: "FBL5N / F-28", desc: "Customer Open Items & AR Receipt", b1: "OINV / ORCT AR Aging", bomcad: "⌘K → FBL5N · Journal (#finance) · Books Money in · bomcad-finance", upgrade: "AR open-item subledger (1200), MX Pagos 2.0 PPD receipt linkage, and automatic realized FX (6100)." },
  { mod: "FI/CO", sap: "FS00 / SKA1", desc: "Chart of Accounts", b1: "OACT Chart of Accounts", bomcad: "⌘K → FS00 · Books Review · bomcad-erp-core::accounts · bomcad-finance", upgrade: "Canonical 1100–6110 chart with explicit normal balance, account class, and intercompany flags across all entities." },
  { mod: "FI/CO", sap: "TCURR / OB08", desc: "Exchange Rates Table", b1: "ORTT Exchange Rates", bomcad: "⌘K → OB08 · Journal (#finance) · bomcad-erp-core (FxTable)", upgrade: "Exact Decimal date-effective FX table with 4-decimal precision and zero IEEE-754 floating-point drift." },
  { mod: "FI/CO", sap: "PC00_M99_CIPE", desc: "Payroll Posting to Accounting", b1: "Manual Payroll Journal", bomcad: "⌘K → FB50 · Journal (#finance) · payroll.imported · bomcad-finance", upgrade: "Validated cost-center payroll batch posting into 5300 Payroll Expense, 2220 Withholding Tax, and 1100 Cash." },

  // MM/Pur (11 rows)
  { mod: "MM/Pur", sap: "MATDOC / MB51", desc: "Material Documents & Movement List", b1: "OINM Warehouse Journal", bomcad: "⌘K → MATDOC · Inventory (#ledger) · GET /api/ledger/stock · bomcad-ledger", upgrade: "Unified MATDOC + ACDOCA event kernel over 7-dimensional StockKey with deterministic 0.00 subledger-to-GL proof." },
  { mod: "MM/Pur", sap: "MARD / MMBE", desc: "Storage Location Stock Overview", b1: "OITW Warehouse Stock", bomcad: "⌘K → MMBE · Inventory (#ledger) · Bomcad.app Operations · bomcad-ledger", upgrade: "Exact Decimal positions by company, plant, sloc, lot, serial, WBS Q-stock (1330), quarantine (1340), and transit (1390)." },
  { mod: "MM/Pur", sap: "MBEW", desc: "Material Valuation & Cost Layers", b1: "OITM Valuation Layers", bomcad: "⌘K → MBEW · Inventory (#ledger) · bomcad-ledger (fifo_layers)", upgrade: "Native FIFO layer queues, Moving Average, and Standard Cost with automatic PPV (5100) and variance postings." },
  { mod: "MM/Pur", sap: "MIGO 101", desc: "Goods Receipt for Purchase Order", b1: "OPDN Goods Receipt PO", bomcad: "⌘K → MIGO · Inventory (#ledger) · stock.received · bomcad-ledger", upgrade: "Atomic receipt into Raw (1300) or Q-Stock (1330) balanced against GR/IR (2110) with lot/serial genealogy." },
  { mod: "MM/Pur", sap: "MIGO 261 / 101-WO", desc: "Goods Issue to / Receipt from Production", b1: "OIGE / OIGN Production", bomcad: "⌘K → MIGO · Inventory (#ledger) · Shop floor (#mes) · bomcad-ledger", upgrade: "Consumes FIFO layers into WIP (1310), capitalizes Finished Goods (1320), and settles variances into 5110." },
  { mod: "MM/Pur", sap: "MIGO 641 / 101-STO", desc: "Two-Step Stock Transport Order", b1: "OWTR + Transit Whs", bomcad: "⌘K → MIGO · Sales & availability (#sap-atp) · POST /api/sales/sto-rescue", upgrade: "Cross-plant / intercompany STO through In-Transit (1390) with exact lane lead times; rescues blind B1 stockouts." },
  { mod: "MM/Pur", sap: "MIGO 322 / 321 / 551", desc: "Quarantine, QA Release & Scrap", b1: "Manual Transfer / OIGE", bomcad: "⌘K → QA32 · Inventory (#ledger) · Shop floor (#mes) · bomcad-ledger", upgrade: "First-class Quarantine (1340) triggered automatically by CAD or physical QA fails; blocks MRP until 321 release." },
  { mod: "MM/Pur", sap: "ME21N / EKKO / EKPO", desc: "Purchase Orders", b1: "OPOR / POR1 Purchase Order", bomcad: "⌘K → ME21N · Inventory (#ledger) · OData API_PURCHASEORDER_PROCESS_SRV", upgrade: "RBAC-gated PO approval, partial GRs, WBS Q-stock assignment, and pure-Rust PDF PO output." },
  { mod: "MM/Pur", sap: "MIRO", desc: "Logistics Invoice Verification (3-Way Match)", b1: "OPCH matched to OPDN", bomcad: "⌘K → MIRO · Inventory (#ledger) · Approvals (Pending Review) · bomcad-procure", upgrade: "PO ↔ GR ↔ Invoice 3-way match with MatchTolerance blocks, GR/IR (2110) clearing, and automatic PPV (5100)." },
  { mod: "MM/Pur", sap: "ME11 / ME41 / EINA", desc: "Purchasing Info Records & RFQs", b1: "OPQT / Special Prices", bomcad: "⌘K → ME11 · Inventory (#ledger) · bomcad-procure (PriceBreak, rfq.created)", upgrade: "Tiered quantity PriceBreak ranking and lead-time vendor scoring feeding deterministic MRP conversion." },
  { mod: "MM/Pur", sap: "MIGO / MIRO Landed Cost", desc: "Freight, Duty & Brokerage Allocation", b1: "OIPF Landed Costs", bomcad: "⌘K → MIRO · Inventory (#ledger) · bomcad-procure (allocate_landed_cost)", upgrade: "Deterministic allocation across receipt lines by value, weight, or quantity directly into inventory valuation layers." },

  // PP/MRP (7 rows)
  { mod: "PP/MRP", sap: "MD01N", desc: "MRP Live — Parallel Net Requirements", b1: "OMRP MRP Wizard", bomcad: "⌘K → MD01N · Planning (#mrp) · bomcad-mrp (FastMrpEngine)", upgrade: "rayon-parallel Rust MRP: 100k SKUs / 1M BOM lines (60 buckets, 6 LLCs, 4.17M orders) in ~67 ms on an 8 GB Mac." },
  { mod: "PP/MRP", sap: "MD04 / MD05", desc: "Stock/Requirements & MRP List", b1: "ORCM Recommendations", bomcad: "⌘K → MD04 · Planning (#mrp) · GET /api/mrp/md04 · bomcad-mrp", upgrade: "Live time-phased netting showing on-hand, scheduled receipts, dependent demands, and exception messages per plant." },
  { mod: "PP/MRP", sap: "MD09", desc: "Multi-Level Demand Pegging", b1: "Pegging Report", bomcad: "⌘K → MD09 · Planning (#mrp) · GET /api/mrp/md04 · bomcad-mrp", upgrade: "Traces every component shortage or planned purchase requisition straight to the originating customer SO or ETO WBS." },
  { mod: "PP/MRP", sap: "CM25 / PP-DS", desc: "Finite-Capacity Work-Center Scheduling", b1: "ORSC Resource Capacity", bomcad: "⌘K → CM25 · Planning (#mrp) · Warehouse (#wms-pm) · bomcad-mrp", upgrade: "Finite-capacity APS load leveling with amber bottleneck alerts and live machine breakdown outage injection from PM." },
  { mod: "PP/MRP", sap: "MS01 / LTP", desc: "Long-Term Planning / What-If Simulation", b1: "MRP Scenarios", bomcad: "⌘K → MS01 · Planning (#mrp) · POST /api/mrp/what-if · MCP erp_what_if", upgrade: "Instant non-mutating InMemoryEventStore::fork_from() branch simulation returning exact MrpDiff root-order delays." },
  { mod: "PP/MRP", sap: "CO01 / AFKO / AFPO", desc: "Production Orders & Work Centers (CR03)", b1: "OWOR / WOR1 / ORSC", bomcad: "⌘K → CO01 · Shop floor (#mes) · GET /api/ops/work-orders · bomcad-ops", upgrade: "Full WO lifecycle (create → release → kit → confirm → scrap → close) unifying labor (5200) and overhead (5210) into WIP (1310)." },
  { mod: "PP/MRP", sap: "CO11N / CO27 / MFBF", desc: "Operation Confirmations & Kitting", b1: "OIGE / Time Reporting", bomcad: "⌘K → CO11N · Shop floor (#mes) · POST /api/mes/operation · bomcad-mes", upgrade: "Live operator timers absorbing labor/overhead directly into WIP alongside atomic 261 kitting and barcode genealogy." },

  // 3D CPQ/PLM (8 rows)
  { mod: "3D CPQ/PLM", sap: "MM03 / MARA / MARC", desc: "Material Master 360°", b1: "OITM / OITW Item Master", bomcad: "⌘K → MM03 · Part 360° Drawer · Engineering Parts · OData API_PRODUCT_SRV", upgrade: "Git-versioned catalog coupled to live 3D .mesh/.step geometry, CK11N cost rollup, MATDOC stock pools, and SAP alerts." },
  { mod: "3D CPQ/PLM", sap: "CS01 / CS03 / STKO / STPO", desc: "Bill of Material & CAD Drift Check", b1: "OITT / ITT1 BOM", bomcad: "⌘K → CS03 · Engineering changes (#eto-ecm) · Engineering Materials", upgrade: "Acyclic commit-pinned BOMs verified directly against 3D .mesh scene solids to catch missing parts and ghost solids." },
  { mod: "3D CPQ/PLM", sap: "CS12 / CS15", desc: "Multi-Level Explosion & Where-Used", b1: "BOM / Where-Used Report", bomcad: "⌘K → CS15 · Part 360° · Engineering changes (#eto-ecm) · bomcad-ecm", upgrade: "Instant reverse-explosion joined to 3D geometry diffs, live inventory buckets, open POs, and active WIP." },
  { mod: "3D CPQ/PLM", sap: "CU41 / CT04 / CL02", desc: "Variant Config Profile & Characteristics", b1: "External CPQ / UDFs", bomcad: "⌘K → CU41 · Configurator (#configurator) · GET /api/configurator/families", upgrade: "Declarative product-family models (such as VT-MCR) binding characteristic domains directly to parametric 3D solid builders." },
  { mod: "3D CPQ/PLM", sap: "CU50 / AVC", desc: "Variant Configuration & Quote-Time 3D Fit", b1: "No Native Simulator", bomcad: "⌘K → CU50 · Configurator (#configurator) · POST /api/configurator/configure", upgrade: "Builds live watertight .mesh + runs bomcad-fit clash checks — blocks interfering quotes before quoting.", beyond: true },
  { mod: "3D CPQ/PLM", sap: "CC01 / AENR", desc: "Engineering Change Master (ECO) & Impact Analysis", b1: "No Native ECO", bomcad: "⌘K → CC01 · Changes & ECO · Engineering (#eto-ecm) · bomcad-ecm", upgrade: "Pairs volumetric 3D ECO blast-radius diffs with stock, open PO, and WIP exposure before release under explicit human approval.", beyond: true },
  { mod: "3D CPQ/PLM", sap: "QA32 / QE51N / QALS", desc: "Unified Digital CAD + Physical Quality", b1: "Manual QC / Add-on", bomcad: "⌘K → QA32 · Shop floor (#mes) · POST /api/mes/qa · bomcad-quality", upgrade: "Unifies bomcad-fit/rule/print digital CAD evidence with CMM/coupon tolerances in one inspection lot + 322 quarantine.", beyond: true },
  { mod: "3D CPQ/PLM", sap: "QM01 / QM02 / CAPA", desc: "Non-Conformance (NCR) & CAPA", b1: "Manual Issue Log", bomcad: "⌘K → QM01 · Shop floor (#mes) · ncr.opened / capa.closed · bomcad-quality", upgrade: "Failed MES or receiving checks auto-lock operations, open NCRs, and enforce effectiveness-verified CAPA closure." },

  // ETO/SD (7 rows)
  { mod: "ETO/SD", sap: "CJ20N / PROJ / PRPS", desc: "Project Builder & WBS Hierarchy", b1: "OPMG / OPRJ Projects", bomcad: "⌘K → CJ20N · Engineering changes (#eto-ecm) · GET /api/eto/projects", upgrade: "Hierarchical WBS trees (Engineering → LongLead → Fab → FAT → Commissioning) linked straight to Git CAD assemblies." },
  { mod: "ETO/SD", sap: "CNMM / MSPR (Q-Stock)", desc: "Progressive BOM & Project Q-Stock", b1: "Dedicated Project Whs", bomcad: "⌘K → MSPR · Engineering changes (#eto-ecm) · Inventory (#ledger)", upgrade: "Explicit BOM maturity gates (Draft → ProvisionalLongLead → Frozen SHA) into WBS-isolated Q-Stock (1330)." },
  { mod: "ETO/SD", sap: "CNE5 / CN25 / DP90", desc: "ANSI/EIA-748 EVM & Milestone Billing", b1: "External EVM Sheet", bomcad: "⌘K → CNE5 · Engineering changes (#eto-ecm) · wbs.milestone_billed", upgrade: "Live BAC/PV/EV/AC/CPI/SPI/EAC metrics and contract milestone billing reconciling Deferred Rev (2400) & ETO Rev (4100)." },
  { mod: "ETO/SD", sap: "VA21 / VK11", desc: "Sales Quotation & Tiered Pricing", b1: "OQUT / OSPP Price Lists", bomcad: "⌘K → VA21 · Configurator (#configurator) · quote.configured · bomcad-sales", upgrade: "Quotes embed verified 3D .mesh clearance sign-off, volume tiers, and hard margin-floor enforcement." },
  { mod: "ETO/SD", sap: "VA01 / VBAK / VBAP", desc: "Sales Orders", b1: "ORDR / RDR1 Sales Order", bomcad: "⌘K → VA01 · Sales & availability (#sap-atp) · OData API_SALES_ORDER_SRV", upgrade: "Full order-to-cash lifecycle exposed natively across REST, S/4 OData v4, EDI X12 850, and SAP IDoc ORDERS05." },
  { mod: "ETO/SD", sap: "CO09 / aATP", desc: "Multi-Plant ATP / Finite-Capacity CTP", b1: "Local ATP Only", bomcad: "⌘K → CO09 · Sales & availability (#sap-atp) · POST /api/sales/atp", upgrade: "Evaluates local stock + cross-plant S/4↔B1 transfer lanes + scheduled receipts + CTP, auto-generating Rescue STOs." },
  { mod: "ETO/SD", sap: "VL01N / VF01 / LIKP / VBRK", desc: "Outbound Delivery & Customer Billing", b1: "ODLN / OINV", bomcad: "⌘K → VL01N · Warehouse (#wms-pm) · Compliance (#compliance)", upgrade: "Atomic 601 serialized delivery + COGS (5000) + SSCC-18 packing slip + canonical TaxInvoice + 3D Field Twin freeze." },

  // WMS/MES/PM (7 rows)
  { mod: "WMS/MES/PM", sap: "/SCWM/PRDI / LT01", desc: "Directed Putaway & Bin Transfers", b1: "OBIN Bin Locations", bomcad: "⌘K → PRDI · Warehouse (#wms-pm) · POST /api/wms/putaway · bomcad-wms", upgrade: "Weighted putaway scoring (zone, ABC velocity, weight/volume heatmap) with 100% bin-to-MATDOC conservation." },
  { mod: "WMS/MES/PM", sap: "VL06P / HU02 / RFUI", desc: "Wave Picking, SSCC-18 HUs & RF Scan", b1: "OPKL Pick & Pack", bomcad: "⌘K → VL06P · Warehouse (#wms-pm) · POST /api/wms/scan · bomcad-wms", upgrade: "FIFO/FEFO aisle-rack-level pick paths, native GS1 SSCC-18 Handling Units, and tablet-ready barcode workflows." },
  { mod: "WMS/MES/PM", sap: "MI01 / MIGO 701/702", desc: "Physical Inventory & Cycle Count", b1: "OINC / OIQR Counting", bomcad: "⌘K → MI01 · Warehouse (#wms-pm) · CycleCountScan · bomcad-wms", upgrade: "Barcode cycle counts posting 701/702 adjustments into 5120 while conserving WMS bin balances against GL." },
  { mod: "WMS/MES/PM", sap: "SAP DM / ME POD", desc: "3D Shop-Floor MES Kiosk & Genealogy", b1: "Paper Travelers", bomcad: "⌘K → POD · Shop floor (#mes) · GET /api/mes/stations · <bomcad-viewer>", upgrade: "Glove-safe (≥48px) 3D kiosk binding live CAD clearance overlays directly to labor timers, serial genealogy & QA lock.", beyond: true },
  { mod: "WMS/MES/PM", sap: "IE01 / IK11 / IP01", desc: "Equipment Master, Meters & PM Plans", b1: "OINS Equipment Cards", bomcad: "⌘K → IE01 · Warehouse (#wms-pm) · POST /api/maintenance/meter", upgrade: "Monotonic runtime-hour & cycle-counter meters with dual-trigger calendar + counter PM scheduling." },
  { mod: "WMS/MES/PM", sap: "IW31 / IW32", desc: "Breakdown Order → Live APS Outage", b1: "OSCL Service Call", bomcad: "⌘K → IW31 · Warehouse (#wms-pm) · POST /api/maintenance/breakdown", upgrade: "Reporting a CNC breakdown computes lost work-center minutes and immediately simulates APS CTP delays." },
  { mod: "WMS/MES/PM", sap: "IB51 / IW51 / EQUI", desc: "20-Year As-Built 3D Field Digital Twin", b1: "OINS + Manual Quote", bomcad: "⌘K → IB51 · Field service (#field) · POST /api/field/pick-spare", upgrade: "Click a worn solid on a shipped 3D mesh → traverses multi-hop ECO chains + adapter kits to quote spares.", beyond: true },

  // DRC/PDF (5 rows)
  { mod: "DRC/PDF", sap: "EDOC_COCKPIT (DE / FR / IT)", desc: "EU XRechnung, Peppol, Factur-X, FatturaPA", b1: "EU EDoc Add-ons", bomcad: "⌘K → EDOC_COCKPIT · Compliance (#compliance) · bomcad-compliance", upgrade: "Offline xmllint XSD + EN 16931 Schematron + GoBD DTD + 18-col DGFiP FEC validation — zero per-document BTP fees." },
  { mod: "DRC/PDF", sap: "EDOC_COCKPIT (MX CFDI 4.0)", desc: "Mexico SAT CFDI 4.0 + Pagos 2.0 + Cancel", b1: "MX EDoc Add-on", bomcad: "⌘K → EDOC_COCKPIT · Compliance (#compliance) · MxCfdiPack", upgrade: "Annex 20 cadena original, OpenSSL RSA-2048 X.509 CSD signing, TimbreFiscalDigital 1.1, Pagos 2.0, Motivos 01–04." },
  { mod: "DRC/PDF", sap: "J1BNFE / GRC NF-e (BR)", desc: "Brazil SEFAZ NF-e 4.00 XML", b1: "BR Electronic Fiscal Note", bomcad: "⌘K → J1BNFE · Compliance (#compliance) · BrNfePack", upgrade: "PL_009 XML with IBGE/CNPJ/NCM checks, Mod-11 Chave de Acesso, ICMS/IPI/PIS/COFINS & XMLDSig offline XSD check." },
  { mod: "DRC/PDF", sap: "EDOC_COCKPIT (IN / US)", desc: "India NIC GST e-Invoice & US Sales Tax", b1: "GST / Tax Add-ons", bomcad: "⌘K → FTXP · Compliance (#compliance) · InGstPack + UsSalesTaxPack", upgrade: "India NIC v1.1 JSON (Mod-36 GSTIN, SHA-256 IRN, RS256 QR) + US destination nexus rates & Form 13 exemptions." },
  { mod: "DRC/PDF", sap: "SFP / SMARTFORMS / NACE", desc: "Output Management & Hybrid PDF/A-3b", b1: "Crystal Reports / PLD", bomcad: "⌘K → NACE · Compliance (#compliance) · GET /api/docs/pdf/{kind}", upgrade: "Zero-external-binary pure-Rust PDF 1.7 & ISO 19005-3 PDF/A-3b engine (6 templates w/ Code128B, QR & embedded XML)." },

  // Wire/B1/AI (5 rows)
  { mod: "Wire/B1/AI", sap: "LTMC / B1if Shadow Hub", desc: "Dual-SAP S/4HANA + Business One Audit", b1: "DTW / B1if Sync", bomcad: "⌘K → LTMC · Sales & availability (#sap-atp) · GET /api/sap/audit", upgrade: "Ingests 12+ S/4 & 13 B1 tables read-only; detects all 6 failure classes (26 anomalies) + computes RescueTransferPlan." },
  { mod: "Wire/B1/AI", sap: "WE02 / BD87 / EDI VAN", desc: "SAP IDoc & ANSI X12 EDI Wire", b1: "B1if / External VAN", bomcad: "⌘K → WE02 · Sales & availability (#sap-atp) · POST /api/wire/parse", upgrade: "Native pure-Rust ANSI X12 (850/855/856/810) and SAP IDoc (MATMAS05/BOMMAT04/ORDERS05/INVOIC02) codecs." },
  { mod: "Wire/B1/AI", sap: "/IWFND/V4_ADMIN (OData)", desc: "SAP S/4HANA OData v4 Gateway", b1: "B1 Service Layer", bomcad: "⌘K → ODATA · GET /sap/opu/odata4/bomcad/$metadata · bomcad-wire", upgrade: "Drop-in S/4 OData v4 router (5 API entity sets) with EDMX $metadata, $filter/$orderby/$top/$expand, and RBAC." },
  { mod: "Wire/B1/AI", sap: "AI Agents & Approvals", desc: "Bring-Your-Own AI Agent & Human-Gated Approvals", b1: "External RPA Scripts", bomcad: "Top bar → Agents · Pending Review (Approvals) · 62 MCP tools (bomcad mcp)", upgrade: "Connect Claude Code, Codex, Antigravity, or OpenCode with company-scoped draft-only bca_ tokens; agents stage verified drafts and can never self-approve or post money." },
  { mod: "Wire/B1/AI", sap: "PFCG / SU01 / CDHDR", desc: "Workspace Isolation, Roles & Audit Trail", b1: "OUSR / ADOC History", bomcad: "Company → Area → Destinations · Agents · workspace.sqlite", upgrade: "Database-per-tenant open SQLite files with role permissions, revocable draft-only agent tokens, and append-only audit logs." },
];

function initCrosswalk() {
  const input = document.getElementById("crosswalk-search");
  const clearBtn = document.getElementById("crosswalk-clear");
  const tbody = document.getElementById("crosswalk-tbody");
  const countEl = document.getElementById("crosswalk-count");
  const pills = Array.from(document.querySelectorAll("[data-cw-mod]"));
  const quickBtns = Array.from(document.querySelectorAll("[data-cw-quick]"));

  if (!input || !tbody) return;

  let activeMod = "All";

  function render() {
    const q = input.value.trim().toLowerCase();
    if (clearBtn) clearBtn.hidden = !q;

    const filtered = CROSSWALK_ROWS.filter((row) => {
      if (activeMod !== "All" && row.mod !== activeMod) return false;
      if (!q) return true;
      const hay = `${row.mod} ${row.sap} ${row.desc} ${row.b1} ${row.bomcad} ${row.upgrade}`.toLowerCase();
      return q.split(/\s+/).every((term) => hay.includes(term));
    });

    if (countEl) {
      countEl.textContent = `Showing ${filtered.length} of ${CROSSWALK_ROWS.length} core mappings`;
    }

    if (!filtered.length) {
      tbody.innerHTML = `<tr><td colspan="4" class="cw-empty">No matching SAP T-codes or tables for “${escapeHtml(input.value.trim())}”. Try <code>MD04</code>, <code>ACDOCA</code>, <code>OITM</code>, <code>CU50</code>, or clear filters.</td></tr>`;
      return;
    }

    tbody.innerHTML = filtered
      .map(
        (r) => `<tr>
          <td>
            <div style="display:flex;flex-wrap:wrap;gap:0.3rem;margin-bottom:0.25rem">
              <span class="tcode ${r.beyond ? "teal" : ""}">${escapeHtml(r.sap)}</span>
              ${r.beyond ? '<span class="tcode ok">Optional 3D</span>' : ""}
            </div>
            <div class="soft" style="font-size:0.82rem">${escapeHtml(r.desc)}</div>
          </td>
          <td><code>${escapeHtml(r.b1)}</code></td>
          <td><span style="font-size:0.84rem">${escapeHtml(r.bomcad)}</span></td>
          <td>${escapeHtml(r.upgrade)}</td>
        </tr>`
      )
      .join("");
  }

  input.addEventListener("input", render);
  clearBtn?.addEventListener("click", () => {
    input.value = "";
    render();
    input.focus();
  });

  pills.forEach((pill) => {
    pill.addEventListener("click", () => {
      activeMod = pill.dataset.cwMod;
      pills.forEach((p) => p.setAttribute("aria-pressed", String(p === pill)));
      render();
    });
  });

  quickBtns.forEach((btn) => {
    btn.addEventListener("click", () => {
      activeMod = "All";
      pills.forEach((p) => p.setAttribute("aria-pressed", String(p.dataset.cwMod === "All")));
      input.value = btn.dataset.cwQuick;
      render();
      input.focus();
    });
  });

  render();
}

/* --------------------------------------------------------------------------
 * 10. Full-Screen Accessible Lightbox Zoom Modal (<dialog>)
 * -------------------------------------------------------------------------- */
function initLightbox() {
  const dialog = document.getElementById("erp-lightbox");
  const img = document.getElementById("lb-img");
  const title = document.getElementById("lb-title");
  const caption = document.getElementById("lb-caption");
  const tcodes = document.getElementById("lb-tcodes");
  const counter = document.getElementById("lb-counter");
  const prevBtn = document.getElementById("lb-prev");
  const nextBtn = document.getElementById("lb-next");
  const closeBtn = document.getElementById("lb-close");

  if (!dialog || !img) return;

  let currentIndex = 0;

  function showAt(index) {
    currentIndex = (index + GALLERY.length) % GALLERY.length;
    const item = GALLERY[currentIndex];
    img.src = item.src;
    img.width = item.w;
    img.height = item.h;
    img.alt = item.title;
    title.textContent = item.title;
    caption.textContent = item.caption;
    counter.textContent = `${currentIndex + 1} / ${GALLERY.length} · ${item.w}×${item.h}`;
    tcodes.innerHTML = item.tcodes
      .map((code) => `<span class="tcode teal">${escapeHtml(code)}</span>`)
      .join("");
  }

  function openById(id) {
    const idx = GALLERY.findIndex((g) => g.id === id);
    showAt(idx >= 0 ? idx : 0);
    if (!dialog.open) dialog.showModal();
  }

  document.addEventListener("click", (ev) => {
    const trigger = ev.target.closest("[data-lightbox]");
    if (!trigger) return;
    ev.preventDefault();
    openById(trigger.dataset.lightbox);
  });

  prevBtn?.addEventListener("click", () => showAt(currentIndex - 1));
  nextBtn?.addEventListener("click", () => showAt(currentIndex + 1));
  closeBtn?.addEventListener("click", () => dialog.close());

  dialog.addEventListener("click", (ev) => {
    if (ev.target === dialog) dialog.close();
  });

  dialog.addEventListener("keydown", (ev) => {
    if (ev.key === "ArrowLeft") {
      ev.preventDefault();
      showAt(currentIndex - 1);
    } else if (ev.key === "ArrowRight") {
      ev.preventDefault();
      showAt(currentIndex + 1);
    }
  });
}

/* --------------------------------------------------------------------------
 * 11. CLI Copy-to-Clipboard Buttons
 * -------------------------------------------------------------------------- */
function initCopyButtons() {
  document.querySelectorAll("[data-copy-cli]").forEach((btn) => {
    const card = btn.closest(".cli-card");
    const code = card?.querySelector("pre code");
    if (!code) return;
    btn.addEventListener("click", async () => {
      try {
        await navigator.clipboard.writeText(code.textContent.trim());
        btn.textContent = "Copied!";
      } catch {
        const range = document.createRange();
        range.selectNodeContents(code);
        const sel = window.getSelection();
        sel.removeAllRanges();
        sel.addRange(range);
        btn.textContent = "Selected";
      }
      setTimeout(() => {
        btn.textContent = "Copy";
      }, 2000);
    });
  });
}

function escapeHtml(str) {
  return String(str)
    .replaceAll("&", "&amp;")
    .replaceAll("<", "&lt;")
    .replaceAll(">", "&gt;")
    .replaceAll('"', "&quot;")
    .replaceAll("'", "&#39;");
}

/* --------------------------------------------------------------------------
 * Boot
 * -------------------------------------------------------------------------- */
initThemeToggle();
initSubnavSpy();
initErgonomicStudio();
init3DStage();
initCardToggles();
initModuleTour();
initCountryTabs();
initMacShowcase();
initCrosswalk();
initLightbox();
initCopyButtons();
