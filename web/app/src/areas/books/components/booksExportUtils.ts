import { formatMoney, parseDecimal, triggerBlobDownload } from "../../../lib/format";
import type { JournalEntryView } from "../../../types/domain";

export type JournalEntryWithHumanDesc = JournalEntryView & {
  display_description?: string | null;
};

export function humanizeKnownTokens(text: string): string {
  return text
    .replace(/\bundyed_off_road_diesel\b/gi, "off-road diesel")
    .replace(/\bdyed_off_road_diesel\b/gi, "dyed off-road diesel")
    .replace(/\boff_road_diesel\b/gi, "off-road diesel")
    .replace(/\boff_road_gasoline\b/gi, "off-road gasoline")
    .replace(/\bundyed_kerosene\b/gi, "undyed kerosene")
    .replace(/\blpg_off_road\b/gi, "off-road LPG");
}

/**
 * Returns the backend-humanized description when available, falling back cleanly
 * to `entry.description` or a readable fallback label.
 */
export function getHumanEntryDescription(entry: JournalEntryWithHumanDesc): string {
  const display =
    typeof entry.display_description === "string" && entry.display_description.trim().length > 0
      ? entry.display_description.trim()
      : "";
  if (display) return humanizeKnownTokens(display);
  const raw = typeof entry.description === "string" ? entry.description.trim() : "";
  return raw ? humanizeKnownTokens(raw) : "Journal Entry";
}

function escapeCsvCell(value: string | number | null | undefined): string {
  const s = value == null ? "" : String(value);
  if (/[",\r\n]/.test(s)) {
    return `"${s.replace(/"/g, '""')}"`;
  }
  return s;
}

export function exportRowsToCsv(
  filename: string,
  headers: string[],
  rows: Array<Array<string | number | null | undefined>>,
): void {
  const lines = [
    headers.map(escapeCsvCell).join(","),
    ...rows.map((r) => r.map(escapeCsvCell).join(",")),
  ];
  const blob = new Blob([lines.join("\r\n") + "\r\n"], { type: "text/csv;charset=utf-8" });
  triggerBlobDownload(blob, filename);
}

function escapeHtml(text: string): string {
  return text
    .replace(/&/g, "&amp;")
    .replace(/</g, "&lt;")
    .replace(/>/g, "&gt;")
    .replace(/"/g, "&quot;");
}

export function printLedgerTable(options: {
  title: string;
  subtitle?: string;
  headers: string[];
  rows: string[][];
  rightAlignCols?: number[];
}): boolean {
  if (typeof window === "undefined" || typeof document === "undefined") return false;
  const rightSet = new Set(options.rightAlignCols ?? []);
  const headerHtml = options.headers
    .map(
      (h, idx) =>
        `<th style="${rightSet.has(idx) ? "text-align:right;" : "text-align:left;"}">${escapeHtml(h)}</th>`,
    )
    .join("");
  const rowsHtml = options.rows
    .map(
      (row) =>
        `<tr>${row
          .map(
            (cell, idx) =>
              `<td style="${rightSet.has(idx) ? "text-align:right;font-variant-numeric:tabular-nums;" : ""}${idx === 0 ? "white-space:nowrap;" : ""}">${escapeHtml(cell)}</td>`,
          )
          .join("")}</tr>`,
    )
    .join("");

  const docHtml = `<!doctype html>
<html>
<head>
  <meta charset="utf-8" />
  <title>${escapeHtml(options.title)}</title>
  <style>
    body { font-family: -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; color: #0a2540; margin: 24px; }
    h1 { font-size: 18px; margin: 0 0 4px; }
    p { font-size: 12px; color: #596779; margin: 0 0 16px; }
    table { width: 100%; border-collapse: collapse; font-size: 11px; }
    th, td { border-bottom: 1px solid #e2e8f0; padding: 6px 8px; vertical-align: top; }
    th { background: #f6f8fa; font-weight: 600; }
    @media print { body { margin: 12px; } }
  </style>
</head>
<body>
  <h1>${escapeHtml(options.title)}</h1>
  ${options.subtitle ? `<p>${escapeHtml(options.subtitle)}</p>` : ""}
  <table>
    <thead><tr>${headerHtml}</tr></thead>
    <tbody>${rowsHtml}</tbody>
  </table>
</body>
</html>`;

  try {
    const iframe = document.createElement("iframe");
    iframe.style.position = "fixed";
    iframe.style.width = "0";
    iframe.style.height = "0";
    iframe.style.border = "0";
    iframe.style.visibility = "hidden";
    document.body.appendChild(iframe);
    const frameDoc = iframe.contentWindow?.document;
    if (frameDoc) {
      frameDoc.open();
      frameDoc.write(docHtml);
      frameDoc.close();
      iframe.contentWindow?.focus();
      iframe.contentWindow?.print();
      window.setTimeout(() => iframe.remove(), 1500);
      return true;
    }
    iframe.remove();
  } catch {
    // Fallback to popup without `noopener,noreferrer`.
  }

  const win = window.open("", "_blank", "width=1024,height=760");
  if (!win) {
    window.print();
    return false;
  }
  win.document.open();
  win.document.write(docHtml);
  win.document.close();
  win.focus();
  win.print();
  return true;
}

export function formatEntryAmountSummary(entry: JournalEntryView): string {
  const dr = parseDecimal(entry.total_debit);
  return formatMoney(dr);
}

/**
 * IRS Schedule F (Form 1040) tax line catalog (Lines 1a–32) plus standard Balance Sheet &
 * Schedule C / 1120 lines for Chart of Accounts tax mapping.
 */
export const SCHEDULE_F_TAX_LINES: Array<{ value: string; label: string; group: string }> = [
  // Schedule F Income (Part I, Cash Method)
  { value: "Schedule F Line 1a", label: "Schedule F Line 1a — Sales of livestock/items bought for resale", group: "Schedule F Income" },
  { value: "Schedule F Line 1b", label: "Schedule F Line 1b — Cost or other basis of livestock/items bought for resale", group: "Schedule F Income" },
  { value: "Schedule F Line 2", label: "Schedule F Line 2 — Sales of livestock, produce, grains & products you raised", group: "Schedule F Income" },
  { value: "Schedule F Line 3a", label: "Schedule F Line 3a — Cooperative distributions (Form 1099-PATR)", group: "Schedule F Income" },
  { value: "Schedule F Line 3b", label: "Schedule F Line 3b — Taxable cooperative distributions", group: "Schedule F Income" },
  { value: "Schedule F Line 4a", label: "Schedule F Line 4a — Agricultural program payments (USDA / FSA)", group: "Schedule F Income" },
  { value: "Schedule F Line 5a", label: "Schedule F Line 5a — CCC loans reported under election (IRC §77)", group: "Schedule F Income" },
  { value: "Schedule F Line 5b", label: "Schedule F Line 5b — CCC loans forfeited", group: "Schedule F Income" },
  { value: "Schedule F Line 6a", label: "Schedule F Line 6a — Crop insurance proceeds & federal crop disaster payments", group: "Schedule F Income" },
  { value: "Schedule F Line 7", label: "Schedule F Line 7 — Custom hire (machine work) income", group: "Schedule F Income" },
  { value: "Schedule F Line 8", label: "Schedule F Line 8 — Other farm income (including fuel tax credits)", group: "Schedule F Income" },

  // Schedule F Expenses (Part II, Lines 10–32)
  { value: "Schedule F Line 10", label: "Schedule F Line 10 — Car and truck expenses", group: "Schedule F Expenses" },
  { value: "Schedule F Line 11", label: "Schedule F Line 11 — Chemicals", group: "Schedule F Expenses" },
  { value: "Schedule F Line 12", label: "Schedule F Line 12 — Conservation expenses", group: "Schedule F Expenses" },
  { value: "Schedule F Line 13", label: "Schedule F Line 13 — Custom hire (machine work)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 14", label: "Schedule F Line 14 — Depreciation and Section 179 expense", group: "Schedule F Expenses" },
  { value: "Schedule F Line 15", label: "Schedule F Line 15 — Employee benefit programs", group: "Schedule F Expenses" },
  { value: "Schedule F Line 16", label: "Schedule F Line 16 — Feed", group: "Schedule F Expenses" },
  { value: "Schedule F Line 17", label: "Schedule F Line 17 — Fertilizers and lime", group: "Schedule F Expenses" },
  { value: "Schedule F Line 18", label: "Schedule F Line 18 — Freight and trucking", group: "Schedule F Expenses" },
  { value: "Schedule F Line 19", label: "Schedule F Line 19 — Gasoline, fuel, and oil", group: "Schedule F Expenses" },
  { value: "Schedule F Line 20", label: "Schedule F Line 20 — Insurance (other than health)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 21a", label: "Schedule F Line 21a — Interest: Mortgage (paid to banks, etc.)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 21b", label: "Schedule F Line 21b — Interest: Other (operating LOC / equipment)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 22", label: "Schedule F Line 22 — Labor hired (less employment credits)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 23", label: "Schedule F Line 23 — Pension and profit-sharing plans", group: "Schedule F Expenses" },
  { value: "Schedule F Line 24a", label: "Schedule F Line 24a — Rent or lease: Vehicles, machinery, equipment", group: "Schedule F Expenses" },
  { value: "Schedule F Line 24b", label: "Schedule F Line 24b — Rent or lease: Other (land, animals, etc.)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 25", label: "Schedule F Line 25 — Repairs and maintenance", group: "Schedule F Expenses" },
  { value: "Schedule F Line 26", label: "Schedule F Line 26 — Seeds and plants", group: "Schedule F Expenses" },
  { value: "Schedule F Line 27", label: "Schedule F Line 27 — Storage and warehousing", group: "Schedule F Expenses" },
  { value: "Schedule F Line 28", label: "Schedule F Line 28 — Supplies", group: "Schedule F Expenses" },
  { value: "Schedule F Line 29", label: "Schedule F Line 29 — Taxes (property & payroll)", group: "Schedule F Expenses" },
  { value: "Schedule F Line 30", label: "Schedule F Line 30 — Utilities", group: "Schedule F Expenses" },
  { value: "Schedule F Line 31", label: "Schedule F Line 31 — Veterinary, breeding, and medicine", group: "Schedule F Expenses" },
  { value: "Schedule F Line 32", label: "Schedule F Line 32 — Other farm expenses (drying, checkoff, accounting)", group: "Schedule F Expenses" },

  // Standard Balance Sheet & General Business Tax Lines
  { value: "Balance Sheet — Current Asset", label: "Balance Sheet — Current Asset (Cash / Bank / AR / Inventory)", group: "Balance Sheet & General" },
  { value: "Balance Sheet — Fixed Asset", label: "Balance Sheet — Fixed Asset / Breeding Livestock (Form 4562)", group: "Balance Sheet & General" },
  { value: "Balance Sheet — Current Liability", label: "Balance Sheet — Current Liability (AP / Card / LOC / Payroll Tax)", group: "Balance Sheet & General" },
  { value: "Balance Sheet — Long-Term Liability", label: "Balance Sheet — Long-Term Liability (Equipment / Real Estate Loan)", group: "Balance Sheet & General" },
  { value: "Balance Sheet — Owner Equity", label: "Balance Sheet — Owner's Equity / Draws / Retained Earnings", group: "Balance Sheet & General" },
  { value: "Schedule C — Gross Receipts", label: "Schedule C Line 1 — Gross Receipts or Sales", group: "Balance Sheet & General" },
  { value: "Schedule C — Cost of Goods Sold", label: "Schedule C Part III — Cost of Goods Sold", group: "Balance Sheet & General" },
  { value: "Schedule C — Operating Expense", label: "Schedule C Part II — General Operating Expense", group: "Balance Sheet & General" },
  { value: "Form 4797 — Asset Sale / Cull", label: "Form 4797 — Sale of Business Property / Breeding Livestock", group: "Balance Sheet & General" },
];

export const ACCOUNT_ROLE_OPTIONS: Array<{ value: string; label: string }> = [
  { value: "bank", label: "Bank / Checking / Savings" },
  { value: "undeposited_funds", label: "Undeposited Funds (1120)" },
  { value: "processor_clearing", label: "Processor Clearing" },
  { value: "receivable", label: "Accounts Receivable" },
  { value: "inventory", label: "Inventory" },
  { value: "subcontractor_inventory", label: "Subcontractor Inventory" },
  { value: "fixed_asset", label: "Fixed Asset / Livestock" },
  { value: "contra_asset", label: "Accumulated Depreciation (Contra Asset)" },
  { value: "payable", label: "Accounts Payable" },
  { value: "receipt_clearing", label: "Receipt Clearing (GR/IR)" },
  { value: "credit_card", label: "Credit Card" },
  { value: "operating_loc", label: "Operating Line of Credit" },
  { value: "loan_payable", label: "Loan Payable" },
  { value: "deferred_revenue", label: "Customer Deposits / Deferred Revenue" },
  { value: "payroll_liability", label: "Payroll Tax Liability" },
  { value: "tax_payable", label: "Sales / Tax Payable" },
  { value: "equity", label: "Owner's Equity / Draws" },
  { value: "revenue", label: "Sales / Farm Income" },
  { value: "patronage_income", label: "Co-op Patronage Dividends (1099-PATR)" },
  { value: "form4797_sec1231", label: "Form 4797 Part I (Sec. 1231 Gain/Loss)" },
  { value: "form4797_sec1245", label: "Form 4797 Part III (Sec. 1245 Recapture)" },
  { value: "cogs", label: "Cost of Goods / Direct Inputs" },
  { value: "warranty_rma", label: "Warranty / RMA Expense" },
  { value: "variance", label: "Manufacturing / Purchase Price Variance" },
  { value: "cost_absorption", label: "Labor / Overhead Absorption" },
  { value: "payroll", label: "Payroll & Wages Expense" },
  { value: "depreciation", label: "Depreciation Expense" },
  { value: "loan_interest", label: "Operating / Loan Interest Expense" },
  { value: "mortgage_interest", label: "Mortgage Interest Expense" },
  { value: "fuel", label: "Fuel & Oil (Form 4136)" },
  { value: "contractors1099", label: "Contractors / Custom Hire (1099)" },
  { value: "fx_realized", label: "Realized FX Gain / Loss" },
  { value: "fx_unrealized", label: "Unrealized FX Gain / Loss" },
  { value: "expense", label: "Operating Expense" },
  { value: "other", label: "Other" },
];
