import { Fragment, useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  AlertTriangle,
  BookOpen,
  ChevronDown,
  ChevronRight,
  RefreshCw,
  Search,
  X,
} from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { useQueryErrorToast } from "../../../api/useQueryErrorToast";
import { formatMoney, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { JournalEntryView } from "../../../types/domain";
import { PREVIEW_CHECKBOOK_ENTRIES } from "./CheckbookActionModals";

export interface GeneralLedgerPanelProps {
  selectedAccount: string;
  onSelectAccount: (code: string) => void;
  defaultFrom?: string;
  defaultTo?: string;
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
  selectedAccount,
  onSelectAccount,
  defaultFrom = "",
  defaultTo = "",
}: GeneralLedgerPanelProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, inspect } = useAppState();

  const [fromDate, setFromDate] = useState(defaultFrom);
  const [toDate, setToDate] = useState(defaultTo);
  const [search, setSearch] = useState("");
  const [includeReversed, setIncludeReversed] = useState(true);
  const [expandedIds, setExpandedIds] = useState<Set<string>>(() => new Set());
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const accountsQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const accountChoices = useMemo<AccountChoice[]>(() => {
    const raw = accountsQuery.data;
    const list = Array.isArray(raw)
      ? raw
      : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).accounts)
        ? ((raw as Record<string, unknown>).accounts as unknown[])
        : [];
    if (list.length > 0) {
      return (list as Array<Record<string, unknown>>)
        .filter((a) => typeof a?.code === "string")
        .map((a) => ({ code: String(a.code), name: String(a.name ?? a.code) }))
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
  }, [accountsQuery.data]);

  const journalQuery = useQuery({
    queryKey: [
      "finance-journal",
      activeTenant,
      selectedAccount || "ALL",
      fromDate,
      toDate,
      search,
      includeReversed,
    ],
    queryFn: () =>
      bomcadApi.getFinanceJournal(activeTenant, {
        ...(selectedAccount ? { account: selectedAccount } : {}),
        ...(fromDate ? { from: fromDate } : {}),
        ...(toDate ? { to: toDate } : {}),
        ...(search.trim() ? { q: search.trim() } : {}),
        include_reversed: includeReversed,
        order: "desc",
        limit: 200,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  useQueryErrorToast("General Ledger query", journalQuery.error, liveAuthenticated);

  const glModel = useMemo(() => {
    if (isLiveServerConnected) {
      const data = journalQuery.data;
      return {
        entries: data?.entries ?? [],
        total: data?.total ?? 0,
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
          e.description,
          ...e.lines.map((l) => `${l.account} ${l.account_name} ${l.memo}`),
        ]
          .join(" ")
          .toLowerCase();
        if (!hay.includes(needle)) return false;
      }
      return true;
    });
    return {
      entries: filtered,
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

  const toggleExpand = (id: string) => {
    setExpandedIds((prev) => {
      const next = new Set(prev);
      if (next.has(id)) next.delete(id);
      else next.add(id);
      return next;
    });
  };

  const inspectEntry = (entry: JournalEntryView) => {
    setSelectedId(entry.id);
    inspect({
      id: entry.id,
      kind: "General Ledger Entry",
      area: "books",
      title: entry.description || entry.reference || entry.id,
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
  const colSpan = selectedAccount ? 8 : 7;

  return (
    <div style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }} data-testid="general-ledger-panel">
      {selectedAccount && (
        <div className="kpi-grid" data-testid="gl-account-balance-strip">
          <div className="kpi-card">
            <span className="kpi-label">Filtered Account</span>
            <span className="kpi-value mono">{selectedAccount}</span>
            <span className="kpi-sub">{selectedAccountName ?? `Account ${selectedAccount}`}</span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Opening Balance</span>
            <span className="kpi-value money">
              {glModel.openingBalance !== undefined ? formatMoney(glModel.openingBalance) : "$0.00"}
            </span>
            <span className="kpi-sub">{fromDate ? `Before ${fromDate}` : "Beginning"}</span>
          </div>
          <div className="kpi-card">
            <span className="kpi-label">Closing Balance</span>
            <span className="kpi-value money">
              {glModel.closingBalance !== undefined ? formatMoney(glModel.closingBalance) : "$0.00"}
            </span>
            <span className="kpi-sub">{glModel.total} matching journal entries</span>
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
          <span className="badge badge-neutral mono">
            Showing {glModel.entries.length} of {glModel.total}
          </span>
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
            style={{ width: "auto", minWidth: 210, maxWidth: 280 }}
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

          <input
            type="date"
            className="input mono"
            style={{ width: 136 }}
            value={fromDate}
            onChange={(e) => setFromDate(e.target.value)}
            aria-label="General Ledger start date"
            data-testid="gl-from-date"
          />
          <input
            type="date"
            className="input mono"
            style={{ width: 136 }}
            value={toDate}
            onChange={(e) => setToDate(e.target.value)}
            aria-label="General Ledger end date"
            data-testid="gl-to-date"
          />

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

          {(selectedAccount || search || fromDate || toDate) && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                onSelectAccount("");
                setSearch("");
                setFromDate("");
                setToDate("");
              }}
            >
              <X size={12} />
              <span>Reset</span>
            </button>
          )}
        </div>

        {liveAuthenticated && journalQuery.error && (
          <div className="card-body">
            <div className="banner banner-error" style={{ justifyContent: "space-between", alignItems: "center" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
                <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
                <span>Unable to load General Ledger — {formatApiError(journalQuery.error).message}</span>
              </div>
              <button type="button" className="btn" onClick={() => void journalQuery.refetch()}>
                <RefreshCw size={12} />
                <span>Retry</span>
              </button>
            </div>
          </div>
        )}

        <div className="table-wrap">
          <table className="data-table">
            <thead>
              <tr>
                <th style={{ width: 34 }} />
                <th style={{ width: 102 }}>Date</th>
                <th style={{ width: 148 }}>Entry ID &amp; Ref</th>
                <th>Description</th>
                <th style={{ width: 92 }}>Status</th>
                <th className="align-right" style={{ width: 118 }}>Debits</th>
                <th className="align-right" style={{ width: 118 }}>Credits</th>
                {selectedAccount && (
                  <th className="align-right" style={{ width: 132 }}>Running Bal</th>
                )}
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
                        <td className="mono">{entry.date}</td>
                        <td className="mono">
                          <div style={{ fontWeight: 650 }}>{entry.id}</div>
                          {entry.reference && entry.reference !== entry.id && (
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {entry.reference}
                            </div>
                          )}
                        </td>
                        <td>
                          <div style={{ fontWeight: 550 }}>{entry.description || "Journal Entry"}</div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                            {entry.lines.length} line{entry.lines.length === 1 ? "" : "s"}
                          </div>
                        </td>
                        <td>
                          {entry.is_reversed ? (
                            <span className="badge badge-orange">Reversed</span>
                          ) : entry.reverses_entry_id ? (
                            <span className="badge badge-amber">Reversal</span>
                          ) : (
                            <span className="badge badge-green">Posted</span>
                          )}
                        </td>
                        <td className="align-right money">{formatMoney(entry.total_debit)}</td>
                        <td className="align-right money">{formatMoney(entry.total_credit)}</td>
                        {selectedAccount && (
                          <td className="align-right money" style={{ fontWeight: 650 }}>
                            {entry.running_balance !== undefined
                              ? formatMoney(entry.running_balance)
                              : "—"}
                          </td>
                        )}
                      </tr>

                      {isExpanded && (
                        <tr style={{ background: "var(--bg-panel)" }} data-testid={`gl-lines-${entry.id}`}>
                          <td />
                          <td colSpan={colSpan - 1} style={{ padding: "8px 12px" }}>
                            <table className="data-table" style={{ margin: 0 }}>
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
                                      <td className="mono" style={{ fontWeight: 600 }}>
                                        {line.account}
                                      </td>
                                      <td>{line.account_name}</td>
                                      <td style={{ color: "var(--text-secondary)", fontSize: "var(--text-xs)" }}>
                                        {line.memo || "—"}
                                      </td>
                                      <td className="align-right money">
                                        {dr > 0 ? formatMoney(dr) : "—"}
                                      </td>
                                      <td className="align-right money">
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
      </div>
    </div>
  );
}
