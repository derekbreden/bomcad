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

const COMPOUND_KEY_RE = /\b[A-Z][A-Z0-9_-]*::[A-Z0-9_-]*/g;
const INTERNAL_DOC_ID_SRC =
  "(?:PAY-)?(?:LPAY|LOAN|GTKT|GDEP|FUEL|BILL|INV|PATR|PAY|OPEN|JE|AP|AR|RCP|CTR|CSL|BIN)(?:-[A-Z0-9]+){2,}";

const PAREN_INTERNAL_ID_RE = new RegExp(`\\s*\\(\\s*${INTERNAL_DOC_ID_SRC}\\s*\\)`, "g");
const DASH_INTERNAL_ID_RE = new RegExp(
  `(?:\\s+[—–-]\\s*|\\s*[—–]\\s*)(?:(?:Bill|Invoice|Ticket|Loan|Payment|Entry)\\s+)?\\b${INTERNAL_DOC_ID_SRC}\\b`,
  "gi",
);
const LABELED_INTERNAL_ID_RE = new RegExp(
  `\\b(?:Bill|Invoice|Ticket|Loan)\\s+${INTERNAL_DOC_ID_SRC}\\b`,
  "gi",
);
const BARE_INTERNAL_ID_RE = new RegExp(`\\b${INTERNAL_DOC_ID_SRC}\\b`, "g");

/**
 * Strips internal system document IDs from checkbook descriptions and memos
 * for display while keeping human terms like 1099-PATR and co-op names intact.
 */
export function cleanCheckbookText(text: string): string {
  const humanized = humanizeKnownTokens(text);
  const cleaned = humanized
    .replace(COMPOUND_KEY_RE, "")
    .replace(PAREN_INTERNAL_ID_RE, "")
    .replace(DASH_INTERNAL_ID_RE, "")
    .replace(LABELED_INTERNAL_ID_RE, "")
    .replace(BARE_INTERNAL_ID_RE, "")
    .replace(/\(\s*\)/g, "")
    .replace(/\s{2,}/g, " ")
    .replace(/\s+([,.)])/g, "$1")
    .replace(/\(\s+/g, "(")
    .replace(/\s*[—–-]\s*$/, "")
    .trim();
  return cleaned || humanized.trim();
}

const BOILERPLATE_SETTLEMENT_RE =
  /^(?:AP\s+Payment|AR\s+Receipt)(?:\s+settling)?$/i;

/**
 * Cleans a line memo for the checkbook second line, suppressing boilerplate
 * settlement stubs and memos that merely repeat the primary description.
 */
export function cleanCheckbookMemo(
  rawMemo: string | null | undefined,
  displayDesc: string,
): string | undefined {
  if (!rawMemo || !rawMemo.trim()) return undefined;
  const cleaned = cleanCheckbookText(rawMemo).replace(/\s+settling$/i, "").trim();
  if (!cleaned || BOILERPLATE_SETTLEMENT_RE.test(cleaned)) return undefined;
  const memoLower = cleaned.toLowerCase();
  const descLower = displayDesc.trim().toLowerCase();
  if (!descLower) return cleaned;
  if (memoLower === descLower) return undefined;
  const prefixLen = Math.min(32, descLower.length, memoLower.length);
  if (
    prefixLen >= 20 &&
    (memoLower.startsWith(descLower.slice(0, prefixLen)) ||
      descLower.startsWith(memoLower.slice(0, prefixLen)))
  ) {
    return undefined;
  }
  return cleaned;
}

/**
 * Separates a checkbook row's primary payee/counterparty from its descriptive memo
 * so line 1 always shows the concise payee without truncating at 1280px.
 */
export function splitCheckbookPayeeAndMemo(
  displayDesc: string,
  cleanedMemo: string | undefined,
  offsetAccountNames: string[] = [],
): { payee: string; memo?: string } {
  const desc = displayDesc.trim();
  const extraMemo = cleanedMemo?.trim() || undefined;

  const combineMemo = (primaryDetail: string, secondaryDetail?: string): string | undefined => {
    const a = primaryDetail.trim();
    const b = secondaryDetail?.trim() ?? "";
    if (!a) return b || undefined;
    if (!b) return a;
    if (b.toLowerCase().includes(a.toLowerCase())) return b;
    if (a.toLowerCase().includes(b.toLowerCase())) return a;
    return `${a} · ${b}`;
  };

  // Opening balance multi-item descriptions -> concise "Opening balances" + item list on line 2
  const openingMatch = /^Opening\s+(.+)$/i.exec(desc);
  if (openingMatch && desc.length > 32) {
    const detail = openingMatch[1].trim();
    const formattedDetail = detail.charAt(0).toUpperCase() + detail.slice(1);
    return {
      payee: "Opening balances",
      memo: extraMemo || formattedDetail,
    };
  }

  // Loan principal repayment rows -> surface the loan account name on line 1
  if (/^Principal repayment$/i.test(desc)) {
    const loanAcct = offsetAccountNames.find((n) => /loan|note|mortgage|financing/i.test(n));
    if (loanAcct) {
      return {
        payee: loanAcct,
        memo: combineMemo("Principal repayment", extraMemo),
      };
    }
  }

  // "Fuel purchase (off-road diesel, 420 gal) - Lakeshore Bulk Fuel Co."
  const parenThenVendor = /^(.+?\([^)]+\))\s+[—–-]\s+([A-Z][A-Za-z0-9&'.,\-\s]{2,56})$/.exec(desc);
  if (parenThenVendor) {
    const detail = parenThenVendor[1].trim();
    const vendor = parenThenVendor[2].trim();
    if (!/[@\d].*(?:gal|bu|lb|oz|hr)/i.test(vendor)) {
      return {
        payee: vendor,
        memo: combineMemo(detail, extraMemo),
      };
    }
  }

  // "Net elevator settlement (Grand Traverse Grain Elevator) — ..."
  const settlementParenVendor =
    /^(Net elevator settlement|Elevator settlement|Grain settlement|Grain sale)\s*\(([^)]+)\)(?:\s*[—–-]\s*(.*))?$/i.exec(
      desc,
    );
  if (settlementParenVendor) {
    const kind = settlementParenVendor[1].trim();
    const vendor = settlementParenVendor[2].trim();
    const tail = settlementParenVendor[3]?.trim() ?? "";
    return {
      payee: vendor,
      memo: combineMemo(tail ? `${kind} · ${tail}` : kind, extraMemo),
    };
  }

  // "1099-PATR cash patronage — Heartland Ag Co-op"
  const dashVendor = /^(.+?)\s+[—–]\s+([A-Z][A-Za-z0-9&'.,\-\s]{2,56})$/.exec(desc);
  if (dashVendor) {
    const detail = dashVendor[1].trim();
    const vendor = dashVendor[2].trim();
    if (!/^(?:Bill|Invoice|Ticket|Loan)\b/i.test(vendor) && !/[@]|^\d/.test(vendor)) {
      const dedupedExtra =
        extraMemo && extraMemo.toLowerCase().endsWith(vendor.toLowerCase())
          ? extraMemo.slice(0, extraMemo.length - vendor.length).replace(/\s*[—–-]\s*$/, "").trim()
          : extraMemo;
      return {
        payee: vendor,
        memo: combineMemo(detail, dedupedExtra),
      };
    }
  }

  return { payee: desc, memo: extraMemo };
}

/**
 * Formats a checkbook reference cell to show only real check, ACH, wire, or card
 * numbers. Internal system references display as an em dash.
 */
export function formatCheckbookRef(rawRef: string | null | undefined): string {
  if (!rawRef) return "—";
  const ref = rawRef.trim();
  if (ref.startsWith("PCMARS:")) return ref.slice("PCMARS:".length).trim() || "—";
  if (!ref || ref.includes(":")) return "—";

  if (/^#?\d{2,10}$/.test(ref)) {
    return ref;
  }

  const chkMatch = /^(?:CHK|CHECK)[\s#-]*(\d{2,10})$/i.exec(ref);
  if (chkMatch) {
    return `CHK-${chkMatch[1]}`;
  }

  const achLongMatch = /^ACH-[A-Z0-9]+-(\d{2,8})$/i.exec(ref);
  if (achLongMatch) {
    return `ACH-${achLongMatch[1]}`;
  }

  const paymentRefMatch = /^(ACH|WIRE|EFT|CARD|DEBIT|DEP)[\s#-]*(\d{2,8})$/i.exec(ref);
  if (paymentRefMatch) {
    return `${paymentRefMatch[1].toUpperCase()}-${paymentRefMatch[2]}`;
  }

  return "—";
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

  const iframe = document.createElement("iframe");
  try {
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
  } catch {
    // Try the same document in a separate print window.
  }
  iframe.remove();

  const win = window.open("", "_blank", "width=1024,height=760");
  if (!win) return false;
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
