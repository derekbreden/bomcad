import React, { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import {
  Check,
  ListTree,
  Plus,
  Scale,
  Search,
  X,
} from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { useQueryErrorToast } from "../../../api/useQueryErrorToast";
import { RowActionMenu } from "../../../components/RowActionMenu";
import { DEMO_ACCOUNT_LINES } from "../../../data/demoWorkspace";
import { formatAccountRole } from "../../../lib/enumLabels";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import { ACCOUNT_ROLE_OPTIONS, SCHEDULE_F_TAX_LINES } from "./booksExportUtils";
import { OpeningBalancesModal } from "./CompanyTaxInfoModal";
import { LoadErrorBanner } from "./LoadErrorBanner";
import { useRegisterAccounts } from "./useRegisterAccounts";
import type { BooksAccountDto } from "../../../types/domain";

export interface CoaRow {
  code: string;
  name: string;
  accountType: "asset" | "liability" | "equity" | "revenue" | "expense";
  role: string;
  parentCode: string;
  active: boolean;
  isSystem: boolean;
  taxLineHint: string;
  balance?: string;
}

export interface ChartOfAccountsPanelProps {
  onViewRegister: (accountCode: string) => void;
  isAgProfile?: boolean;
  asOf?: string;
}

const ACCOUNT_TYPE_LABELS: Record<CoaRow["accountType"], string> = {
  asset: "Asset",
  liability: "Liability",
  equity: "Equity",
  revenue: "Revenue",
  expense: "Expense",
};

function normalizeAccountType(raw: string, code: string): CoaRow["accountType"] {
  const low = raw.trim().toLowerCase();
  if (low.includes("asset") || low.includes("contra")) return "asset";
  if (low.includes("liab") || low.includes("clearing")) return "liability";
  if (low.includes("equity")) return "equity";
  if (low.includes("rev") || low.includes("income")) return "revenue";
  if (low.includes("exp") || low.includes("cogs")) return "expense";
  if (code.startsWith("1")) return "asset";
  if (code.startsWith("2")) return "liability";
  if (code.startsWith("3")) return "equity";
  if (code.startsWith("4")) return "revenue";
  return "expense";
}

function defaultRoleForType(type: CoaRow["accountType"], code: string): string {
  switch (type) {
    case "asset":
      if (code.startsWith("11")) return "bank";
      if (code.startsWith("12")) return "receivable";
      if (code.startsWith("15") || code.startsWith("16")) return "fixed_asset";
      return "other";
    case "liability":
      if (code === "2050") return "credit_card";
      if (code === "2310" || code === "2510") return "operating_loc";
      if (code.startsWith("25")) return "loan_payable";
      return "payable";
    case "equity":
      return "equity";
    case "revenue":
      return "revenue";
    case "expense":
      if (code.startsWith("5")) return "cogs";
      return "expense";
  }
}

function extractLiveCoaRows(list: BooksAccountDto[] = []): CoaRow[] {
  return list
    .filter((a) => a && typeof a.code === "string" && a.code.trim().length > 0)
    .map((a) => {
      const code = String(a.code);
      return {
        code,
        name: String(a.name ?? `Account ${code}`),
        accountType: normalizeAccountType(String(a.account_type ?? ""), code),
        role: String(a.role ?? "other"),
        parentCode: typeof a.parent_code === "string" ? a.parent_code : "",
        active: a.active !== false,
        isSystem: Boolean(a.is_system),
        taxLineHint: String(a.tax_line_hint ?? ""),
        balance: a.balance,
      };
    })
    .sort((a, b) => a.code.localeCompare(b.code));
}

function buildDemoCoaRows(): CoaRow[] {
  return DEMO_ACCOUNT_LINES.map((line) => {
    const accountType: CoaRow["accountType"] =
      line.section === "asset_current" || line.section === "asset_fixed"
        ? "asset"
        : line.section === "liability_current" || line.section === "liability_long"
          ? "liability"
          : line.section === "equity"
            ? "equity"
            : line.section === "revenue"
              ? "revenue"
              : "expense";
    return {
      code: line.code,
      name: line.name,
      accountType,
      role: defaultRoleForType(accountType, line.code),
      parentCode: "",
      active: true,
      isSystem: ["1100", "1200", "2000", "2100", "3000"].includes(line.code),
      taxLineHint: "",
      balance: line.accrual,
    };
  }).sort((a, b) => a.code.localeCompare(b.code));
}

export function ChartOfAccountsPanel({
  onViewRegister,
  isAgProfile = false,
  asOf = todayIsoDate(),
}: ChartOfAccountsPanelProps) {
  const { activeTenant, activeCompany, isLiveServerConnected, liveAuthenticated, inspect, pushToast, reportApiError } =
    useAppState();
  const caps = useCapabilities();
  const canManageCoa = caps.can_manage_finance_master || caps.can_post_journal;
  const queryClient = useQueryClient();

  const [previewRows, setPreviewRows] = useState<CoaRow[]>(() => buildDemoCoaRows());
  const [search, setSearch] = useState("");
  const [typeFilter, setTypeFilter] = useState<"all" | CoaRow["accountType"]>("all");
  const [showInactive, setShowInactive] = useState(false);

  // Add account inline form state
  const [addOpen, setAddOpen] = useState(false);
  const [newCode, setNewCode] = useState("");
  const [newName, setNewName] = useState("");
  const [newType, setNewType] = useState<CoaRow["accountType"]>("expense");
  const [newScheduleHint, setNewScheduleHint] = useState("");
  const [creating, setCreating] = useState(false);

  // Inline edit state (name, tax line, role, parent_code)
  const [editingCode, setEditingCode] = useState<string | null>(null);
  const [editingName, setEditingName] = useState("");
  const [metaEditCode, setMetaEditCode] = useState<string | null>(null);
  const [metaRole, setMetaRole] = useState("expense");
  const [metaParentCode, setMetaParentCode] = useState("");
  const [metaTaxLine, setMetaTaxLine] = useState("");
  const [mutatingCode, setMutatingCode] = useState<string | null>(null);
  const [openingBalOpen, setOpeningBalOpen] = useState(false);

  const accountsQuery = useRegisterAccounts(asOf);
  const closing = `Closing balance · ${formatShortDate(asOf, true)}`;
  const amount = (row: CoaRow) => row.balance == null ? "—" : formatMoney(row.balance);

  useQueryErrorToast("the chart of accounts", accountsQuery.error, liveAuthenticated);

  const allRows = useMemo<CoaRow[]>(() => {
    if (isLiveServerConnected) {
      return extractLiveCoaRows(accountsQuery.data);
    }
    return previewRows;
  }, [isLiveServerConnected, accountsQuery.data, previewRows]);

  const filteredRows = useMemo(() => {
    const needle = search.trim().toLowerCase();
    return allRows.filter((acct) => {
      if (!showInactive && !acct.active) return false;
      if (typeFilter !== "all" && acct.accountType !== typeFilter) return false;
      if (needle) {
        const hay = `${acct.code} ${acct.name} ${acct.taxLineHint} ${acct.accountType}`.toLowerCase();
        if (!hay.includes(needle)) return false;
      }
      return true;
    });
  }, [allRows, search, typeFilter, showInactive]);

  const invalidateCoa = async () => {
    await Promise.all([
      queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["master-accounts", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["schedule-f", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
      queryClient.invalidateQueries({ queryKey: ["books-overview-statements", activeTenant] }),
    ]);
  };

  const handleCreateAccount = async (e: React.FormEvent) => {
    e.preventDefault();
    const code = newCode.trim();
    const name = newName.trim();
    if (!code || !name) {
      pushToast({ tone: "warn", title: "Account code and name are required" });
      return;
    }

    const role = defaultRoleForType(newType, code);
    const hint = newScheduleHint.trim();

    if (!isLiveServerConnected) {
      if (previewRows.some((r) => r.code === code)) {
        pushToast({ tone: "warn", title: `Account ${code} already exists` });
        return;
      }
      setPreviewRows((prev) =>
        [
          ...prev,
          {
            code,
            name,
            accountType: newType,
            role,
            parentCode: "",
            active: true,
            isSystem: false,
            taxLineHint: hint,
            balance: "0.00",
          },
        ].sort((a, b) => a.code.localeCompare(b.code)),
      );
      setNewCode("");
      setNewName("");
      setNewScheduleHint("");
      setAddOpen(false);
      pushToast({ tone: "ok", title: `Added account ${code} — ${name}` });
      return;
    }

    setCreating(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.accounts.create", {
        company: activeCompany,
        code,
        name,
        account_type: newType,
        role,
        ...(hint ? { tax_line_hint: hint } : {}),
      });
      await invalidateCoa();
      setNewCode("");
      setNewName("");
      setNewScheduleHint("");
      setAddOpen(false);
      pushToast({
        tone: "ok",
        title: `Added account ${code} — ${name}`,
        detail: `${ACCOUNT_TYPE_LABELS[newType]} account is now ready for posting.`,
      });
    } catch (err) {
      reportApiError(`Create account ${code}`, err);
    } finally {
      setCreating(false);
    }
  };

  const handleConfirmRename = async (acct: CoaRow) => {
    const trimmed = editingName.trim();
    if (!trimmed || trimmed === acct.name) {
      setEditingCode(null);
      return;
    }
    if (!isLiveServerConnected) {
      setPreviewRows((prev) =>
        prev.map((r) => (r.code === acct.code ? { ...r, name: trimmed } : r)),
      );
      setEditingCode(null);
      pushToast({ tone: "ok", title: `Renamed account ${acct.code} to "${trimmed}"` });
      return;
    }

    setMutatingCode(acct.code);
    try {
      await bomcadApi.booksOp(activeTenant, "books.accounts.rename", {
        company: activeCompany,
        code: acct.code,
        new_name: trimmed,
      });
      await invalidateCoa();
      setEditingCode(null);
      pushToast({
        tone: "ok",
        title: `Renamed account ${acct.code} to "${trimmed}"`,
        detail: "All historical ledger entries remain intact.",
      });
    } catch (err) {
      reportApiError(`Rename account ${acct.code}`, err);
    } finally {
      setMutatingCode(null);
    }
  };

  const handleUpdateTaxLine = async (acct: CoaRow, nextTaxLine: string) => {
    const cleanHint = nextTaxLine.trim();
    if (cleanHint === acct.taxLineHint) return;
    if (!isLiveServerConnected) {
      setPreviewRows((prev) =>
        prev.map((r) => (r.code === acct.code ? { ...r, taxLineHint: cleanHint } : r)),
      );
      pushToast({
        tone: "ok",
        title: `Mapped ${acct.code} tax line`,
        detail: cleanHint || "Cleared tax line mapping.",
      });
      return;
    }

    setMutatingCode(acct.code);
    try {
      await bomcadApi.updateBooksAccount(activeTenant, {
        company: activeCompany,
        code: acct.code,
        tax_line_hint: cleanHint || null,
      });
      await invalidateCoa();
      pushToast({
        tone: "ok",
        title: `Updated tax line for ${acct.code}`,
        detail: cleanHint || "Tax line cleared.",
      });
    } catch (err) {
      reportApiError(`Update tax line for ${acct.code}`, err);
    } finally {
      setMutatingCode(null);
    }
  };

  const handleSaveAccountMeta = async (acct: CoaRow) => {
    const cleanParent = metaParentCode.trim();
    const cleanHint = metaTaxLine.trim();
    if (!isLiveServerConnected) {
      setPreviewRows((prev) =>
        prev.map((r) =>
          r.code === acct.code
            ? { ...r, role: metaRole, parentCode: cleanParent, taxLineHint: cleanHint }
            : r,
        ),
      );
      setMetaEditCode(null);
      pushToast({ tone: "ok", title: `Updated settings for account ${acct.code}` });
      return;
    }

    setMutatingCode(acct.code);
    try {
      await bomcadApi.updateBooksAccount(activeTenant, {
        company: activeCompany,
        code: acct.code,
        role: metaRole,
        parent_code: cleanParent || null,
        tax_line_hint: cleanHint || null,
      });
      await invalidateCoa();
      setMetaEditCode(null);
      pushToast({
        tone: "ok",
        title: `Updated account ${acct.code} (${acct.name})`,
        detail: `Role: ${metaRole}${cleanParent ? ` · Parent: ${cleanParent}` : ""}${cleanHint ? ` · ${cleanHint}` : ""}`,
      });
    } catch (err) {
      reportApiError(`Update account ${acct.code}`, err);
    } finally {
      setMutatingCode(null);
    }
  };

  const handleToggleActive = async (acct: CoaRow) => {
    const nextActive = !acct.active;
    if (!isLiveServerConnected) {
      setPreviewRows((prev) =>
        prev.map((r) => (r.code === acct.code ? { ...r, active: nextActive } : r)),
      );
      pushToast({
        tone: "ok",
        title: nextActive ? `Reactivated account ${acct.code}` : `Deactivated account ${acct.code}`,
      });
      return;
    }

    setMutatingCode(acct.code);
    try {
      await bomcadApi.booksOp(activeTenant, "books.accounts.deactivate", {
        company: activeCompany,
        code: acct.code,
        active: nextActive,
      });
      await invalidateCoa();
      pushToast({
        tone: "ok",
        title: nextActive ? `Reactivated account ${acct.code}` : `Deactivated account ${acct.code}`,
        detail: acct.name,
      });
    } catch (err) {
      reportApiError(`${nextActive ? "Reactivate" : "Deactivate"} account ${acct.code}`, err);
    } finally {
      setMutatingCode(null);
    }
  };

  const inspectAccount = (acct: CoaRow) => {
    inspect({
      id: `GL-${acct.code}`,
      kind: `Chart of Accounts · ${ACCOUNT_TYPE_LABELS[acct.accountType]}`,
      area: "books",
      title: acct.name,
      subtitle: acct.taxLineHint || undefined,
      status: {
        label: acct.active ? "Active" : "Inactive",
        tone: acct.active ? "green" : "neutral",
      },
      deepLink: `bomcad://${activeTenant}/books/reports/chart-of-accounts?account=${acct.code}`,
      sections: [
        {
          title: "Account Details",
          items: [
            { label: "Account Code", value: acct.code, mono: true },
            { label: "Type", value: ACCOUNT_TYPE_LABELS[acct.accountType] },
            { label: closing, value: amount(acct), mono: true },
            { label: "Status", value: acct.active ? "Active" : "Inactive" },
            ...(acct.taxLineHint
              ? [{ label: "Tax / Schedule Line", value: acct.taxLineHint }]
              : []),
          ],
        },
      ],
    });
  };

  return (
    <div className="card" data-testid="chart-of-accounts-panel">
      <div className="card-header" style={{ flexWrap: "wrap", gap: 10 }}>
        <h2 className="card-title">
          <ListTree size={14} />
          <span>Chart of Accounts ({filteredRows.length})</span>
        </h2>
        <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
          {caps.can_post_journal && (
            <button
              type="button"
              className="btn"
              onClick={() => setOpeningBalOpen(true)}
              data-testid="coa-opening-balances-btn"
            >
              <Scale size={13} />
              <span>Enter Opening Balances</span>
            </button>
          )}
          {canManageCoa && (
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => setAddOpen((v) => !v)}
              data-testid="coa-add-account-btn"
            >
              <Plus size={13} />
              <span>{addOpen ? "Cancel" : "Add Account"}</span>
            </button>
          )}
        </div>
      </div>

      {/* Inline Add Account Form */}
      {addOpen && (
        <form
          onSubmit={(e) => void handleCreateAccount(e)}
          data-testid="coa-add-account-form"
          style={{
            padding: "12px 14px",
            borderBottom: "1px solid var(--border-hairline)",
            background: "var(--bg-panel)",
            display: "flex",
            flexDirection: "column",
            gap: 10,
          }}
        >
          <div style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>Add New Account</div>
          <div className="form-grid">
            <div className="field">
              <label htmlFor="coa-new-code">Account Code</label>
              <input
                id="coa-new-code"
                className="input mono"
                placeholder="e.g. 6415"
                value={newCode}
                onChange={(e) => setNewCode(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="coa-new-name">Account Name</label>
              <input
                id="coa-new-name"
                className="input"
                placeholder={isAgProfile ? "e.g. Crop Insurance" : "e.g. Shop Equipment Rental"}
                value={newName}
                onChange={(e) => setNewName(e.target.value)}
                required
              />
            </div>
            <div className="field">
              <label htmlFor="coa-new-type">Account Type</label>
              <select
                id="coa-new-type"
                className="select"
                value={newType}
                onChange={(e) => setNewType(e.target.value as CoaRow["accountType"])}
              >
                <option value="asset">Asset</option>
                <option value="liability">Liability</option>
                <option value="equity">Equity</option>
                <option value="revenue">Revenue</option>
                <option value="expense">Expense</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="coa-new-tax">
                {isAgProfile ? "Schedule F Line (Optional)" : "Tax Line Hint (Optional)"}
              </label>
              <input
                id="coa-new-tax"
                list="coa-schedule-f-lines"
                className="input"
                placeholder={isAgProfile ? "e.g. Schedule F Line 20" : "e.g. Schedule C Line 15"}
                value={newScheduleHint}
                onChange={(e) => setNewScheduleHint(e.target.value)}
              />
              <datalist id="coa-schedule-f-lines">
                {SCHEDULE_F_TAX_LINES.map((line) => (
                  <option key={line.value} value={line.value}>
                    {line.label}
                  </option>
                ))}
              </datalist>
            </div>
          </div>
          <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
            <button type="button" className="btn" onClick={() => setAddOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              className="btn btn-primary"
              disabled={creating}
              data-testid="coa-create-submit-btn"
            >
              {creating ? "Creating…" : "Create Account"}
            </button>
          </div>
        </form>
      )}

      {/* Filter Bar */}
      <div
        className="card-body"
        style={{
          display: "flex",
          alignItems: "center",
          gap: 10,
          flexWrap: "wrap",
          borderBottom: "1px solid var(--border-hairline)",
          paddingTop: 10,
          paddingBottom: 10,
        }}
      >
        <div style={{ position: "relative", flex: "1 1 210px", maxWidth: 320 }}>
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
            placeholder="Search by code, account name, or tax line…"
            value={search}
            onChange={(e) => setSearch(e.target.value)}
            data-testid="coa-search-input"
            aria-label="Search Chart of Accounts"
          />
        </div>

        <div className="segmented books-account-filters" role="group" aria-label="Filter by account type">
          {(["all", "asset", "liability", "equity", "revenue", "expense"] as const).map((t) => (
            <button
              key={t}
              type="button"
              className={typeFilter === t ? "active" : ""}
              onClick={() => setTypeFilter(t)}
              data-testid={`coa-filter-${t}`}
            >
              {t === "all" ? "All" : ACCOUNT_TYPE_LABELS[t]}
            </button>
          ))}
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
            checked={showInactive}
            onChange={(e) => setShowInactive(e.target.checked)}
            data-testid="coa-show-inactive"
          />
          <span>Show inactive</span>
        </label>
      </div>

      {liveAuthenticated && accountsQuery.error && (
        <div className="card-body">
          <LoadErrorBanner
            what="the chart of accounts"
            error={accountsQuery.error}
            onRetry={() => void accountsQuery.refetch()}
          />
        </div>
      )}

      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead>
            <tr>
              <th style={{ width: 90 }}>Code</th>
              <th>Account Name</th>
              <th style={{ width: 108 }}>Type</th>
              <th>Tax / Schedule Line</th>
              <th style={{ width: 88 }}>Status</th>
              <th className="align-right" style={{ width: 146 }}>
                Closing balance
                <div className="cell-muted">{formatShortDate(asOf, true)}</div>
              </th>
              <th className="align-right" style={{ width: 250 }}>Actions</th>
            </tr>
          </thead>
          <tbody>
            {liveAuthenticated && accountsQuery.isLoading && filteredRows.length === 0 ? (
              <tr>
                <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                  Loading Chart of Accounts…
                </td>
              </tr>
            ) : filteredRows.length === 0 ? (
              <tr>
                <td colSpan={7} style={{ textAlign: "center", color: "var(--text-muted)", padding: 20 }}>
                  No accounts match your filter.
                </td>
              </tr>
            ) : (
              filteredRows.map((acct) => {
                const isEditing = editingCode === acct.code;
                const isMetaEditing = metaEditCode === acct.code;
                const isBusy = mutatingCode === acct.code;
                const taxOptionsHasCurrent =
                  !acct.taxLineHint ||
                  SCHEDULE_F_TAX_LINES.some((opt) => opt.value === acct.taxLineHint);
                return (
                  <React.Fragment key={acct.code}>
                  <tr
                    style={{ opacity: acct.active ? 1 : 0.6, cursor: "pointer" }}
                    onClick={() => inspectAccount(acct)}
                  >
                    <td className="mono" style={{ fontWeight: 650 }}>
                      <div>{acct.code}</div>
                      {acct.parentCode && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          ↳ {acct.parentCode}
                        </div>
                      )}
                    </td>
                    <td data-label="Account Name" onClick={(e) => isEditing && e.stopPropagation()}>
                      {isEditing ? (
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 4 }}>
                          <input
                            className="input"
                            style={{ minWidth: 180 }}
                            value={editingName}
                            onChange={(e) => setEditingName(e.target.value)}
                            onKeyDown={(e) => {
                              if (e.key === "Enter") {
                                e.preventDefault();
                                void handleConfirmRename(acct);
                              } else if (e.key === "Escape") {
                                setEditingCode(null);
                              }
                            }}
                            autoFocus
                            data-testid={`coa-rename-input-${acct.code}`}
                          />
                          <button
                            type="button"
                            className="btn btn-primary btn-icon"
                            disabled={isBusy}
                            aria-label="Save account name"
                            onClick={() => void handleConfirmRename(acct)}
                            data-testid={`coa-rename-save-${acct.code}`}
                          >
                            <Check size={12} />
                          </button>
                          <button
                            type="button"
                            className="btn btn-ghost btn-icon"
                            aria-label="Cancel rename"
                            onClick={() => setEditingCode(null)}
                          >
                            <X size={12} />
                          </button>
                        </div>
                      ) : (
                        <span style={{ fontWeight: 550 }}>{acct.name}</span>
                      )}
                    </td>
                    <td data-label="Type">
                      {ACCOUNT_TYPE_LABELS[acct.accountType]}
                    </td>
                    <td data-label="Tax / Schedule Line" onClick={(e) => e.stopPropagation()}>
                      <select
                        aria-label={`Tax line for ${acct.code}`}
                        data-testid={`coa-tax-line-select-${acct.code}`}
                        className="select"
                        style={{
                          fontSize: "var(--text-xs)",
                          padding: "3px 6px",
                          minWidth: 175,
                        }}
                        disabled={isBusy || !canManageCoa}
                        value={acct.taxLineHint}
                        onChange={(e) => void handleUpdateTaxLine(acct, e.target.value)}
                      >
                        <option value="">— Unassigned —</option>
                        {!taxOptionsHasCurrent && (
                          <option value={acct.taxLineHint}>{acct.taxLineHint}</option>
                        )}
                        {SCHEDULE_F_TAX_LINES.map((line) => (
                          <option key={line.value} value={line.value}>
                            {line.label}
                          </option>
                        ))}
                      </select>
                    </td>
                    <td data-label="Status">
                      <span className={acct.active ? undefined : "cell-muted"}>{acct.active ? "Active" : "Inactive"}</span>
                    </td>
                    <td data-label="Closing balance" title={closing} data-testid={`coa-balance-${acct.code}`}
                      className={`align-right money ${
                        parseDecimal(acct.balance) < 0 ? "money-neg" : ""
                      }`}
                    >
                      {amount(acct)}
                    </td>
                    <td className="align-right" onClick={(e) => e.stopPropagation()}>
                      <RowActionMenu
                        menuLabel={`Actions for account ${acct.code}`}
                        primary={{
                          label: "Register",
                          onClick: () => onViewRegister(acct.code),
                          testId: `coa-view-register-${acct.code}`,
                        }}
                        secondary={
                          canManageCoa
                            ? {
                                label: "Details",
                                disabled: isBusy,
                                onClick: () => {
                                  if (isMetaEditing) {
                                    setMetaEditCode(null);
                                  } else {
                                    setMetaEditCode(acct.code);
                                    setMetaRole(acct.role || "other");
                                    setMetaParentCode(acct.parentCode || "");
                                    setMetaTaxLine(acct.taxLineHint || "");
                                  }
                                },
                                testId: `coa-edit-meta-btn-${acct.code}`,
                              }
                            : undefined
                        }
                        overflow={
                          canManageCoa
                            ? [
                                {
                                  label: "Rename Account",
                                  disabled: isBusy,
                                  onClick: () => {
                                    setEditingCode(acct.code);
                                    setEditingName(acct.name);
                                  },
                                  testId: `coa-rename-btn-${acct.code}`,
                                },
                                {
                                  label: acct.active ? "Deactivate" : "Reactivate",
                                  tone: acct.active ? "danger" : "default",
                                  dividerBefore: true,
                                  disabled: isBusy,
                                  onClick: () => void handleToggleActive(acct),
                                  testId: `coa-toggle-active-${acct.code}`,
                                },
                              ]
                            : undefined
                        }
                      />
                    </td>
                  </tr>
                  {isMetaEditing && (
                    <tr
                      style={{ background: "var(--bg-panel)" }}
                      data-testid={`coa-meta-row-${acct.code}`}
                      onClick={(e) => e.stopPropagation()}
                    >
                      <td colSpan={7} style={{ padding: "10px 14px" }}>
                        <div
                          style={{
                            display: "flex",
                            gap: 10,
                            flexWrap: "wrap",
                            alignItems: "flex-end",
                          }}
                        >
                          <div className="field" style={{ minWidth: 180 }}>
                            <label htmlFor={`coa-role-${acct.code}`}>Account Role</label>
                            <select
                              id={`coa-role-${acct.code}`}
                              className="select"
                              value={metaRole}
                              onChange={(e) => setMetaRole(e.target.value)}
                            >
                              {metaRole && !ACCOUNT_ROLE_OPTIONS.some((opt) => opt.value === metaRole) && (
                                <option value={metaRole}>{formatAccountRole(metaRole)}</option>
                              )}
                              {ACCOUNT_ROLE_OPTIONS.map((opt) => (
                                <option key={opt.value} value={opt.value}>
                                  {opt.label}
                                </option>
                              ))}
                            </select>
                          </div>
                          <div className="field" style={{ minWidth: 140 }}>
                            <label htmlFor={`coa-parent-${acct.code}`}>Parent Code (Sub-account)</label>
                            <input
                              id={`coa-parent-${acct.code}`}
                              className="input mono"
                              placeholder="Optional, e.g. 5100"
                              value={metaParentCode}
                              onChange={(e) => setMetaParentCode(e.target.value)}
                            />
                          </div>
                          <div className="field" style={{ flex: 1, minWidth: 200 }}>
                            <label htmlFor={`coa-tax-custom-${acct.code}`}>
                              Schedule F / Tax Line Hint
                            </label>
                            <input
                              id={`coa-tax-custom-${acct.code}`}
                              list="coa-schedule-f-lines"
                              className="input"
                              placeholder="e.g. Schedule F Line 19"
                              value={metaTaxLine}
                              onChange={(e) => setMetaTaxLine(e.target.value)}
                            />
                          </div>
                          <div style={{ display: "flex", gap: 6 }}>
                            <button
                              type="button"
                              className="btn"
                              onClick={() => setMetaEditCode(null)}
                            >
                              Cancel
                            </button>
                            <button
                              type="button"
                              className="btn btn-primary"
                              disabled={isBusy}
                              onClick={() => void handleSaveAccountMeta(acct)}
                              data-testid={`coa-meta-save-${acct.code}`}
                            >
                              Save Details
                            </button>
                          </div>
                        </div>
                      </td>
                    </tr>
                  )}
                  </React.Fragment>
                );
              })
            )}
          </tbody>
        </table>
      </div>
      <OpeningBalancesModal
        open={openingBalOpen}
        onClose={() => setOpeningBalOpen(false)}
        accounts={allRows.filter(a => a.active).map((a) => ({
          code: a.code,
          name: a.name,
          accountType: a.accountType,
        }))}
      />
    </div>
  );
}
