// Replays of VoltTrack FY2026 sample records, with SAP transaction codes for orientation.
// Source: crates/volttrack-sim/src/sim.rs, server.sqlite journal entries and the MD04 report.
const workflows = [
  {
    name: "Purchasing", codes: "ME21N · MIGO · MIRO", record: "PO-US-2026-001", initial: 1,
    stages: [
      {
        label: "Order & receipts", status: "Received in full", title: "Did both deliveries arrive?",
        text: "The buyer ordered 20 small steel drums at $490 each and 10 large ones at $720 each. Two deliveries filled the $17,000 order.",
        caption: "Goods receipts · January 2026",
        columns: ["Steel drums", "Ordered", "Jan 18", "Jan 22"],
        rows: [["600 mm", "20", "12", "8"], ["800 mm", "10", "6", "4"]],
        total: ["Units", "30", "18", "12"]
      },
      {
        label: "Original invoice", status: "Invoice blocked", blocked: true, title: "Why was this invoice blocked?",
        text: "All 30 drums arrived, but the bill was $2,100 over the order. Bomcad matched the invoice against the order and receipts. Both unit prices exceeded the 2% limit.",
        caption: "Three-way match · Jan 23, 2026",
        columns: ["Received", "Order", "Invoice", "Over"],
        rows: [["20 × 600 mm", "$9,800", "$11,000", "$1,200"], ["10 × 800 mm", "$7,200", "$8,100", "$900"]],
        total: ["Total", "$17,000", "$19,100", "$2,100"]
      },
      {
        label: "Corrected invoice", status: "Invoice posted", title: "Why did $17,100 pass?",
        text: "The supplier lowered the prices to $495 and $720. The extra $5 on each of the 20 smaller drums fell within tolerance. Bomcad posted $100 to price variance.",
        caption: "Invoice journal · Jan 24, 2026",
        columns: ["Account", "Debit", "Credit"],
        rows: [["2110 · GR/IR clearing", "$17,000", "—"], ["5100 · Price variance", "$100", "—"], ["2100 · Accounts payable", "—", "$17,100"]],
        total: ["Total", "$17,100", "$17,100"]
      },
      {
        label: "Payment", status: "Paid in full", title: "How much did we pay?",
        text: "The January 26 payment cleared the $17,100 payable. The supplier invoice has no outstanding balance.",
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
        label: "Order & delivery", status: "Shipped in full", title: "What did the customer order?",
        text: "Midwest Intermodal ordered three cable reels at a 5% discount. The warehouse shipped all three on March 18 and recorded a serial number for each one.",
        caption: "Sales order · Mar 14, 2026",
        columns: ["Order line", "Per unit", "3 units"],
        rows: [["List price", "$9,850.00", "$29,550.00"], ["Discount", "−$492.50", "−$1,477.50"]],
        total: ["Net sales", "$9,357.50", "$28,072.50"]
      },
      {
        label: "Billing", status: "Invoice posted", title: "How much does the customer owe?",
        text: "Bomcad added $1,965.08 in sales tax and posted a receivable due April 18. Revenue and tax went to separate accounts.",
        caption: "Customer invoice · US-INV-2026-0001",
        columns: ["Account", "Debit", "Credit"],
        rows: [["1200 · Receivables", "$30,037.58", "—"], ["4000 · Revenue", "—", "$28,072.50"], ["2200 · Sales tax", "—", "$1,965.08"]],
        total: ["Total", "$30,037.58", "$30,037.58"]
      },
      {
        label: "Cash receipt", status: "Paid in full", title: "Is the invoice still open?",
        text: "The March 27 receipt cleared the entire invoice. The order, shipment, invoice and payment each have a reference you can trace.",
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
        label: "Shortage", status: "Planned order", title: "How many should we make?",
        text: "A customer needs 12 units by February 10. Five are in stock. Bomcad proposes making nine to fill the order and keep two in reserve.",
        caption: "Stock and requirements · VT-MCR-600-ATEX",
        columns: ["Date", "Activity", "Change", "Available"],
        rows: [["Jan 5", "On hand", "—", "5"], ["Feb 10", "Sales order", "−12", "−7"], ["Feb 10", "Planned order", "+9", "2"]]
      },
      {
        label: "Surplus", status: "Cancellation proposed", title: "Do we still need this delivery?",
        text: "The plan flags a 200 m order for copper busbar. Cancelling it would leave 248.40 m after planned use, well above the 40 m safety stock.",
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
        label: "Inventory", status: "Reconciled", title: "Does inventory agree with the ledger?",
        text: "At year-end, the stock records match the general ledger in each company’s own currency. The three balances stay separate.",
        caption: "Inventory reconciliation · Dec 31, 2026",
        columns: ["Company", "Stock", "Ledger", "Gap"],
        rows: [["US01 · USD", "89,907.54", "89,907.54", "0.00"], ["DE01 · EUR", "17,960.00", "17,960.00", "0.00"], ["MX01 · MXN", "408,805.66", "408,805.66", "0.00"]]
      },
      {
        label: "Trial balance", status: "Balanced", title: "Do debits equal credits?",
        text: "All twelve periods are closed. Each company’s trial balance nets to zero before the group translates the results into US dollars.",
        caption: "Trial balance · Dec 31, 2026",
        columns: ["Company", "Debits", "Credits"],
        rows: [["US01 · USD", "5,191,496.71", "5,191,496.71"], ["DE01 · EUR", "2,793,437.90", "2,793,437.90"], ["MX01 · MXN", "25,059,794.49", "25,059,794.49"]]
      },
      {
        label: "Consolidation", status: "Balanced", title: "What did the group eliminate?",
        text: "Nine intercompany eliminations removed $132,128.92 in internal revenue and $54,250 in reciprocal receivables and payables.",
        caption: "Consolidated balance sheet · Dec 31, 2026",
        columns: ["Group total", "USD"],
        rows: [["Assets", "$5,132,108.43"], ["Liabilities and equity", "$5,132,108.43"]],
        total: ["Difference", "$0.00"]
      }
    ]
  }
];

const root = document.getElementById("erp-workflows");
const flowButtons = (items, active) => items.map((item, i) =>
  `<button type="button" aria-pressed="${i === active}">${item.label ?? item.name}${item.codes ? `<small>${item.codes}</small>` : ""}</button>`
).join("");
const flowRow = ([label, ...values]) =>
  `<tr><th scope="row">${label}</th>${values.map(v => `<td>${v}</td>`).join("")}</tr>`;

root.innerHTML = `
  <div class="wf-menu" role="group" aria-label="Workflow and related SAP transactions">${flowButtons(workflows, 0)}</div>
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

function showRecord() {
  const stage = workflows[current].stages[positions[current]];
  const { status, title, text, caption, columns, rows, total } = stage;
  detail.classList.toggle("wf-blocked", Boolean(stage.blocked));
  detail.innerHTML = `
    <div class="wf-reason">
      <span class="wf-status">${status}</span>
      <h3>${title}</h3>
      <p>${text}</p>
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
