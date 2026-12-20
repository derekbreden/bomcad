import type { QueryClient } from "@tanstack/react-query";
import type { PcMarsMigrationReport } from "../types/domain";
import { fileToBase64, parseDecimal } from "./format";

export interface ImportReport extends Partial<PcMarsMigrationReport> {
  customers?: number;
  vendors?: number;
  customers_persisted?: number;
  vendors_persisted?: number;
  items?: number;
  items_persisted?: number;
}

function quickBooksFormat(name: string): string {
  const lower = name.toLowerCase();
  if (lower.endsWith(".zip")) return "zip";
  if (lower.endsWith(".iif")) return "iif";
  if (lower.endsWith(".json")) return "qbo_json";
  if (lower.endsWith(".csv")) return "csv";
  return "auto";
}

export async function quickBooksBody(files: File[]): Promise<Record<string, unknown>> {
  if (files.length > 1) {
    const byName: Record<string, string> = {};
    for (const f of files) byName[f.name] = await f.text();
    return { format: "auto", files: byName, commit: false };
  }
  const file = files[0];
  const format = quickBooksFormat(file.name);
  return format === "zip" || format === "auto"
    ? { format, filename: file.name, content_base64: await fileToBase64(file), commit: false }
    : { format, filename: file.name, payload: await file.text(), commit: false };
}

export function reviewBooksImport(report: ImportReport) {
  const imported = report.committed === true;
  const rows = report.preview_entries ?? [];
  const existing = rows.filter((row) => row.already_posted).length;
  const debits = parseDecimal(report.trial_balance_debits);
  const credits = parseDecimal(report.trial_balance_credits);
  const difference = Math.abs(parseDecimal(report.trial_balance_variance) || debits - credits);
  const problems = report.errors ?? [];
  const valid = report.balanced === true && difference < 0.005 && report.tied_out_to_source !== false && !problems.length
    && (report.source_format !== "pcmars_csv" || !!report.transactions);
  const repeated = valid && existing > 0 && existing === report.transactions;
  const sourceTrialBalanceVerified =
    (report as { source_trial_balance_verified?: boolean }).source_trial_balance_verified === true;
  const sourceTieOutStatus =
    (report as { source_tie_out_status?: string }).source_tie_out_status
    ?? (sourceTrialBalanceVerified ? "verified_against_source_trial_balance" : "no_source_trial_balance_supplied");
  return {
    imported, valid, repeated, sourceTrialBalanceVerified, sourceTieOutStatus, rows, existing, debits, credits, difference, problems,
    transactions: (imported ? report.journals_persisted : report.transactions) ?? 0,
    accounts: report.accounts_mapped ?? 0,
    customers: (imported ? report.customers_persisted : report.customers) ?? 0,
    vendors: (imported ? report.vendors_persisted : report.vendors) ?? 0,
    items: (imported ? report.items_persisted : report.items) ?? 0,
  };
}

export function refreshImportedBooks(client: QueryClient, tenant: string) {
  return Promise.all([
    "overview", "books-overview-statements", "statements", "trial-balance", "dimension-pnl", "schedule-f",
    "master", "master-accounts", "master-contacts", "books-accounts", "books-service-customers", "finance-journal",
    "books-bills", "books-invoices", "books-checks", "books-checks-next-number",
  ].map((key) => client.invalidateQueries({ queryKey: [key, tenant] })));
}
