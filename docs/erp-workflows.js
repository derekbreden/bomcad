// Replays of sample Operations & Books records, with SAP transaction codes for orientation.
// Source: open workspace.sqlite journal entries and time-phased MD04 reports.
export const workflows = [
  {
    name: "Purchasing", codes: "ME21N · MIGO · MIRO", record: "PO-US-2026-001", initial: 1,
    stages: [
      {
        sap: "ME21N · MIGO", b1: "OPOR · OPDN", task: "Purchase order and goods receipts",
        outcome: "Check two partial deliveries against one order.",
        label: "Order & receipts", status: "Received in full", title: "30 drums in two deliveries",
        caption: "Goods receipts · January 2026",
        columns: ["Steel drums", "Ordered", "Jan 18", "Jan 22"],
        rows: [["600 mm", "20", "12", "8"], ["800 mm", "10", "6", "4"]],
        total: ["Units", "30", "18", "12"]
      },
      {
        sap: "MIRO", b1: "OPCH", task: "Supplier invoice verification",
        outcome: "See why the three-way match blocked a $2,100 overcharge.",
        label: "Original invoice", status: "Invoice blocked", blocked: true, title: "$2,100 over the order",
        caption: "Three-way match · Jan 23, 2026",
        columns: ["Received", "Order", "Invoice", "Over"],
        rows: [["20 × 600 mm", "$9,800", "$11,000", "$1,200"], ["10 × 800 mm", "$7,200", "$8,100", "$900"]],
        total: ["Total", "$17,000", "$19,100", "$2,100"]
      },
      {
        sap: "FB03", b1: "OJDT", task: "Invoice posting",
        outcome: "Trace a $100 price variance to account 5100.",
        label: "Corrected invoice", status: "Invoice posted", title: "$100 price variance",
        caption: "Invoice journal · Jan 24, 2026",
        columns: ["Account", "Debit", "Credit"],
        rows: [["2110 · GR/IR clearing", "$17,000", "—"], ["5100 · Price variance", "$100", "—"], ["2100 · Accounts payable", "—", "$17,100"]],
        total: ["Total", "$17,100", "$17,100"]
      },
      {
        sap: "FBL1N", b1: "OVPM", task: "Vendor payment",
        outcome: "Follow the payment that cleared the payable.",
        label: "Payment", status: "Paid in full", title: "$17,100 paid on January 26",
        caption: "Payment journal · VINV-HSS-2026-001",
        columns: ["Account", "Debit", "Credit"],
        rows: [["2100 · Accounts payable", "$17,100", "—"], ["1100 · Cash", "—", "$17,100"]],
        total: ["Total", "$17,100", "$17,100"]
      }
    ]
  },
  {
    name: "Sales", codes: "VA01 · VL01N · VF01", record: "SO-US-2026-001",
    stages: [
      {
        sap: "VA01 · VL01N", b1: "ORDR · ODLN", task: "Sales order and delivery",
        outcome: "Check the discount and quantity shipped.",
        label: "Order & delivery", status: "Shipped in full", title: "Three reels at 5% off",
        caption: "Sales order · Mar 14, 2026",
        columns: ["Order line", "Per unit", "3 units"],
        rows: [["List price", "$9,850.00", "$29,550.00"], ["Discount", "−$492.50", "−$1,477.50"]],
        total: ["Net sales", "$9,357.50", "$28,072.50"]
      },
      {
        sap: "VF01", b1: "OINV", task: "Customer billing",
        outcome: "Separate revenue from sales tax.",
        label: "Billing", status: "Invoice posted", title: "$30,037.58 due April 18",
        caption: "Customer invoice · US-INV-2026-0001",
        columns: ["Account", "Debit", "Credit"],
        rows: [["1200 · Receivables", "$30,037.58", "—"], ["4000 · Revenue", "—", "$28,072.50"], ["2200 · Sales tax", "—", "$1,965.08"]],
        total: ["Total", "$30,037.58", "$30,037.58"]
      },
      {
        sap: "F-28", b1: "ORCT", task: "Incoming payment",
        outcome: "Match cash received to a customer invoice.",
        label: "Cash receipt", status: "Paid in full", title: "$0 outstanding",
        caption: "Customer account · March 2026",
        columns: ["Date", "Document", "Amount"],
        rows: [["Mar 19", "US-INV-2026-0001", "$30,037.58"], ["Mar 27", "RCPT-US-0001", "−$30,037.58"]],
        total: ["Balance", "", "$0.00"]
      }
    ]
  },
  {
    name: "Material planning", codes: "MD04 · MD05", record: "Q1 2027",
    stages: [
      {
        sap: "MD04", b1: "ORCM", task: "Stock and requirements",
        outcome: "See how a shortage becomes a planned order.",
        label: "Shortage", status: "Planned order", title: "9 to make, 2 in reserve",
        caption: "Stock and requirements · VT-MCR-600-ATEX",
        columns: ["Date", "Activity", "Change", "Available"],
        rows: [["Jan 5", "On hand", "—", "5"], ["Feb 10", "Sales order", "−12", "−7"], ["Feb 10", "Planned order", "+9", "2"]]
      },
      {
        sap: "MD05", b1: "MRP scenario", task: "MRP exceptions",
        outcome: "Review a proposal to cancel a surplus order.",
        label: "Surplus", status: "Cancellation proposed", title: "248.40 m left without the delivery",
        caption: "Purchase order · PO-OPEN-CU-Q1",
        columns: ["Stock in metres", "Keep order", "Cancel"],
        rows: [["On hand", "372.00", "372.00"], ["Jan 19 delivery", "+200.00", "—"], ["Feb 2 usage", "−123.60", "−123.60"]],
        total: ["Projected", "448.40", "248.40"]
      }
    ]
  },
  {
    name: "Financial close", codes: "FAGLB03 · F.01", record: "FY2026",
    stages: [
      {
        sap: "MBEW", b1: "OITM", task: "Inventory valuation",
        outcome: "Compare stock values with the general ledger.",
        label: "Inventory", status: "Reconciled", title: "No difference in any currency",
        caption: "Inventory reconciliation · Dec 31, 2026",
        columns: ["Company", "Stock", "Ledger", "Gap"],
        rows: [["US01 · USD", "89,907.54", "89,907.54", "0.00"], ["DE01 · EUR", "17,960.00", "17,960.00", "0.00"], ["MX01 · MXN", "408,805.66", "408,805.66", "0.00"]]
      },
      {
        sap: "FAGLB03 · F.01", b1: "Trial balance", task: "Account balances",
        outcome: "Check debits and credits in three currencies.",
        label: "Trial balance", status: "Balanced", title: "Debits equal credits in all three companies",
        caption: "Trial balance · Dec 31, 2026",
        columns: ["Company", "Debits", "Credits"],
        rows: [["US01 · USD", "5,191,496.71", "5,191,496.71"], ["DE01 · EUR", "2,793,437.90", "2,793,437.90"], ["MX01 · MXN", "25,059,794.49", "25,059,794.49"]]
      },
      {
        sap: "CXCD", b1: "", task: "Group consolidation",
        outcome: "Inspect the impact of intercompany eliminations.",
        label: "Consolidation", status: "Balanced", title: "9 intercompany eliminations",
        caption: "Consolidated balance sheet · Dec 31, 2026",
        columns: ["Group total", "USD"],
        rows: [["Assets", "$5,132,108.43"], ["Liabilities and equity", "$5,132,108.43"]],
        total: ["Difference", "$0.00"]
      }
    ]
  }
];

export const screens = [
  {
    id: "books",
    file: "fl-books-checkbook.webp",
    name: "Books",
    code: "Checkbook & Tax",
    aliases: ["checkbook", "coa", "pnl", "journal", "acdoca", "faglb03", "f.01", "fb03", "fs00", "ob52"],
    caption: "Calm Books-focused checkbook register ($56,569.10 running balance), quick checks, deposits, transfers, and OFX/QBO/CSV bank imports.",
    alt: "Books Checkbook & Bank for Cedar Ridge Orchard & Cider Mill LLC showing 1100 Farm Checking with $56,569.10 running balance, + Write Check, + Record Deposit, + Transfer, and Upload OFX / QBO / CSV.",
    links: [
      { label: "Chart of Accounts (69)", file: "fl-books-coa.webp" },
      { label: "Cash-Basis P&L", file: "fl-books-pnl.webp" }
    ],
    focus: [0.5, 0.52],
    icon: "M4 5h16v16H4zM8 3v4m8-4v4M4 10h16m-11 5 2 2 4-4"
  },
  {
    id: "sales",
    file: "fl-sales-orders-top.webp",
    name: "Sales Orders",
    code: "Orders & Quotes",
    aliases: ["availability", "va01", "vl01n", "vf01", "va21", "co09", "f-28", "configurator", "cu50"],
    caption: "Multi-line customer sales orders ($26,730.00 backlog), 1-click Ship & Edit, and plain-English department blocker banners.",
    alt: "Sales Orders & Quotes showing 2 open orders ($26,730.00 backlog), requested ship dates, 1-click Ship and Edit controls, and plain-English Sales and Operations readiness alerts.",
    links: [
      { label: "Order Detail & Notes", file: "fl-sales-orders.webp" },
      { label: "3D Configurator", file: "fl-sales-configurator.webp" }
    ],
    focus: [0.5, 0.52],
    icon: "M6 6h15l-1.5 9h-12zM6 6l-1-3H2m7 16a1 1 0 1 0 0 2 1 1 0 0 0 0-2m9 0a1 1 0 1 0 0 2 1 1 0 0 0 0-2"
  },
  {
    id: "stock",
    file: "fl-bom-stock-shelf.webp",
    name: "Parts & Stock",
    code: "Stock on Shelf",
    aliases: ["inventory", "matdoc", "mmbe", "mb51", "mbew", "bom"],
    caption: "Plain-English Parts & Stock on Shelf with On Hand, On Order, Reorder points, live shelf value, and 1-click Receive, Adjust, or Order.",
    alt: "Parts & Stock on Shelf showing 4 active parts tracked in a clean 6-column table with On Hand, On Order, Reorder, Status, and Receive/Adjust/Order actions plus Stock Summary in the right-side Properties Inspector.",
    focus: [0.52, 0.48],
    icon: "M21 7l-9-5-9 5v10l9 5 9-5zM3 7l9 5 9-5M12 12v10"
  },
  {
    id: "purchasing",
    file: "fl-ops-purchasing.webp",
    name: "Purchasing",
    code: "POs & Receiving",
    aliases: ["me21n", "migo", "miro", "fbl1n", "po", "requisitions"],
    caption: "Order stock parts, shop supplies, or outside services from suppliers with promise dates, requisitions, and 1-click Receive, Reschedule, or Cancel.",
    alt: "Purchasing & Purchase Orders showing open PO-MH-5001 ($1,920.00 from Great Lakes Forgings GmbH for 40 Ductile Iron Valve Body Castings) with Receive, Reschedule, Cancel actions and Purchase Requisitions below.",
    focus: [0.52, 0.48],
    icon: "M9 5H7a2 2 0 0 0-2 2v12a2 2 0 0 0 2 2h10a2 2 0 0 0 2-2V7a2 2 0 0 0-2-2h-2M9 5a2 2 0 0 1 2-2h2a2 2 0 0 1 2 2v2H9zM9 12h6m-6 4h4"
  },
  {
    id: "workorders",
    file: "fl-ops-workorders.webp",
    name: "Work Orders",
    code: "Shop & Costing",
    aliases: ["co01", "co11n", "co27", "mes", "shop"],
    caption: "Run shop work orders with due dates, Setup/Run or unattended spindle clocking, Kit, Edit Components, Complete, and live quoted-vs-actual job costing.",
    alt: "Work Orders & Shop showing WO-MH-3001 due 2026-12-19 with Setup/Run clocking, Unattended Spindle, Kit, Edit Components, Confirm, Complete, Reschedule, and live Quoted-vs-Actual Job Costing Sheet.",
    focus: [0.5, 0.48],
    icon: "M14.7 6.3a1 1 0 0 0 0 1.4l1.6 1.6a1 1 0 0 0 1.4 0l3.77-3.77a6 6 0 0 1-7.94 7.94l-6.91 6.91a2.12 2.12 0 0 1-3-3l6.91-6.91a6 6 0 0 1 7.94-7.94z"
  },
  {
    id: "enterprise",
    file: "fl-enterprise-cm25.webp",
    name: "Enterprise & SAP",
    code: "MD04 · CM25 · SAP",
    aliases: ["planning", "compliance", "md04", "md05", "md07", "md01n", "cm25", "cxcd", "drc", "sap"],
    caption: "Outgrowing QuickBooks or running alongside SAP? Dense Dark finite-capacity CM25 dispatch, multi-plant MRP II, What-If forks, and optional SAP HANA comparison.",
    alt: "Planning (MD04 / MD07 / CM25 APS) in Dense Dark mode showing finite-capacity work centers WC-ASM-01 and WC-CNC-5X with Rush Expedite, Scheduled Job, and Persistent PM Breakdown lanes.",
    focus: [0.5, 0.5],
    icon: "M3 4v16h18M7 15h5m-5-5h10M7 5h14"
  }
];

const root = document.getElementById("erp-workflows");
const params = new URLSearchParams(location.search);
const search = document.getElementById("sample-search");
const transaction = params.get("sap")?.trim().toUpperCase();
const requestedScreen = params.get("screen")?.trim().toLowerCase();
const initialScreen = screens.find(s => {
  if (requestedScreen && (s.id === requestedScreen || s.aliases?.includes(requestedScreen))) return true;
  if (!transaction) return false;
  const codeTokens = s.code.toUpperCase().split(" · ");
  const aliasTokens = (s.aliases || []).map(a => a.toUpperCase());
  return codeTokens.includes(transaction) || aliasTokens.includes(transaction);
});
const screenUrl = screen => new URL("./images/erp/" + screen.file, import.meta.url).href;
const fileUrl = file => new URL("./images/erp/" + file, import.meta.url).href;
const icon = path => `<svg width="19" height="19" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round" aria-hidden="true"><path d="${path}"/></svg>`;
const shot = root.querySelector("img");
const frame = document.createElement("div");
frame.className = "wf-tour";
frame.innerHTML = `
  <div class="wf-screens" role="group" aria-label="Daily workflows and enterprise views">
    ${screens.map(s => `<button type="button">${icon(s.icon)}${s.name}</button>`).join("")}
  </div>
  <figure>
    <button class="wf-image" type="button" aria-haspopup="dialog" aria-describedby="wf-caption"></button>
    <figcaption id="wf-caption">
      <div class="wf-caption-main">
        <span aria-live="polite" aria-atomic="true"><b></b><span></span></span>
        <div class="wf-sublinks" hidden></div>
      </div>
      <button class="wf-zoom" type="button" aria-haspopup="dialog" aria-label="Enlarge screenshot">
        ${icon("M4 9V4h5m6 0h5v5m0 6v5h-5m-6 0H4v-5")}<span>Enlarge</span>
      </button>
    </figcaption>
  </figure>
  <dialog aria-labelledby="wf-full-title">
    <div class="wf-tools">
      <strong id="wf-full-title"></strong>
      <button type="button" class="wf-scale" aria-pressed="false">Actual size</button>
      <form method="dialog"><button aria-label="Close screenshot" autofocus>${icon("M5 5l14 14M5 19 19 5")}</button></form>
    </div>
    <div class="wf-pan"><img alt=""></div>
  </dialog>`;
root.replaceChildren(frame);
const imageButton = frame.querySelector(".wf-image");
imageButton.append(shot);
const controls = [...frame.querySelectorAll(".wf-screens button")];
const sublinksBox = frame.querySelector(".wf-sublinks");
const viewer = frame.querySelector("dialog");
const scale = viewer.querySelector(".wf-scale");
const pan = viewer.querySelector(".wf-pan");
let selected;

function chooseScreen(screen) {
  selected = screen;
  controls.forEach((button, i) => button.setAttribute("aria-pressed", screens[i] === screen));
  if (shot.src !== screenUrl(screen)) shot.src = screenUrl(screen);
  shot.alt = screen.alt;
  imageButton.setAttribute("aria-label", "Enlarge " + screen.name + " screenshot");
  frame.querySelector("figcaption b").textContent = screen.code;
  frame.querySelector("figcaption span span").textContent = screen.caption;
  if (screen.links?.length) {
    sublinksBox.hidden = false;
    sublinksBox.innerHTML = screen.links
      .map(l => `<a class="wf-sublink" href="${fileUrl(l.file)}">${l.label} ↗</a>`)
      .join("");
  } else {
    sublinksBox.hidden = true;
    sublinksBox.innerHTML = "";
  }
}

function linkSelection(key, value, hash) {
  if (!search) return;
  const url = new URL(location.href);
  url.searchParams.delete(key === "sap" ? "screen" : "sap");
  url.searchParams.set(key, value);
  url.hash = hash;
  history.replaceState(history.state, "", url);
}

controls.forEach((button, i) => button.addEventListener("click", () => {
  chooseScreen(screens[i]);
  records.open = false;
  linkSelection("screen", selected.id, root.id);
}));
chooseScreen(initialScreen || screens[0]);

function sizeImage(actual) {
  scale.setAttribute("aria-pressed", actual);
  scale.textContent = actual ? "Fit screen" : "Actual size";
  pan.classList.toggle("wf-actual", actual);
  pan.scrollLeft = pan.scrollWidth * selected.focus[0] - pan.clientWidth / 2;
  pan.scrollTop = pan.scrollHeight * selected.focus[1] - pan.clientHeight / 2;
}

function enlarge() {
  viewer.querySelector("strong").textContent = selected.name + " · " + selected.code;
  const full = pan.querySelector("img");
  full.src = shot.src;
  full.alt = shot.alt;
  viewer.showModal();
  const smaller = viewer.clientWidth < shot.naturalWidth || window.innerHeight * 0.94 - 64 < shot.naturalHeight;
  scale.hidden = !smaller;
  sizeImage(smaller && viewer.clientWidth < 700);
}
imageButton.addEventListener("click", enlarge);
frame.querySelector(".wf-zoom").addEventListener("click", enlarge);
scale.addEventListener("click", () => sizeImage(!pan.classList.contains("wf-actual")));
viewer.addEventListener("click", event => {
  if (event.target === viewer) viewer.close();
});

const records = document.createElement("details");
records.id = "erp-records";
root.append(records);
const flowButtons = (items, active) => items.map((item, i) =>
  `<button type="button" aria-pressed="${i === active}">${item.label ?? item.name}${item.codes ? `<small>${item.codes}</small>` : ""}</button>`
).join("");
const flowRow = ([label, ...values]) =>
  `<tr><th scope="row">${label}</th>${values.map(v => `<td>${v}</td>`).join("")}</tr>`;

records.innerHTML = `
  <summary>Explore sample transactions</summary>
  <div class="wf-menu" role="group" aria-label="Workflow and related SAP transactions"></div>
  <div class="wf-browse">
    <span class="wf-record"></span>
    <div class="wf-stages" role="group" aria-label="Records to compare"></div>
  </div>
  <div class="wf-detail" aria-live="polite" aria-atomic="true"></div>`;
const menu = root.querySelector(".wf-menu");
const stages = root.querySelector(".wf-stages");
const detail = root.querySelector(".wf-detail");
const positions = workflows.map(flow => flow.initial ?? 0);
let current = 0;
if (transaction) {
  for (const [i, flow] of workflows.entries()) {
    const j = flow.stages.findIndex(stage => [stage.sap, stage.b1].some(codes => codes.split(" · ").includes(transaction)));
    if (j >= 0) {
      current = i;
      positions[i] = j;
      records.open = true;
      records.querySelector("summary").textContent = "Sample transactions · " + flow.stages[j].sap;
      break;
    }
  }
}

menu.innerHTML = flowButtons(workflows, current);

function showRecord() {
  const stage = workflows[current].stages[positions[current]];
  const { status, title, caption, columns, rows, total } = stage;
  detail.classList.toggle("wf-blocked", Boolean(stage.blocked));
  detail.innerHTML = `
    <div class="wf-reason">
      <span class="wf-status">${status}</span>
      <h3>${title}</h3>
    </div>
    <table>
      <caption>${caption}</caption>
      <thead><tr>${columns.map(c => `<th scope="col">${c}</th>`).join("")}</tr></thead>
      <tbody>${rows.map(flowRow).join("")}</tbody>
      ${total ? `<tfoot>${flowRow(total)}</tfoot>` : ""}
    </table>`;
}

function showWorkflow() {
  const flow = workflows[current];
  root.querySelector(".wf-record").textContent = "VoltTrack sample · " + flow.record.replaceAll("-", "‑");
  stages.innerHTML = flowButtons(flow.stages, positions[current]);
  stages.hidden = flow.stages.length < 2;
  showRecord();
}

function listen(group, choose) {
  group.addEventListener("click", event => {
    const button = event.target.closest("button");
    if (!button || button.getAttribute("aria-pressed") === "true") return;
    group.querySelector('[aria-pressed="true"]').setAttribute("aria-pressed", "false");
    button.setAttribute("aria-pressed", "true");
    choose(Array.from(group.children).indexOf(button));
    const code = workflows[current].stages[positions[current]].sap;
    records.querySelector("summary").textContent = "Sample transactions · " + code;
    linkSelection("sap", code.split(" ")[0], records.id);
  });
}

listen(menu, index => {
  current = index;
  showWorkflow();
});
listen(stages, index => {
  positions[current] = index;
  showRecord();
});
showWorkflow();

function revealSection() {
  if (location.hash === "#erp-run") {
    const run = document.getElementById("erp-run");
    if (run) run.open = true;
  } else if (location.hash === "#crosswalk") {
    search?.focus({ preventScroll: true });
  } else if (location.hash === "#erp-records" || (records.open && location.hash === "#erp-workflows")) {
    records.open = true;
    records.scrollIntoView();
  }
}
window.addEventListener("hashchange", revealSection);
revealSection();
