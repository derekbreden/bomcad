import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { RowActionMenu } from "../../../components/RowActionMenu";
import { formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type { PayrollRegisterImportV2Request } from "../../../types/domain";
import { defaultTaxYear, TaxYearSelect } from "./CompanyTaxInfoModal";

interface PayrollPanelProps {
  isAgFarm: boolean;
  defaultForm: "941" | "943";
  defaultCostCenter: string;
}

function asList(raw: unknown, key: string): Array<Record<string, unknown>> {
  if (Array.isArray(raw)) return raw as Array<Record<string, unknown>>;
  const inner = raw && typeof raw === "object" ? (raw as Record<string, unknown>)[key] : undefined;
  return Array.isArray(inner) ? (inner as Array<Record<string, unknown>>) : [];
}

function twoWeeksBefore(endIso: string): string {
  const m = /^(\d{4})-(\d{2})-(\d{2})$/.exec(endIso);
  if (!m) return endIso;
  const dt = new Date(Number(m[1]), Number(m[2]) - 1, Number(m[3]));
  dt.setDate(dt.getDate() - 13);
  return `${dt.getFullYear()}-${String(dt.getMonth() + 1).padStart(2, "0")}-${String(dt.getDate()).padStart(2, "0")}`;
}

function parseStrictCents(value: string, allowBlank = false): number | null {
  const trimmed = value.trim();
  if (!trimmed) return allowBlank ? 0 : null;
  const cleaned = trimmed.replace(/^\$\s*/, "").replace(/,/g, "");
  const m = /^(\d+)(?:\.(\d{1,2}))?$/.exec(cleaned);
  if (!m) return null;
  const whole = Number(m[1]);
  const frac = m[2] ? Number(m[2].padEnd(2, "0")) : 0;
  if (!Number.isSafeInteger(whole)) return null;
  return whole * 100 + frac;
}

function formatCents(centsVal: number): string {
  const sign = centsVal < 0 ? "-" : "";
  const abs = Math.abs(centsVal);
  return `${sign}${Math.floor(abs / 100)}.${String(abs % 100).padStart(2, "0")}`;
}

/** Payroll for the year: what the 941 or 943 will report, each posted payroll, and importing the next. */
export function PayrollPanel({ isAgFarm, defaultForm, defaultCostCenter }: PayrollPanelProps) {
  const { activeTenant, activeTenantObj, isLiveServerConnected, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const caps = useCapabilities();
  const queryClient = useQueryClient();
  const today = todayIsoDate();

  const [taxYear, setTaxYear] = useState<number>(() => defaultTaxYear());
  const [importOpen, setImportOpen] = useState(false);
  const [submitting, setSubmitting] = useState(false);
  const [reversingId, setReversingId] = useState<string | null>(null);
  const [reversedIds, setReversedIds] = useState<Set<string>>(() => new Set());

  const [reference, setReference] = useState("");
  const [provider, setProvider] = useState("");
  const [costCenter, setCostCenter] = useState(defaultCostCenter);
  const [form, setForm] = useState<"941" | "943">(defaultForm);
  const [periodStart, setPeriodStart] = useState(() => twoWeeksBefore(today));
  const [periodEnd, setPeriodEnd] = useState(today);
  const [postingDate, setPostingDate] = useState(today);
  const [taxRemittanceDate, setTaxRemittanceDate] = useState("");
  const [bankAccount, setBankAccount] = useState("1100");
  const [enterpriseTag, setEnterpriseTag] = useState("");
  const [grossWages, setGrossWages] = useState("");
  const [h2aWages, setH2aWages] = useState("");
  const [withholdings, setWithholdings] = useState("");
  const [employerTaxes, setEmployerTaxes] = useState("");

  useEffect(() => {
    setForm(defaultForm);
    setCostCenter(defaultCostCenter);
  }, [defaultForm, defaultCostCenter, activeTenant]);

  const accountsQuery = useQuery({
    queryKey: ["books-accounts", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.accounts.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });
  const summaryQuery = useQuery({
    queryKey: ["payroll-filing-summary", activeTenant, taxYear],
    queryFn: () =>
      bomcadApi.getPayrollFilingSummary(activeTenant, { year: taxYear, company: activeTenantObj?.companies?.[0] }),
    enabled: liveAuthenticated,
    retry: false,
  });
  const batchesQuery = useQuery({
    queryKey: ["books-payroll-list", activeTenant],
    queryFn: () => bomcadApi.booksOp<unknown>(activeTenant, "books.payroll.list", {}),
    enabled: liveAuthenticated,
    retry: false,
  });

  const bankAccounts = useMemo(() => {
    const banks = asList(accountsQuery.data, "accounts")
      .filter((a) => {
        if (typeof a.code !== "string" || a.active === false) return false;
        const role = String(a.role ?? "").toLowerCase();
        const kind = String(a.account_type ?? "").toLowerCase();
        return role === "bank" || (kind.includes("asset") && a.code.startsWith("11"));
      })
      .map((a) => ({ code: String(a.code), name: String(a.name ?? a.code) }));
    return banks.length > 0 ? banks : [{ code: "1100", name: "Checking" }];
  }, [accountsQuery.data]);

  useEffect(() => {
    if (!bankAccounts.some((a) => a.code === bankAccount)) {
      setBankAccount(bankAccounts.find((a) => a.code === "1100")?.code ?? bankAccounts[0].code);
    }
  }, [bankAccounts, bankAccount]);

  const batches = asList(batchesQuery.data, "batches").filter((b) => typeof b.batch_id === "string");
  const summary = summaryQuery.data as Record<string, unknown> | undefined;
  const totals = (summary?.totals && typeof summary.totals === "object" ? summary.totals : summary ?? {}) as Record<
    string,
    unknown
  >;
  const figure = (key: string, flat: string) => formatMoney(String(totals[key] ?? summary?.[flat] ?? "0"));

  const grossParsed = parseStrictCents(grossWages, false);
  const h2aParsed = parseStrictCents(h2aWages, true);
  const withholdingParsed = parseStrictCents(withholdings, true);
  const employerParsed = parseStrictCents(employerTaxes, true);
  const grossCents = grossParsed ?? 0;
  const h2aCents = h2aParsed ?? 0;
  const withholdingCents = withholdingParsed ?? 0;
  const employerCents = employerParsed ?? 0;
  const hasInvalidAmount =
    (grossWages.trim().length > 0 && grossParsed === null) ||
    h2aParsed === null ||
    withholdingParsed === null ||
    employerParsed === null;
  const netCents = grossCents - withholdingCents;
  const bankName = bankAccounts.find((a) => a.code === bankAccount)?.name ?? bankAccount;

  const openImport = () => {
    setReference(`PR-${today}`);
    setProvider("");
    setPeriodStart(twoWeeksBefore(today));
    setPeriodEnd(today);
    setPostingDate(today);
    setTaxRemittanceDate("");
    setEnterpriseTag("");
    setGrossWages("");
    setH2aWages("");
    setWithholdings("");
    setEmployerTaxes("");
    setImportOpen(true);
  };

  const refreshPayroll = () =>
    Promise.all(
      ["payroll-filing-summary", "books-payroll-list", "finance-journal", "statements", "trial-balance", "overview"].map(
        (key) => queryClient.invalidateQueries({ queryKey: [key, activeTenant] }),
      ),
    );

  const handlePost = async (e: React.FormEvent) => {
    e.preventDefault();
    if (grossParsed === null || h2aParsed === null || withholdingParsed === null || employerParsed === null) {
      pushToast({
        tone: "error",
        title: "Enter valid dollar amounts",
        detail: "Payroll amounts must be plain numbers with up to 2 decimal places (no letters or extra decimals).",
      });
      return;
    }
    if (grossCents <= 0 || withholdingCents < 0 || employerCents < 0 || netCents < 0) {
      pushToast({
        tone: "error",
        title: "Check the payroll amounts",
        detail: "Gross wages must be more than zero, and withholdings can't be more than gross wages.",
      });
      return;
    }
    if (h2aCents < 0 || h2aCents > grossCents) {
      pushToast({ tone: "error", title: "H-2A wages can't be more than gross wages" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Connect to your company to post payroll" });
      return;
    }
    const isForm943 = form === "943" || h2aCents > 0;
    const payload: PayrollRegisterImportV2Request = {
      batch_id: reference.trim() || `PR-${postingDate}`,
      provider_name: provider.trim() || "Payroll",
      pay_period_start: periodStart,
      pay_period_end: periodEnd,
      posting_date: postingDate,
      bank_account: bankAccount.trim() || "1100",
      ...(taxRemittanceDate.trim() ? { tax_remittance_date: taxRemittanceDate.trim() } : {}),
      payroll_form: isForm943 ? "943" : "941",
      is_agricultural_form_943: isForm943,
      lines: [
        {
          cost_center: costCenter.trim() || (isForm943 ? "FARM-OPS" : "OPS-MAIN"),
          gross_wages: formatCents(grossCents),
          employer_taxes: formatCents(employerCents),
          employee_withholdings: formatCents(withholdingCents),
          net_pay: formatCents(netCents),
          ...(h2aCents > 0
            ? { is_h2a_exempt: h2aCents >= grossCents, h2a_exempt_wages: formatCents(h2aCents) }
            : {}),
          ...(enterpriseTag.trim() ? { enterprise_tag: enterpriseTag.trim() } : {}),
        },
      ],
    };
    setSubmitting(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.payroll.import", payload as unknown as Record<string, unknown>);
      await refreshPayroll();
      pushToast({
        tone: "ok",
        title: `Posted payroll ${payload.batch_id}`,
        detail: `${formatMoney(grossCents / 100)} gross · ${formatMoney(netCents / 100)} net pay`,
      });
      setImportOpen(false);
    } catch (err) {
      reportApiError("Post payroll", err);
    } finally {
      setSubmitting(false);
    }
  };

  const handleReverse = async (batch: Record<string, unknown>) => {
    const id = String(batch.batch_id ?? "");
    const entryId = String(batch.payroll_journal_id ?? "");
    const taxEntryId = typeof batch.tax_remittance_journal_id === "string" ? batch.tax_remittance_journal_id : "";
    if (!id || !entryId) return;
    setReversingId(id);
    try {
      await bomcadApi.booksOp(activeTenant, "books.journal.reverse", {
        entry_id: entryId,
        date: todayIsoDate(),
        reason: `Reversed payroll ${id}`,
      });
      if (taxEntryId) {
        await bomcadApi.booksOp(activeTenant, "books.journal.reverse", {
          entry_id: taxEntryId,
          date: todayIsoDate(),
          reason: `Reversed the payroll tax payment for ${id}`,
        });
      }
      setReversedIds((prev) => new Set(prev).add(id));
      await refreshPayroll();
      pushToast({ tone: "ok", title: `Reversed payroll ${id}` });
    } catch (err) {
      reportApiError(`Reverse payroll ${id}`, err);
    } finally {
      setReversingId(null);
    }
  };

  return (
    <>
      <section className="card" data-testid="payroll-filing-summary-card">
        <div className="card-header">
          <h2 className="card-title">Payroll</h2>
          <div className="card-header-side">
            <TaxYearSelect value={taxYear} onChange={setTaxYear} ariaLabel="Payroll tax year" testId="tax-year-943-select" />
            {caps.can_post_journal && (
              <button type="button" className="btn btn-primary" onClick={openImport} data-testid="payroll-import-btn">
                <Plus size={13} />
                <span>Import payroll</span>
              </button>
            )}
          </div>
        </div>
        {(batches.length > 0 || parseDecimal(String(totals.gross_wages ?? summary?.total_gross_wages ?? "0")) > 0) && (
        <dl className="books-figures">
          <div>
            <dt>Gross wages</dt>
            <dd className="money" data-testid="payroll-summary-gross">{figure("gross_wages", "total_gross_wages")}</dd>
          </div>
          <div>
            <dt>Wages subject to Social Security and Medicare</dt>
            <dd className="money" data-testid="payroll-summary-fica">
              {figure("fica_subject_wages", "total_fica_subject_wages")}
            </dd>
          </div>
          {isAgFarm && (
            <div>
              <dt>H-2A wages, exempt from FICA</dt>
              <dd className="money" data-testid="payroll-summary-h2a">
                {figure("h2a_exempt_wages", "total_h2a_exempt_wages")}
              </dd>
            </div>
          )}
          <div>
            <dt>Employee withholdings</dt>
            <dd className="money" data-testid="payroll-summary-withholdings">
              {figure("employee_withholdings", "total_employee_withholdings")}
            </dd>
          </div>
          <div>
            <dt>Employer taxes</dt>
            <dd className="money" data-testid="payroll-summary-employer-tax">
              {figure("employer_taxes", "total_employer_taxes")}
            </dd>
          </div>
          <div className="is-total">
            <dt>Net pay</dt>
            <dd className="money" data-testid="payroll-summary-net">{figure("net_pay", "total_net_pay")}</dd>
          </div>
        </dl>
        )}
        {batches.length > 0 && (
          <div className="table-wrap" data-testid="payroll-batches-register">
            <table className="data-table stack-on-phone">
              <thead>
                <tr>
                  <th>Payroll</th>
                  <th>Pay period</th>
                  <th>Form</th>
                  <th className="align-right">Gross wages</th>
                  <th className="align-right">Net pay</th>
                  <th className="align-right" aria-label="Actions" />
                </tr>
              </thead>
              <tbody>
                {batches.map((b) => {
                  const id = String(b.batch_id ?? "");
                  const reversed = Boolean(b.is_reversed) || reversedIds.has(id);
                  const start = String(b.pay_period_start ?? "");
                  const end = String(b.pay_period_end ?? "");
                  return (
                    <tr key={id} className={reversed ? "is-reversed" : undefined}>
                      <td className="lead-on-phone">
                        <div className="cell-focal">{String(b.provider_name ?? "Payroll")}</div>
                        <div className="cell-muted">{id}</div>
                      </td>
                      <td data-label="Pay period" className="num">
                        {start && end ? `${formatShortDate(start)} – ${formatShortDate(end, true)}` : "—"}
                      </td>
                      <td data-label="Form">Form {String(b.payroll_form ?? "941")}</td>
                      <td data-label="Gross wages" className="align-right money">
                        {formatMoney(String(b.total_gross_wages ?? "0"))}
                      </td>
                      <td data-label="Net pay" className="align-right money">
                        {formatMoney(String(b.total_net_pay ?? "0"))}
                      </td>
                      <td className="align-right row-actions">
                        {reversed ? (
                          <span className="status-signal neutral">
                            <span className="dot" />
                            <span>Reversed</span>
                          </span>
                        ) : (
                          <RowActionMenu
                            menuLabel={`Actions for payroll ${id}`}
                            primary={{
                              label: reversingId === id ? "Reversing…" : "Reverse",
                              tone: "danger",
                              disabled: reversingId === id || !caps.can_post_journal,
                              onClick: () => void handleReverse(b),
                              testId: `payroll-reverse-btn-${id}`,
                            }}
                          />
                        )}
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
        {batches.length === 0 && !batchesQuery.isLoading && (
          <div className="card-body cell-muted">No payroll posted in {taxYear}.</div>
        )}
      </section>

      <DrawerModal
        open={importOpen}
        onClose={() => setImportOpen(false)}
        title="Import payroll"
        width="lg"
        testId="payroll-import-drawer"
        footer={
          <>
            <span className="cell-muted books-drawer-note">
              {netCents > 0 ? `${formatMoney(netCents / 100)} net pay from ${bankName}` : ""}
            </span>
            <button type="button" className="btn" onClick={() => setImportOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="payroll-import-form"
              className="btn btn-primary"
              disabled={submitting || netCents < 0 || !caps.can_post_journal}
            >
              {submitting ? "Posting…" : "Post payroll"}
            </button>
          </>
        }
      >
        <form id="payroll-import-form" onSubmit={(e) => void handlePost(e)} className="books-drawer-form">
          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-provider">Payroll service</label>
              <input
                id="pr-provider"
                className="input"
                placeholder="e.g. Gusto"
                value={provider}
                onChange={(e) => setProvider(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-batch-id">Reference</label>
              <input id="pr-batch-id" className="input" value={reference} onChange={(e) => setReference(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="pr-start">Pay period from</label>
              <input id="pr-start" type="date" className="input" value={periodStart} onChange={(e) => setPeriodStart(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="pr-end">Pay period to</label>
              <input id="pr-end" type="date" className="input" value={periodEnd} onChange={(e) => setPeriodEnd(e.target.value)} />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-gross">{isAgFarm ? "Gross wages (6220 Labor Hired)" : "Gross wages"}</label>
              <input
                id="pr-gross"
                className="input num"
                inputMode="decimal"
                placeholder="0.00"
                value={grossWages}
                onChange={(e) => setGrossWages(e.target.value)}
                required
              />
            </div>
            {(isAgFarm || form === "943") && (
              <div className="field">
                <label htmlFor="pr-h2a-exempt">H-2A wages, exempt from FICA</label>
                <input
                  id="pr-h2a-exempt"
                  className="input num"
                  inputMode="decimal"
                  placeholder="0.00"
                  value={h2aWages}
                  onChange={(e) => setH2aWages(e.target.value)}
                  data-testid="payroll-h2a-exempt-input"
                />
              </div>
            )}
            <div className="field">
              <label htmlFor="pr-withholdings">Employee withholdings</label>
              <input
                id="pr-withholdings"
                className="input num"
                inputMode="decimal"
                placeholder="0.00"
                value={withholdings}
                onChange={(e) => setWithholdings(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-2230">Employer payroll taxes</label>
              <input
                id="pr-2230"
                className="input num"
                inputMode="decimal"
                placeholder="0.00"
                value={employerTaxes}
                onChange={(e) => setEmployerTaxes(e.target.value)}
              />
            </div>
            <div className="field">
              <label htmlFor="pr-net">Net pay</label>
              <input
                id="pr-net"
                className="input num"
                value={hasInvalidAmount ? "Invalid amount" : formatCents(Math.max(0, netCents))}
                readOnly
              />
            </div>
          </div>

          <div className="form-grid">
            <div className="field">
              <label htmlFor="pr-bank-account">Paid from</label>
              <select
                id="pr-bank-account"
                className="select"
                value={bankAccount}
                onChange={(e) => setBankAccount(e.target.value)}
                data-testid="payroll-bank-account-select"
              >
                {bankAccounts.map((acct) => (
                  <option key={acct.code} value={acct.code}>
                    {acct.code} — {acct.name}
                  </option>
                ))}
              </select>
            </div>
            <div className="field">
              <label htmlFor="pr-post-date">Posting date</label>
              <input id="pr-post-date" type="date" className="input" value={postingDate} onChange={(e) => setPostingDate(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="pr-tax-remit-date">Taxes paid on</label>
              <input
                id="pr-tax-remit-date"
                type="date"
                className="input"
                value={taxRemittanceDate}
                onChange={(e) => setTaxRemittanceDate(e.target.value)}
                data-testid="payroll-tax-remittance-date-input"
              />
            </div>
            <div className="field">
              <label htmlFor="pr-form">Federal return</label>
              <select
                id="pr-form"
                className="select"
                value={form}
                onChange={(e) => setForm(e.target.value === "943" ? "943" : "941")}
              >
                <option value="941">Form 941 (quarterly)</option>
                <option value="943">Form 943 (farm workers)</option>
              </select>
            </div>
            <div className="field">
              <label htmlFor="pr-cost-center">Cost center</label>
              <input id="pr-cost-center" className="input" value={costCenter} onChange={(e) => setCostCenter(e.target.value)} />
            </div>
            <div className="field">
              <label htmlFor="pr-enterprise-tag">Enterprise</label>
              <input
                id="pr-enterprise-tag"
                className="input"
                placeholder={isAgFarm ? "e.g. orchard-2026" : "Optional"}
                value={enterpriseTag}
                onChange={(e) => setEnterpriseTag(e.target.value)}
                data-testid="payroll-enterprise-tag-input"
              />
            </div>
          </div>
        </form>
      </DrawerModal>
    </>
  );
}
