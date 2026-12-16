/**
 * How the checkbook reads its records from the server: register lines and their payees, written
 * checks, and bank feed lines.
 */
import { bomcadApi } from "../../../api/client";
import type { DemoBankLine } from "../../../data/demoWorkspace";
import type { JournalEntryView } from "../../../types/domain";
import {
  cleanCheckbookMemo,
  cleanCheckbookText,
  getHumanEntryDescription,
  splitCheckbookPayeeAndMemo,
  type JournalEntryWithHumanDesc,
} from "./booksExportUtils";

export type RegisterEntryWithPayee = JournalEntryWithHumanDesc & {
  payee_name?: string | null;
};

function stripRedundantPayeePrefix(text: string, payee: string): string {
  const trimmed = text.trim();
  if (!trimmed) return "";
  if (trimmed.toLowerCase() === payee.toLowerCase()) return "";
  const escaped = payee.replace(/[.*+?^${}()|[\]\\]/g, "\\$&");
  const prefixRe = new RegExp(
    `^(?:Check\\s*#?\\S+\\s+to\\s+)?${escaped}\\s*[—–:-]\\s*(.*)$`,
    "i",
  );
  const match = prefixRe.exec(trimmed);
  if (match) {
    const rest = match[1].trim();
    return rest.toLowerCase() === payee.toLowerCase() ? "" : rest;
  }
  return trimmed;
}

/** The payee and memo a register line shows for an entry, from its offset lines and any check. */
export function resolveRegisterPayeeAndMemo(
  entry: RegisterEntryWithPayee,
  offsetLines: JournalEntryView["lines"],
  liveCheckPayee?: string,
): { payee: string; memo?: string; humanDesc: string } {
  const humanDesc = getHumanEntryDescription(entry);
  const displayDesc = cleanCheckbookText(humanDesc);
  const distinctMemoRaw = offsetLines
    .map((l) => l.memo?.trim() ?? "")
    .find((m) => m && m.toLowerCase() !== humanDesc.toLowerCase());
  const baseMemo = cleanCheckbookMemo(distinctMemoRaw, displayDesc);
  const explicitPayee =
    (typeof entry.payee_name === "string" ? entry.payee_name.trim() : "") ||
    (liveCheckPayee?.trim() ?? "");

  if (explicitPayee) {
    const cleanedDescMemo = stripRedundantPayeePrefix(displayDesc, explicitPayee);
    const cleanedLineMemo = baseMemo ? stripRedundantPayeePrefix(baseMemo, explicitPayee) : "";
    let combinedMemo: string | undefined;
    if (cleanedDescMemo && cleanedLineMemo) {
      if (cleanedLineMemo.toLowerCase().includes(cleanedDescMemo.toLowerCase())) {
        combinedMemo = cleanedLineMemo;
      } else if (cleanedDescMemo.toLowerCase().includes(cleanedLineMemo.toLowerCase())) {
        combinedMemo = cleanedDescMemo;
      } else {
        combinedMemo = `${cleanedDescMemo} · ${cleanedLineMemo}`;
      }
    } else {
      combinedMemo = cleanedDescMemo || cleanedLineMemo || undefined;
    }
    return { payee: explicitPayee, memo: combinedMemo, humanDesc };
  }

  const split = splitCheckbookPayeeAndMemo(
    displayDesc,
    baseMemo,
    offsetLines.map((l) => l.account_name || ""),
  );
  return { payee: split.payee, memo: split.memo, humanDesc };
}

/** A written check as the checkbook lists it. */
export interface CheckbookCheckRow {
  check_id: string;
  check_number: string;
  date: string;
  payee_name: string;
  bank_account_code: string;
  amount: string;
  memo: string;
  status: string;
  journal_entry_id?: string;
  issue_method?: "handwritten" | "queued";
  printed_at?: string;
  void_date?: string;
  void_reason?: string;
  queued: boolean;
  cleared: boolean;
  voided: boolean;
}

export function extractCheckRows(raw: unknown): CheckbookCheckRow[] {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).checks)
      ? ((raw as Record<string, unknown>).checks as unknown[])
      : [];
  return (list as Array<Record<string, unknown>>)
    .filter((c) => c && typeof c.check_id === "string")
    .map((c) => {
      const status = String(c.status ?? "issued").toLowerCase();
      const printed = typeof c.printed_at === "string" && c.printed_at ? c.printed_at : undefined;
      const voided = status === "voided" || c.voided === true;
      return {
        check_id: String(c.check_id),
        check_number: String(c.check_number ?? c.check_id),
        date: String(c.date ?? c.check_date ?? ""),
        payee_name: String(c.payee_name ?? c.payee ?? "Payee"),
        bank_account_code: String(c.bank_account_code ?? "1100"),
        amount: String(c.total_amount ?? c.amount ?? "0.00"),
        memo: String(c.memo ?? ""),
        status,
        journal_entry_id: typeof c.journal_entry_id === "string" ? c.journal_entry_id : undefined,
        issue_method: c.issue_method === "queued" || c.issue_method === "handwritten" ? c.issue_method : undefined,
        printed_at: printed,
        queued: c.issue_method === "queued" && status === "issued" && !printed && !voided,
        cleared: status === "cleared",
        voided,
        void_date: typeof c.void_date === "string" ? c.void_date : undefined,
        void_reason: typeof c.void_reason === "string" ? c.void_reason : undefined,
      };
    });
}

export function writtenChecks(tenant: string, company: string, enabled: boolean) {
  return {
    queryKey: ["books-checks", tenant, company],
    queryFn: () => bomcadApi.booksOp<unknown>(tenant, "books.checks.list", { company }),
    select: extractCheckRows,
    enabled,
    retry: false,
  };
}

export interface MatchCandidateView {
  journal_entry_id: string;
  posting_date: string;
  reference: string;
  memo: string;
  signed_account_impact: string;
  confidence: string;
  reason: string;
}

/** A line of the bank feed as the checkbook matches it. */
export interface BankFeedLine extends DemoBankLine {
  matchedJournalId?: string;
  suggestedMatches: MatchCandidateView[];
}

export function extractLiveBankLines(raw: unknown, fallbackAccount: string): BankFeedLine[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).lines)
      ? ((raw as Record<string, unknown>).lines as unknown[])
      : null;
  if (!list) return null;

  return (list as Array<Record<string, unknown>>).map((l, idx) => {
    const rawStatus = String(l.status ?? "unmatched").toLowerCase();
    const status: DemoBankLine["status"] = rawStatus.includes("split")
      ? "Split"
      : rawStatus.includes("undeposited")
        ? "Undeposited Batch"
        : rawStatus.includes("unmatch") || rawStatus.includes("unreconcil")
          ? "Unmatched"
          : rawStatus.includes("match") || rawStatus.includes("reconcil")
            ? "Matched"
            : "Unmatched";
    const rawSuggestions = Array.isArray(l.suggested_matches)
      ? (l.suggested_matches as Array<Record<string, unknown>>)
      : [];
    const suggestedMatches: MatchCandidateView[] = rawSuggestions
      .filter((s) => s && typeof s.journal_entry_id === "string")
      .map((s) => ({
        journal_entry_id: String(s.journal_entry_id),
        posting_date: String(s.posting_date ?? ""),
        reference: String(s.reference ?? ""),
        memo: String(s.memo ?? ""),
        signed_account_impact: String(s.signed_account_impact ?? "0.00"),
        confidence: String(s.confidence ?? "medium"),
        reason: String(s.reason ?? s.label ?? "Suggested GL match"),
      }));
    const firstSuggestion = suggestedMatches[0];
    const suggestedRule = firstSuggestion && firstSuggestion.confidence !== "low"
      ? `Suggested: ${firstSuggestion.memo || firstSuggestion.reference || "a posted entry"}${firstSuggestion.reason ? ` (${firstSuggestion.reason})` : ""}`
      : undefined;

    return {
      id: String(l.line_id ?? l.id ?? `BANK-${idx + 1}`),
      date: String(l.date ?? ""),
      account: String(l.account_code ?? fallbackAccount),
      payee: String(l.description ?? l.payee ?? "Bank Transaction"),
      memo: typeof l.memo === "string" ? l.memo : "",
      amount: String(l.amount ?? "0.00"),
      status,
      suggestedRule,
      matchedJournalId: typeof l.matched_journal_id === "string" ? l.matched_journal_id : undefined,
      suggestedMatches,
    };
  });
}

export interface BankRecordLink {
  kind: "register" | "feed";
  id: string;
  account?: string;
}

type BankRecord =
  | { kind: "choose"; accounts: string[] }
  | { kind: "register"; account: string; entry: RegisterEntryWithPayee }
  | { kind: "feed"; account: string; line: BankFeedLine };

async function journalEntry(tenant: string, company: string, id: string, signal: AbortSignal, account?: string) {
  let offset = 0;
  while (!signal.aborted) {
    const page = await bomcadApi.getFinanceJournal(tenant, {
      company, account, q: id, include_reversed: true, order: "desc", limit: 200, offset,
    });
    const match = page.entries.find(entry => entry.id === id);
    if (match) return match;
    offset += page.entries.length;
    if (!page.entries.length || offset >= page.total) return;
  }
}

export async function findBankRecord(
  tenant: string, company: string, link: BankRecordLink, accounts: string[], signal: AbortSignal,
): Promise<BankRecord | null> {
  if (link.account && !accounts.includes(link.account)) return null;

  if (link.kind === "feed") {
    const matches: BankFeedLine[] = [];
    for (const code of link.account ? [link.account] : accounts) {
      if (signal.aborted) return null;
      const data = await bomcadApi.booksOp(tenant, "books.statements.list", { company, account_code: code });
      const line = extractLiveBankLines(data, code)?.find(l => l.id === link.id && l.account === code);
      if (line) matches.push(line);
    }
    if (matches.length > 1) return { kind: "choose", accounts: matches.map(line => line.account) };
    return matches.length ? { kind: "feed", account: matches[0].account, line: matches[0] } : null;
  }

  let account = link.account;
  if (!account) {
    const journal = await journalEntry(tenant, company, link.id, signal);
    if (!journal) return null;
    const banks = accounts.filter(code => journal.lines.some(line => line.account === code));
    if (banks.length > 1) return { kind: "choose", accounts: banks };
    account = banks[0];
  }
  if (!account) return null;
  const entry = await journalEntry(tenant, company, link.id, signal, account);
  if (!entry?.lines.some(line => line.account === account)) return null;
  return { kind: "register", account, entry };
}
