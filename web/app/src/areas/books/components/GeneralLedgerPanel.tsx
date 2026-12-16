import { Fragment, useEffect, useMemo, useState } from "react";
import { useInfiniteQuery, useQueryClient } from "@tanstack/react-query";
import {
  BookOpen,
  ChevronDown,
  ChevronRight,
  Download,
  Printer,
  RotateCcw,
  Search,
  X,
} from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { useQueryErrorToast } from "../../../api/useQueryErrorToast";
import { countOf, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import {
  cleanCheckbookText,
  exportRowsToCsv,
  formatCheckbookRef,
  getHumanEntryDescription,
  type JournalEntryWithHumanDesc,
} from "./booksExportUtils";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./CheckbookActionModals";
import { LoadErrorBanner } from "./LoadErrorBanner";
import { useRegisterAccounts } from "./useRegisterAccounts";
import { formatReportDates } from "../reportPeriod";
import "./generalLedger.css";

export interface GeneralLedgerPanelProps {
  statementAccounts?: ReadonlyMap<string, string>;
  selectedAccount: string;
  onSelectAccount: (code: string) => void;
  dates: { from: string; to: string };
  invalid: boolean;
  companyName: string;
}

function registerLine(entry: JournalEntryView, code: string) {
  for (let i = entry.lines.length - 1; i >= 0; i--) {
    if (entry.lines[i].account === code) return i;
  }
  return -1;
}

interface AccountChoice {
  code: string;
  name: string;
}

function buildPreviewGlEntries(): JournalEntryView[] {
  const seen = new Set<string>();
  const all: JournalEntryView[] = [];
  for (const list of Object.values(PREVIEW_CHECKBOOK_ENTRIES)) {
    for (const entry of list) {
      if (!seen.has(entry.id)) {
        seen.add(entry.id);
        all.push(entry);
      }
    }
  }
  return all.sort((a, b) => b.date.localeCompare(a.date) || b.id.localeCompare(a.id));
}

export function GeneralLedgerPanel({
  statementAccounts,
  selectedAccount,
  onSelectAccount,
  dates,
  invalid,
  companyName,
}: GeneralLedgerPanelProps) {
  const {
    activeTenant,
    activeCompany,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();

  const { from: fromDate, to: toDate } = dates;
  const [search, setSearch] = useState("");
  const [includeReversed, setIncludeReversed] = useState(true);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [exporting, setExporting] = useState(false);
  const [printEntries, setPrintEntries] = useState<JournalEntryView[]>();
  const [reversingId, setReversingId] = useState<string | null>(null);

  useEffect(() => {
    if (printEntries) {
      window.print();
      setPrintEntries(undefined);
    }
  }, [printEntries]);

  const accountsQuery = useRegisterAccounts(toDate);
  const accountChoices = useMemo<AccountChoice[]>(() => {
    if (isLiveServerConnected) {
      const names = new Map(statementAccounts);
      for (const { code, name } of accountsQuery.data ?? []) {
        if (name) names.set(code, name);
      }
      return Array.from(names, ([code, name]) => ({ code, name }))
        .sort((a, b) => a.code.localeCompare(b.code));
    }
    return [
      { code: "1100", name: "Operating Checking" },
      { code: "1110", name: "Reserve / Savings" },
      { code: "1120", name: "Undeposited Funds" },
      { code: "1200", name: "Accounts Receivable" },
      { code: "2050", name: "Business Credit Card" },
      { code: "5110", name: "Seed & Fertilizer" },
      { code: "6320", name: "Office & Shop Supplies" },
      { code: "6400", name: "Fuel & Oil" },
    ];
  }, [accountsQuery.data, isLiveServerConnected, statementAccounts]);

  const filters = {
    company: activeCompany,
    from: fromDate,
    to: toDate,
    account: selectedAccount || undefined,
    q: search.trim() || undefined,
    include_reversed: includeReversed,
    order: "desc" as const,
  };
  const journalQuery = useInfiniteQuery({
    queryKey: ["finance-journal", activeTenant, "general-ledger", filters],
    initialPageParam: 0,
    queryFn: ({ pageParam }) => bomcadApi.getFinanceJournal(activeTenant, {
      ...filters, offset: pageParam, limit: 200,
    }),
    getNextPageParam: (page, _, offset) => {
      const next = offset + page.entries.length;
      return next > offset && next < page.total ? next : undefined;
    },
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("the general ledger", journalQuery.error, liveAuthenticated);

  const glModel = useMemo(() => {
    if (isLiveServerConnected) {
      const data = journalQuery.data?.pages[0];
      const entries = journalQuery.data?.pages.flatMap(page => page.entries) ?? [];
      return {
        entries,
        total: data?.total ?? entries.length,
        openingBalance: data?.opening_balance,
        closingBalance: data?.closing_balance,
      };
    }

    const base = selectedAccount
      ? (PREVIEW_CHECKBOOK_ENTRIES[selectedAccount] ??
          buildPreviewGlEntries().filter((e) =>
            e.lines.some((l) => l.account === selectedAccount),
          ))
      : buildPreviewGlEntries();
    const needle = search.trim().toLowerCase();
    const filtered = base.filter((e) => {
      if (!includeReversed && (e.is_reversed || Boolean(e.reverses_entry_id))) return false;
      if (fromDate && e.date < fromDate) return false;
      if (toDate && e.date > toDate) return false;
      if (needle) {
        const hay = [
          e.id,
          e.reference,
          getHumanEntryDescription(e),
          ...e.lines.map((l) => `${l.account} ${l.account_name} ${l.memo}`),
        ]
          .join(" ")
          .toLowerCase();
        if (!hay.includes(needle)) return false;
      }
      return true;
    });
    return {
      entries: filtered as JournalEntryWithHumanDesc[],
      total: filtered.length,
      openingBalance: selectedAccount ? "144322.40" : undefined,
      closingBalance: selectedAccount ? filtered[0]?.running_balance ?? "0.00" : undefined,
    };
  }, [
    isLiveServerConnected,
    journalQuery.data,
    selectedAccount,
    search,
    includeReversed,
    fromDate,
    toDate,
  ]);

  const handleReverseEntry = async (entry: JournalEntryWithHumanDesc) => {
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Not saved", detail: "Bomcad isn't connected to your company." });
      return;
    }
    setReversingId(entry.id);
    try {
      await bomcadApi.reverseJournal(activeTenant, entry.id, {
        company: activeCompany,
        date: todayIsoDate(),
        reason: "Reversed from General Ledger",
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Reversed ${getHumanEntryDescription(entry)}`,
        detail: "The entry stays in the ledger with its reversal beside it.",
      });
    } catch (err) {
      reportApiError(`Reverse ${getHumanEntryDescription(entry)}`, err);
    } finally {
      setReversingId(null);
    }
  };

  const output = async (format: "print" | "csv") => {
    if (invalid || exporting) return;
    setExporting(true);
    try {
      const entries = [...glModel.entries];
      while (entries.length < glModel.total) {
        const page = await bomcadApi.getFinanceJournal(activeTenant, {
          ...filters, offset: entries.length, limit: 2000,
        });
        if (!page.entries.length || page.total !== glModel.total) break;
        entries.push(...page.entries);
      }
      if (entries.length !== glModel.total || new Set(entries.map(e => e.id)).size !== glModel.total) {
        pushToast({ tone: "warn", title: "Ledger changed during export", detail: "Refresh the ledger and try again." });
        await journalQuery.refetch();
        return;
      }
      if (format === "print") {
        setPrintEntries(entries);
        return;
      }
      const headers = ["Date", "Entry ID", "Reference", "Description", "Status", "Account", "Account Name", "Memo", "Debit", "Credit"];
      if (selectedAccount) headers.push("Running Balance (" + selectedAccount + ")");
      const rows = entries.flatMap(entry => entry.lines.map((line, index) => {
        const row = [
          entry.date, entry.id, entry.reference, getHumanEntryDescription(entry), entryStatus(entry),
          line.account, line.account_name, line.memo, line.debit, line.credit,
        ];
        if (selectedAccount) row.push(index === registerLine(entry, selectedAccount) ? entry.running_balance ?? "" : "");
        return row;
      }));
      exportRowsToCsv(`general-ledger-${selectedAccount || "all"}-${fromDate}-to-${toDate}.csv`, headers, rows);
      pushToast({ tone: "ok", title: `Exported ${countOf(entries.length, "entry", "entries")} · ${countOf(rows.length, "line")}` });
    } catch (err) {
      reportApiError("Export General Ledger", err);
    } finally {
      setExporting(false);
    }
  };

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const inspectEntry = (entry: JournalEntryWithHumanDesc) => {
    setSelectedId(entry.id);
    inspect({
      id: entry.id,
      kind: "General Ledger Entry",
      area: "books",
      title: getHumanEntryDescription(entry) || entry.reference || entry.id,
      subtitle: entry.reference || undefined,
      status: entry.is_reversed
        ? { label: "Reversed", tone: "orange" }
        : entry.reverses_entry_id
          ? { label: "Reversal", tone: "amber" }
          : { label: "Posted", tone: "green" },
      deepLink: `bomcad://${activeTenant}/books/reports/general-ledger?entry=${entry.id}`,
      sections: [
        {
          title: "Entry Header",
          items: [
            { label: "Entry ID", value: entry.id, mono: true },
            { label: "Date", value: entry.date, mono: true },
            { label: "Reference", value: entry.reference || "—", mono: true },
            { label: "Total Debits", value: formatMoney(entry.total_debit), mono: true },
            { label: "Total Credits", value: formatMoney(entry.total_credit), mono: true },
            ...(selectedAccount && entry.running_balance !== undefined
              ? [{ label: `Running Balance (${selectedAccount})`, value: formatMoney(entry.running_balance), mono: true }]
              : []),
            ...(entry.reversed_by_id
              ? [{ label: "Reversed By", value: entry.reversed_by_id, mono: true, tone: "orange" as const }]
              : []),
            ...(entry.reverses_entry_id
              ? [{ label: "Reverses Entry", value: entry.reverses_entry_id, mono: true, tone: "amber" as const }]
              : []),
          ],
        },
        {
          title: `Debit / Credit Lines (${entry.lines.length})`,
          items: entry.lines.map((l) => {
            const dr = parseDecimal(l.debit);
            const cr = parseDecimal(l.credit);
            const amt = dr > 0 ? `Dr ${formatMoney(dr)}` : `Cr ${formatMoney(cr)}`;
            return {
              label: `${l.account} ${l.account_name}`,
              value: l.memo ? `${amt} · ${l.memo}` : amt,
              mono: true,
            };
          }),
        },
      ],
    });
  };

  const selectedAccountName = accountChoices.find((a) => a.code === selectedAccount)?.name;
  const colSpan = 8;
  const noOutput = invalid || exporting || journalQuery.isFetchingNextPage || !glModel.entries.length;
  const paper = printEntries ?? glModel.entries;
  const scope = [companyName, formatReportDates(dates), selectedAccount && [selectedAccount, selectedAccountName].join(" "),
    filters.q && `Search “${filters.q}”`, !includeReversed && "Excluding reversals"].filter(Boolean).join(" · ");

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }} data-testid="general-ledger-panel">
      {selectedAccount && (
        <div className="kpi-grid" data-testid="gl-account-balance-strip">
          <div className="kpi-card ledger-account">
            <span className="kpi-label">Account</span>
            <span className="kpi-value mono">{selectedAccount}</span>
            <span className="kpi-sub">{selectedAccountName ?? `Account ${selectedAccount}`}</span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Opening Balance</span>
            <span className="kpi-value money">
              {glModel.openingBalance == null ? "—" : formatMoney(glModel.openingBalance)}
            </span>
            <span className="kpi-sub">{fromDate ? `Before ${formatShortDate(fromDate, true)}` : "Beginning"}</span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Closing Balance</span>
            <span className="kpi-value money">
              {glModel.closingBalance == null ? "—" : formatMoney(glModel.closingBalance)}
            </span>
            <span className="kpi-sub">{formatShortDate(toDate, true)} · {countOf(glModel.total, "entry", "entries")}</span>
          </div>
        </div>
      )}

      <div className="card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <BookOpen size={14} />
            <span>
              General Ledger
              {selectedAccount
                ? ` — ${selectedAccount}${selectedAccountName ? ` ${selectedAccountName}` : ""}`
                : " — All Accounts"}
            </span>
          </h2>
          <div style={{ display: "flex", gap: 6, alignItems: "center", flexWrap: "wrap" }}>
            <span className="cell-muted num">
              {glModel.entries.length} of {glModel.total}
            </span>
            <button
              type="button"
              className="btn"
              onClick={() => void output("csv")}
              disabled={noOutput}
              data-testid="gl-export-csv-btn"
            >
              <Download size={12} />
              <span>Export CSV</span>
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => void output("print")}
              disabled={noOutput}
              data-testid="gl-print-btn"
            >
              <Printer size={12} />
              <span>Print</span>
            </button>
          </div>
        </div>

        {/* Filter Bar */}
        <div
          className="card-body"
          style={{
            display: "flex",
            alignItems: "center",
            gap: 8,
            flexWrap: "wrap",
            borderBottom: "1px solid var(--border-hairline)",
            paddingTop: 10,
            paddingBottom: 10,
          }}
        >
          <select
            className="select mono"
            style={{ width: "auto", minWidth: 210, maxWidth: "min(480px, 100%)" }}
            value={selectedAccount}
            onChange={(e) => onSelectAccount(e.target.value)}
            aria-label="Filter General Ledger by account"
            data-testid="gl-account-select"
          >
            <option value="">All Accounts</option>
            {accountChoices.map((acct) => (
              <option key={acct.code} value={acct.code}>
                {acct.code} — {acct.name}
              </option>
            ))}
          </select>

          <div style={{ position: "relative", flex: "1 1 200px", maxWidth: 300 }}>
            <Search
              size={13}
              style={{
                position: "absolute",
                left: 9,
                top: "50%",
                transform: "translateY(-50%)",
                color: "var(--text-muted)",
                pointerEvents: "none",
              }}
            />
            <input
              type="search"
              className="input"
              style={{ paddingLeft: 28, width: "100%" }}
              placeholder="Search entry ID, ref, memo, or account…"
              value={search}
              onChange={(e) => setSearch(e.target.value)}
              data-testid="gl-search-input"
              aria-label="Search General Ledger"
            />
          </div>

          <label
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 6,
              fontSize: "var(--text-xs)",
              color: "var(--text-secondary)",
              cursor: "pointer",
            }}
          >
            <input
              type="checkbox"
              checked={includeReversed}
              onChange={(e) => setIncludeReversed(e.target.checked)}
              data-testid="gl-include-reversed"
            />
            <span>Include reversed</span>
          </label>

          {(selectedAccount || search || !includeReversed) && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                onSelectAccount("");
                setSearch("");
                setIncludeReversed(true);
              }}
            >
              <X size={12} />
              <span>Reset</span>
            </button>
          )}
        </div>

        {liveAuthenticated && journalQuery.error && (
          <div className="card-body">
            <LoadErrorBanner
              what="the general ledger"
              error={journalQuery.error}
              onRetry={() => void journalQuery.refetch()}
            />
          </div>
        )}

        <div className="table-wrap">
          <table className="data-table stack-on-phone books-report-rows">
            <thead>
              <tr>
                <th style={{ width: 34 }} />
                <th>Date</th>
                <th>Ref</th>
                <th>Description</th>
                <th>Status</th>
                <th className="align-right">{selectedAccount ? "Change" : "Debits"}</th>
                <th className="align-right">{selectedAccount ? "Balance" : "Credits"}</th>
                <th className="align-right" aria-label="Actions" />
              </tr>
            </thead>
            <tbody>
              {liveAuthenticated && journalQuery.isLoading && glModel.entries.length === 0 ? (
                <tr>
                  <td colSpan={colSpan} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                    Loading General Ledger entries…
                  </td>
                </tr>
              ) : glModel.entries.length === 0 ? (
                <tr>
                  <td colSpan={colSpan} style={{ textAlign: "center", color: "var(--text-muted)", padding: 22 }}>
                    No journal entries match your current filter.
                  </td>
                </tr>
              ) : (
                glModel.entries.map((entry) => {
                  const isExpanded = expandedIds.has(entry.id);
                  const isSelected = selectedId === entry.id;
                  return (
                    <Fragment key={entry.id}>
                      <tr
                        className={isSelected ? "selected" : undefined}
                        style={{
                          cursor: "pointer",
                          opacity: entry.is_reversed ? 0.65 : 1,
                        }}
                        onClick={() => inspectEntry(entry)}
                      >
                        <td
                          className="inline-on-phone"
                          onClick={(e) => {
                            e.stopPropagation();
                            toggleExpand(entry.id);
                          }}
                        >
                          <button
                            type="button"
                            className="btn btn-ghost btn-icon"
                            aria-label={isExpanded ? "Collapse journal lines" : "Expand journal lines"}
                            data-testid={`gl-expand-${entry.id}`}
                          >
                            {isExpanded ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                          </button>
                        </td>
                        <td className="mono date-cell inline-on-phone">{entry.date}</td>
                        <td className="mono nowrap inline-on-phone" style={{ color: "var(--text-secondary)" }}>
                          {formatCheckbookRef(entry.reference)}
                        </td>
                        <td>
                          <div style={{ fontWeight: 550 }}>{getHumanEntryDescription(entry)}</div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {countOf(entry.lines.length, "line")}
                          </div>
                        </td>
                        <td data-label="Status">
                          {entry.is_reversed ? (
                            <span className="cell-muted">Reversed</span>
                          ) : entry.reverses_entry_id ? (
                            <span className="cell-muted">Reversal</span>
                          ) : (
                            <span>Posted</span>
                          )}
                        </td>
                        {selectedAccount ? (
                          <>
                            <td className="align-right money" data-label="Change">
                              {entry.account_delta == null ? "—" : formatMoney(entry.account_delta)}
                            </td>
                            <td className="align-right money" data-label="Balance" style={{ fontWeight: 650 }}>
                              {entry.running_balance == null ? "—" : formatMoney(entry.running_balance)}
                            </td>
                          </>
                        ) : (
                          <>
                            <td className="align-right money" data-label="Debits">{formatMoney(entry.total_debit)}</td>
                            <td className="align-right money" data-label="Credits">{formatMoney(entry.total_credit)}</td>
                          </>
                        )}
                        <td className="align-right row-actions" onClick={(e) => e.stopPropagation()}>
                          {!entry.is_reversed && !entry.reverses_entry_id && !entry.source_event_id ? (
                            <button
                              type="button"
                              className="btn btn-ghost"
                              style={{ padding: "3px 7px", fontSize: "var(--text-xs)" }}
                              disabled={reversingId === entry.id}
                              onClick={() => void handleReverseEntry(entry)}
                              data-testid={`gl-reverse-btn-${entry.id}`}
                              title="Post reversing journal entry"
                            >
                              <RotateCcw size={11} />
                              <span>{reversingId === entry.id ? "…" : "Reverse"}</span>
                            </button>
                          ) : (
                            <span style={{ color: "var(--text-muted)", fontSize: "var(--text-xs)" }}>—</span>
                          )}
                        </td>
                      </tr>

                      {isExpanded && (
                        <tr style={{ background: "var(--bg-panel)" }} data-testid={`gl-lines-${entry.id}`}>
                          <td />
                          <td colSpan={colSpan - 1} style={{ padding: "8px 12px" }}>
                            <table className="data-table stack-on-phone books-report-rows" style={{ margin: 0 }}>
                              <thead>
                                <tr>
                                  <th style={{ width: 90 }}>Account</th>
                                  <th>Account Name</th>
                                  <th>Memo</th>
                                  <th className="align-right" style={{ width: 112 }}>Debit</th>
                                  <th className="align-right" style={{ width: 112 }}>Credit</th>
                                </tr>
                              </thead>
                              <tbody>
                                {entry.lines.map((line, lIdx) => {
                                  const dr = parseDecimal(line.debit);
                                  const cr = parseDecimal(line.credit);
                                  return (
                                    <tr key={`${entry.id}-${lIdx}`}>
                                      <td className="mono inline-on-phone" style={{ fontWeight: 600 }}>
                                        {line.account}
                                      </td>
                                      <td className="inline-on-phone">{line.account_name}</td>
                                      <td style={{ color: "var(--text-secondary)", fontSize: "var(--text-xs)" }}>
                                        {line.memo ? cleanCheckbookText(line.memo) : "—"}
                                      </td>
                                      <td className="align-right money" data-label="Debit">
                                        {dr > 0 ? formatMoney(dr) : "—"}
                                      </td>
                                      <td className="align-right money" data-label="Credit">
                                        {cr > 0 ? formatMoney(cr) : "—"}
                                      </td>
                                    </tr>
                                  );
                                })}
                              </tbody>
                            </table>
                          </td>
                        </tr>
                      )}
                    </Fragment>
                  );
                })
              )}
            </tbody>
          </table>
        </div>

        {liveAuthenticated && glModel.entries.length < glModel.total && (
          <div
            className="card-body"
            style={{
              borderTop: "1px solid var(--border-hairline)",
              display: "flex",
              justifyContent: "center",
            }}
          >
            <button
              type="button"
              className="btn"
              disabled={exporting || journalQuery.isFetchingNextPage}
              onClick={() => void journalQuery.fetchNextPage()}
              data-testid="gl-load-more-btn"
            >
              {journalQuery.isFetchingNextPage
                ? "Loading more…"
                : `Load More (${glModel.total - glModel.entries.length} remaining)`}
            </button>
          </div>
        )}
      </div>
      <section className="ledger-paper">
        <h1>General Ledger</h1>
        <p>{scope}</p>
        <p>{invalid ? "Choose a valid report period." : paper.length < glModel.total
          ? `Showing ${paper.length} of ${glModel.total} entries. Use Print in the ledger for all entries.`
          : countOf(paper.length, "entry", "entries")}</p>
        {!invalid && <table>
          <colgroup><col /><col /><col /><col /><col />{selectedAccount && <col />}</colgroup>
          <thead>
            <tr><th>Date &amp; ref</th><th>Account</th><th>Memo</th><th>Debit</th><th>Credit</th>{selectedAccount && <th>Balance</th>}</tr>
          </thead>
          {paper.map(entry => <tbody key={entry.id}>
            {entry.lines.map((line, i) => <tr key={i}>
              <td>{!i && <>{entry.date}<br />{formatCheckbookRef(entry.reference)}
                {(entry.is_reversed || entry.reverses_entry_id) && <><br />{entryStatus(entry)}</>}</>}</td>
              <td>{line.account} · {line.account_name}</td>
              <td>{cleanCheckbookText(line.memo || getHumanEntryDescription(entry))}</td>
              <td>{parseDecimal(line.debit) ? formatMoney(line.debit) : ""}</td>
              <td>{parseDecimal(line.credit) ? formatMoney(line.credit) : ""}</td>
              {selectedAccount && <td>{i === registerLine(entry, selectedAccount) && entry.running_balance && formatMoney(entry.running_balance)}</td>}
            </tr>)}
          </tbody>)}
        </table>}
      </section>
    </div>
  );
}

function entryStatus(entry: JournalEntryView) {
  return entry.is_reversed ? "Reversed" : entry.reverses_entry_id ? "Reversal" : "Posted";
}
