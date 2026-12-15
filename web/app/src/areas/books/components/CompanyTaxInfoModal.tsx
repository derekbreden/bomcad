import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, Building2, CheckCircle2, Plus, Scale, Trash2 } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { CompanyRecord } from "../../../types/domain";
import { AccountSearchSelect } from "./AccountSearchSelect";

export type CompanyEntityType = "sole_prop" | "llc" | "partnership" | "s_corp" | "c_corp";

const VALID_ENTITY_TYPES = new Set<CompanyEntityType>([
  "sole_prop",
  "llc",
  "partnership",
  "s_corp",
  "c_corp",
]);

const FISCAL_YEAR_OPTIONS: Array<{ startMonth: number; label: string }> = [
  { startMonth: 1, label: "January – December (Calendar Year · ends Dec 31)" },
  { startMonth: 2, label: "February – January (ends Jan 31)" },
  { startMonth: 3, label: "March – February (ends Feb 28/29)" },
  { startMonth: 4, label: "April – March (ends Mar 31)" },
  { startMonth: 5, label: "May – April (ends Apr 30)" },
  { startMonth: 6, label: "June – May (ends May 31)" },
  { startMonth: 7, label: "July – June (ends Jun 30)" },
  { startMonth: 8, label: "August – July (ends Jul 31)" },
  { startMonth: 9, label: "September – August (ends Aug 31)" },
  { startMonth: 10, label: "October – September (ends Sep 30)" },
  { startMonth: 11, label: "November – October (ends Oct 31)" },
  { startMonth: 12, label: "December – November (ends Nov 30)" },
];

function taxProfileStorageKey(tenant: string, company?: string): string {
  return `bomcad.books.companyTaxProfile.${tenant}.${company || "default"}`;
}

function readStoredTaxProfile(
  tenant: string,
  company?: string,
): { entityType?: CompanyEntityType; fiscalYearStartMonth?: number } {
  try {
    const raw = localStorage.getItem(taxProfileStorageKey(tenant, company));
    if (!raw) return {};
    const parsed = JSON.parse(raw) as Record<string, unknown>;
    const entityType =
      typeof parsed.entityType === "string" &&
      VALID_ENTITY_TYPES.has(parsed.entityType as CompanyEntityType)
        ? (parsed.entityType as CompanyEntityType)
        : undefined;
    const month = Number(parsed.fiscalYearStartMonth);
    const fiscalYearStartMonth =
      Number.isInteger(month) && month >= 1 && month <= 12 ? month : undefined;
    return { entityType, fiscalYearStartMonth };
  } catch {
    return {};
  }
}

function writeStoredTaxProfile(
  tenant: string,
  company: string | undefined,
  profile: { entityType: CompanyEntityType; fiscalYearStartMonth: number },
): void {
  try {
    localStorage.setItem(taxProfileStorageKey(tenant, company), JSON.stringify(profile));
  } catch {
    // Ignore restricted storage contexts.
  }
}

/**
 * Auto-defaults to prior year during Jan–Apr tax filing season, otherwise current year.
 */
export function defaultTaxYear(now: Date = new Date()): number {
  const year = now.getFullYear();
  const month = now.getMonth() + 1; // 1..12
  return month <= 4 ? year - 1 : year;
}

export function getTaxYearOptions(now: Date = new Date()): number[] {
  const year = now.getFullYear();
  const set = new Set<number>([2024, 2025, 2026, 2027, year - 2, year - 1, year, year + 1]);
  return Array.from(set).sort((a, b) => a - b);
}

export interface TaxYearSelectProps {
  value: number;
  onChange: (year: number) => void;
  id?: string;
  ariaLabel?: string;
  testId?: string;
}

export function TaxYearSelect({
  value,
  onChange,
  id,
  ariaLabel = "Tax Year",
  testId,
}: TaxYearSelectProps) {
  const options = useMemo(() => getTaxYearOptions(), []);
  return (
    <select
      id={id}
      aria-label={ariaLabel}
      data-testid={testId}
      className="select mono"
      style={{ width: "auto", minWidth: 92 }}
      value={value}
      onChange={(e) => onChange(Number(e.target.value) || defaultTaxYear())}
    >
      {options.map((yr) => (
        <option key={yr} value={yr}>
          Tax Year {yr}
        </option>
      ))}
    </select>
  );
}

export interface CompanyTaxInfoModalProps {
  open: boolean;
  onClose: () => void;
  isFarm?: boolean;
  onSaved?: () => void;
}

export function CompanyTaxInfoModal({
  open,
  onClose,
  isFarm = false,
  onSaved,
}: CompanyTaxInfoModalProps) {
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const companyCode = activeTenantObj?.companies?.[0];

  const brandingQuery = useQuery({
    queryKey: ["company-branding", activeTenant, companyCode],
    queryFn: () => bomcadApi.getCompanyBranding(activeTenant, companyCode),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const companiesQuery = useQuery({
    queryKey: ["master-companies", activeTenant, companyCode],
    queryFn: () => bomcadApi.listMaster<CompanyRecord>(activeTenant, "companies", { limit: 10 }),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const activeCompanyItem = useMemo(() => {
    const items = companiesQuery.data?.items ?? [];
    if (companyCode) {
      const exact = items.find(
        (item) => item.id === companyCode || item.data?.company_code === companyCode,
      );
      if (exact) return exact;
    }
    return items[0] ?? null;
  }, [companiesQuery.data, companyCode]);

  const [legalName, setLegalName] = useState("");
  const [taxId, setTaxId] = useState("");
  const [entityType, setEntityType] = useState<CompanyEntityType>(isFarm ? "sole_prop" : "llc");
  const [fiscalYearStartMonth, setFiscalYearStartMonth] = useState<number>(1);
  const [street, setStreet] = useState("");
  const [city, setCity] = useState("");
  const [stateCode, setStateCode] = useState("");
  const [postalCode, setPostalCode] = useState("");
  const [phone, setPhone] = useState("");
  const [email, setEmail] = useState("");
  const [saving, setSaving] = useState(false);

  useEffect(() => {
    if (!open) return;
    const b = brandingQuery.data;
    const stored = readStoredTaxProfile(activeTenant, companyCode);
    const serverMonth = activeCompanyItem?.data?.fiscal_year_start_month;
    const resolvedMonth =
      typeof serverMonth === "number" && serverMonth >= 1 && serverMonth <= 12
        ? serverMonth
        : (stored.fiscalYearStartMonth ?? 1);
    setEntityType(stored.entityType ?? (isFarm ? "sole_prop" : "llc"));
    setFiscalYearStartMonth(resolvedMonth);
    if (b) {
      setLegalName(b.legal_name ?? activeTenantObj?.legal_name ?? "");
      setTaxId(b.tax_id ?? "");
      setStreet(b.street ?? "");
      setCity(b.city ?? "");
      setStateCode(b.state ?? "");
      setPostalCode(b.postal_code ?? "");
      setPhone(b.phone ?? "");
      setEmail(b.email ?? "");
    } else {
      setLegalName(activeTenantObj?.legal_name ?? "");
      setTaxId("");
      setStreet("");
      setCity("");
      setStateCode("");
      setPostalCode("");
      setPhone("");
      setEmail("");
    }
  }, [
    open,
    brandingQuery.data,
    activeCompanyItem,
    activeTenant,
    companyCode,
    activeTenantObj?.legal_name,
    isFarm,
  ]);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!legalName.trim()) {
      pushToast({ tone: "warn", title: "Legal business name is required" });
      return;
    }

    writeStoredTaxProfile(activeTenant, companyCode, {
      entityType,
      fiscalYearStartMonth,
    });

    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: `Saved ${isFarm ? "Farm" : "Company"} Tax Info (${legalName.trim()})`,
        detail: "Preview mode — sign in to save permanently to your workspace.",
      });
      onSaved?.();
      onClose();
      return;
    }

    setSaving(true);
    try {
      await bomcadApi.setCompanyBranding(activeTenant, {
        company: companyCode,
        legal_name: legalName.trim(),
        tax_id: taxId.trim(),
        street: street.trim(),
        city: city.trim(),
        state: stateCode.trim().toUpperCase(),
        postal_code: postalCode.trim(),
        phone: phone.trim(),
        email: email.trim(),
      });
      if (
        activeCompanyItem &&
        activeCompanyItem.data?.fiscal_year_start_month !== fiscalYearStartMonth
      ) {
        try {
          const latestList = await bomcadApi.listMaster<CompanyRecord>(activeTenant, "companies", {
            limit: 10,
          });
          const latest =
            latestList.items.find(
              (item) =>
                item.id === activeCompanyItem.id ||
                (companyCode && item.data?.company_code === companyCode),
            ) ?? latestList.items[0];
          if (latest) {
            await bomcadApi.updateMaster(activeTenant, "companies", latest.id, latest.version, {
              ...(latest.data as unknown as Record<string, unknown>),
              fiscal_year_start_month: fiscalYearStartMonth,
            });
          }
        } catch {
          // Standalone vaults without master company records still persist branding above.
        }
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["company-branding", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["master-companies", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-1099", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Saved ${isFarm ? "Farm" : "Company"} Tax Info`,
        detail: taxId.trim()
          ? `${legalName.trim()} · EIN ${taxId.trim()} ready for 1099-IRIS, checks, and invoices.`
          : `${legalName.trim()} updated.`,
      });
      onSaved?.();
      onClose();
    } catch (err) {
      reportApiError("Save company tax information", err);
    } finally {
      setSaving(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title={isFarm ? "Farm / Company Tax Information" : "Company Tax & Payer Information"}
      subtitle="Used as payer details on IRS 1099-IRIS exports, printed checks, customer invoices, and CPA packages."
      variant="modal"
      width="md"
      testId="company-tax-info-modal"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={saving}>
            Cancel
          </button>
          <button
            type="submit"
            form="company-tax-info-form"
            className="btn btn-primary"
            disabled={saving}
            data-testid="company-tax-info-save-btn"
          >
            <Building2 size={13} />
            <span>{saving ? "Saving…" : "Save Tax Info"}</span>
          </button>
        </>
      }
    >
      <form
        id="company-tax-info-form"
        onSubmit={(e) => void handleSave(e)}
        style={{ display: "flex", flexDirection: "column", gap: 10 }}
      >
        {brandingQuery.isLoading && (
          <div className="banner banner-info">Loading saved company tax details…</div>
        )}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="co-tax-legal-name">Legal Name</label>
            <input
              id="co-tax-legal-name"
              className="input"
              placeholder={isFarm ? "e.g. Callahan Family Farms LLC" : "e.g. Acme Manufacturing LLC"}
              value={legalName}
              onChange={(e) => setLegalName(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="co-tax-ein">Federal EIN / Tax ID</label>
            <input
              id="co-tax-ein"
              className="input mono"
              placeholder="XX-XXXXXXX"
              value={taxId}
              onChange={(e) => setTaxId(e.target.value)}
            />
          </div>
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="co-tax-entity-type">Entity Type</label>
            <select
              id="co-tax-entity-type"
              className="select"
              data-testid="company-tax-entity-type"
              value={entityType}
              onChange={(e) => setEntityType(e.target.value as CompanyEntityType)}
            >
              <option value="sole_prop">
                {isFarm ? "Sole Proprietorship (Schedule F)" : "Sole Proprietorship (Schedule C)"}
              </option>
              <option value="llc">Limited Liability Company (LLC)</option>
              <option value="partnership">Partnership (Form 1065)</option>
              <option value="s_corp">S-Corporation (Form 1120-S)</option>
              <option value="c_corp">C-Corporation (Form 1120)</option>
            </select>
          </div>
          <div className="field">
            <label htmlFor="co-tax-fiscal-year">
              {isFarm ? "Tax Year / Fiscal Year Start" : "Fiscal Year Start / Tax Year End"}
            </label>
            <select
              id="co-tax-fiscal-year"
              className="select"
              data-testid="company-tax-fiscal-year"
              value={fiscalYearStartMonth}
              onChange={(e) => setFiscalYearStartMonth(Number(e.target.value) || 1)}
            >
              {FISCAL_YEAR_OPTIONS.map((opt) => (
                <option key={opt.startMonth} value={opt.startMonth}>
                  {opt.label}
                </option>
              ))}
            </select>
          </div>
        </div>
        <div className="field">
          <label htmlFor="co-tax-street">Street Address</label>
          <input
            id="co-tax-street"
            className="input"
            placeholder="e.g. 420 County Road 14"
            value={street}
            onChange={(e) => setStreet(e.target.value)}
          />
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="co-tax-city">City</label>
            <input
              id="co-tax-city"
              className="input"
              placeholder="e.g. York"
              value={city}
              onChange={(e) => setCity(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="co-tax-state">State</label>
            <input
              id="co-tax-state"
              className="input mono"
              maxLength={2}
              placeholder="NE"
              value={stateCode}
              onChange={(e) => setStateCode(e.target.value.toUpperCase())}
            />
          </div>
          <div className="field">
            <label htmlFor="co-tax-zip">ZIP / Postal Code</label>
            <input
              id="co-tax-zip"
              className="input mono"
              placeholder="68467"
              value={postalCode}
              onChange={(e) => setPostalCode(e.target.value)}
            />
          </div>
        </div>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="co-tax-phone">Phone (Optional)</label>
            <input
              id="co-tax-phone"
              className="input"
              placeholder="(402) 555-0140"
              value={phone}
              onChange={(e) => setPhone(e.target.value)}
            />
          </div>
          <div className="field">
            <label htmlFor="co-tax-email">Email (Optional)</label>
            <input
              id="co-tax-email"
              type="email"
              className="input"
              placeholder="books@example.com"
              value={email}
              onChange={(e) => setEmail(e.target.value)}
            />
          </div>
        </div>
      </form>
    </DrawerModal>
  );
}

interface OpeningLineDraft {
  id: string;
  account: string;
  side: "debit" | "credit";
  amount: string;
}

export interface OpeningBalancesModalProps {
  open: boolean;
  onClose: () => void;
  accounts?: Array<{ code: string; name: string; accountType?: string }>;
}

const DEFAULT_BS_ACCOUNTS = [
  { code: "1100", name: "Operating Checking", accountType: "asset" },
  { code: "1110", name: "Reserve / Savings", accountType: "asset" },
  { code: "1200", name: "Accounts Receivable", accountType: "asset" },
  { code: "1510", name: "Machinery & Equipment", accountType: "asset" },
  { code: "2050", name: "Business Credit Card", accountType: "liability" },
  { code: "2100", name: "Accounts Payable", accountType: "liability" },
  { code: "2310", name: "Operating Line of Credit", accountType: "liability" },
  { code: "2500", name: "Equipment & Real Estate Loans", accountType: "liability" },
  { code: "3000", name: "Owner's Equity / Opening Balance Equity", accountType: "equity" },
];

export function OpeningBalancesModal({ open, onClose, accounts }: OpeningBalancesModalProps) {
  const { activeTenant, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();

  const accountsQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: open && liveAuthenticated && (!accounts || accounts.length === 0),
    retry: false,
  });

  const bsAccounts = useMemo(() => {
    const source =
      accounts && accounts.length > 0
        ? accounts
        : (() => {
            const raw = accountsQuery.data;
            const list = Array.isArray(raw)
              ? raw
              : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).accounts)
                ? ((raw as Record<string, unknown>).accounts as unknown[])
                : [];
            return (list as Array<Record<string, unknown>>)
              .filter((a) => typeof a?.code === "string")
              .map((a) => ({
                code: String(a.code),
                name: String(a.name ?? a.code),
                accountType: String(a.account_type ?? ""),
              }));
          })();
    const filtered = source.filter((a) => {
      const t = (a.accountType ?? "").toLowerCase();
      if (t) return t.includes("asset") || t.includes("liab") || t.includes("equity");
      return a.code.startsWith("1") || a.code.startsWith("2") || a.code.startsWith("3");
    });
    return filtered.length > 0 ? filtered : DEFAULT_BS_ACCOUNTS;
  }, [accounts, accountsQuery.data]);

  const [entryId, setEntryId] = useState(() => `OB-${todayIsoDate().slice(0, 4)}-01`);
  const [date, setDate] = useState(() => `${new Date().getFullYear()}-01-01`);
  const [memo, setMemo] = useState("Beginning balances for starting books");
  const [lines, setLines] = useState<OpeningLineDraft[]>([
    { id: "ob-1", account: "1100", side: "debit", amount: "" },
    { id: "ob-2", account: "3000", side: "credit", amount: "" },
  ]);
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setEntryId(`OB-${todayIsoDate().replace(/-/g, "")}-${Math.floor(10 + Math.random() * 89)}`);
  }, [open]);

  const totals = useMemo(() => {
    let dr = 0;
    let cr = 0;
    for (const l of lines) {
      const amt = parseDecimal(l.amount);
      if (amt <= 0) continue;
      if (l.side === "debit") dr += amt;
      else cr += amt;
    }
    const diff = Math.round((dr - cr) * 100) / 100;
    return {
      debits: dr,
      credits: cr,
      diff,
      balanced: dr > 0 && Math.abs(diff) < 0.005,
    };
  }, [lines]);

  const handleAutoBalanceEquity = () => {
    if (Math.abs(totals.diff) < 0.005) return;
    const neededSide: "debit" | "credit" = totals.diff > 0 ? "credit" : "debit";
    const neededAmt = Math.abs(totals.diff).toFixed(2);
    const equityAcct =
      bsAccounts.find((a) => a.code === "3000")?.code ??
      bsAccounts.find((a) => a.code.startsWith("3"))?.code ??
      "3000";

    setLines((prev) => {
      const emptyEq = prev.find(
        (l) => l.account === equityAcct && parseDecimal(l.amount) === 0,
      );
      if (emptyEq) {
        return prev.map((l) =>
          l.id === emptyEq.id ? { ...l, side: neededSide, amount: neededAmt } : l,
        );
      }
      return [
        ...prev,
        {
          id: `ob-eq-${Date.now()}`,
          account: equityAcct,
          side: neededSide,
          amount: neededAmt,
        },
      ];
    });
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const cleaned = lines
      .filter((l) => l.account.trim() && parseDecimal(l.amount) > 0)
      .map((l) => ({
        account: l.account.trim(),
        amount: parseDecimal(l.amount).toFixed(2),
        side: l.side,
      }));
    if (cleaned.length < 2) {
      pushToast({ tone: "warn", title: "Enter at least two opening balance lines" });
      return;
    }
    if (!totals.balanced) {
      pushToast({
        tone: "warn",
        title: "Opening balances must balance (Debits = Credits)",
        detail: `Current difference is ${formatMoney(Math.abs(totals.diff))}. Use Balance to Equity (3000) to finish.`,
      });
      return;
    }

    if (!isLiveServerConnected) {
      pushToast({
        tone: "ok",
        title: `Recorded Opening Balances (${formatMoney(totals.debits)})`,
        detail: "Preview mode — sign in to save to your ledger.",
      });
      onClose();
      return;
    }

    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.opening.record", {
        entry_id: entryId.trim() || `OB-${date}`,
        date,
        memo: memo.trim() || "Opening balances",
        lines: cleaned,
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-overview-statements", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: `Posted Opening Balances (${formatMoney(totals.debits)})`,
        detail: `${cleaned.length} Balance Sheet account(s) initialized as of ${date}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Record opening balances", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="Enter Opening Balances"
      subtitle="Initialize starting checking, equipment, loan, and equity balances (Balance Sheet accounts only; Debits must equal Credits)."
      variant="modal"
      width="lg"
      testId="opening-balances-modal"
      footer={
        <>
          <button type="button" className="btn" onClick={onClose} disabled={submitting}>
            Cancel
          </button>
          <button
            type="submit"
            form="opening-balances-form"
            className="btn btn-primary"
            disabled={submitting || !totals.balanced}
            data-testid="opening-balances-submit-btn"
          >
            <Scale size={13} />
            <span>{submitting ? "Posting…" : "Post Opening Balances"}</span>
          </button>
        </>
      }
    >
      <form
        id="opening-balances-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 12 }}
      >
        <div className="form-grid">
          <div className="field">
            <label htmlFor="ob-entry-id">Reference ID</label>
            <input
              id="ob-entry-id"
              className="input mono"
              value={entryId}
              onChange={(e) => setEntryId(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ob-date">Opening Date</label>
            <input
              id="ob-date"
              type="date"
              className="input mono"
              value={date}
              onChange={(e) => setDate(e.target.value)}
              required
            />
          </div>
          <div className="field">
            <label htmlFor="ob-memo">Memo</label>
            <input
              id="ob-memo"
              className="input"
              value={memo}
              onChange={(e) => setMemo(e.target.value)}
            />
          </div>
        </div>

        <div className="card" style={{ margin: 0 }}>
          <div className="card-header">
            <span className="card-title">Balance Sheet Accounts</span>
            <div style={{ display: "flex", gap: 6 }}>
              {Math.abs(totals.diff) >= 0.005 && (
                <button
                  type="button"
                  className="btn"
                  onClick={handleAutoBalanceEquity}
                  data-testid="opening-auto-balance-btn"
                >
                  Balance to Equity (3000)
                </button>
              )}
              <button
                type="button"
                className="btn"
                onClick={() =>
                  setLines((prev) => [
                    ...prev,
                    { id: `ob-${Date.now()}-${prev.length}`, account: "", side: "debit", amount: "" },
                  ])
                }
              >
                <Plus size={12} />
                <span>Add Account</span>
              </button>
            </div>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {lines.map((line, idx) => (
              <div
                key={line.id}
                style={{
                  display: "grid",
                  gridTemplateColumns: "2fr 120px 1fr auto",
                  gap: 6,
                  alignItems: "end",
                }}
              >
                <div className="field">
                  <label htmlFor={`ob-acct-${idx}`}>Account (1xxx / 2xxx / 3xxx)</label>
                  <AccountSearchSelect
                    id={`ob-acct-${idx}`}
                    accounts={bsAccounts}
                    value={line.account}
                    placeholder="Search balance sheet account…"
                    onChange={(val) => {
                      const defaultSide: "debit" | "credit" = val.startsWith("1") ? "debit" : "credit";
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id ? { ...r, account: val, side: val ? defaultSide : r.side } : r,
                        ),
                      );
                    }}
                  />
                </div>
                <div className="field">
                  <label htmlFor={`ob-side-${idx}`}>Side</label>
                  <select
                    id={`ob-side-${idx}`}
                    className="select"
                    value={line.side}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) =>
                          r.id === line.id
                            ? { ...r, side: e.target.value === "credit" ? "credit" : "debit" }
                            : r,
                        ),
                      )
                    }
                  >
                    <option value="debit">Debit (Assets)</option>
                    <option value="credit">Credit (Liab/Eq)</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor={`ob-amt-${idx}`}>Amount ($)</label>
                  <input
                    id={`ob-amt-${idx}`}
                    className="input mono num"
                    placeholder="0.00"
                    value={line.amount}
                    onChange={(e) =>
                      setLines((prev) =>
                        prev.map((r) => (r.id === line.id ? { ...r, amount: e.target.value } : r)),
                      )
                    }
                  />
                </div>
                <button
                  type="button"
                  className="btn btn-icon btn-ghost"
                  aria-label="Remove line"
                  disabled={lines.length <= 2}
                  onClick={() => setLines((prev) => prev.filter((r) => r.id !== line.id))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>
        </div>

        <div
          className={`banner ${totals.balanced ? "banner-ok" : "banner-warn"}`}
          data-testid="opening-balance-tieout"
          style={{ justifyContent: "space-between", alignItems: "center", flexWrap: "wrap", gap: 8 }}
        >
          <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
            {totals.balanced ? (
              <CheckCircle2 size={15} style={{ color: "var(--status-green)" }} />
            ) : (
              <AlertTriangle size={15} style={{ color: "var(--status-orange)" }} />
            )}
            <span>
              Total Debits <strong className="money">{formatMoney(totals.debits)}</strong> · Total
              Credits <strong className="money">{formatMoney(totals.credits)}</strong>
            </span>
          </div>
          <span className="mono" style={{ fontWeight: 700 }}>
            {totals.balanced
              ? "Balanced ($0.00 diff)"
              : `Out of balance by ${formatMoney(Math.abs(totals.diff))}`}
          </span>
        </div>
      </form>
    </DrawerModal>
  );
}
