import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import type { DemoLoan } from "../../../data/demoWorkspace";
import { countOf, formatMoney, formatShortDate, parseDecimal, todayIsoDate } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import { usePostingAccounts } from "./PostingAccountSelect";
import { LoadErrorBanner } from "./LoadErrorBanner";
import "./LoanActivityModal.css";

export interface LoanPayment {
  payment_id: string;
  journal_entry_id: string;
  date: string;
  total_payment: string;
  principal_amount: string;
  interest_amount: string;
  pay_from_account: string;
  remaining_principal_balance: string;
  memo: string;
  checkbook?: {
    reference: string;
    payee: string;
    interest_account?: string;
    cleared_on?: string;
  };
}

export interface LoanRow extends DemoLoan {
  notes: string;
  startDate?: string;
  maturityDate?: string;
  originalPrincipal: string;
  availablePayments: LoanPayment[];
}

export function extractLiveLoans(raw: unknown): LoanRow[] | null {
  const list = Array.isArray(raw)
    ? raw
    : raw && typeof raw === "object" && Array.isArray((raw as Record<string, unknown>).loans)
      ? ((raw as Record<string, unknown>).loans as unknown[])
      : null;
  if (!list) return null;
  return (list as Array<Record<string, unknown>>).map((l, idx) => {
    const rawKind = String(l.loan_kind ?? "Term Loan").toLowerCase();
    const kind: DemoLoan["kind"] =
      rawKind.includes("line") || rawKind.includes("loc") ? "Line of Credit" : "Term Loan";
    const principalRaw = String(
      l.current_principal_balance ??
        l.current_principal ??
        l.principal_balance ??
        l.original_principal ??
        "0.00",
    );
    return {
      id: String(l.loan_id ?? l.id ?? `LN-${idx + 1}`),
      lender: String(l.lender_name ?? "Lender"),
      glAccount: String(l.liability_account ?? (kind === "Line of Credit" ? "2310" : "2500")),
      kind,
      principalRemaining: principalRaw,
      aprPct: String(l.apr_percent ?? l.apr ?? "0.00"),
      scheduledPayment: String(l.scheduled_payment ?? "0"),
      paymentFrequency: (l.payment_frequency ?? "monthly") as LoanRow["paymentFrequency"],
      availablePayments: Array.isArray(l.available_payments) ? l.available_payments : [],
      nextDueDate: String(l.next_due_date ?? ""),
      maturityDate: String(l.maturity_date ?? ""),
      originalPrincipal: String(l.original_principal ?? principalRaw),
      startDate: String(l.origination_date ?? ""),
      notes: typeof l.notes === "string" ? l.notes.trim() : "",
    };
  });
}

export function frequencyLabel(loan: LoanRow) {
  const period = { monthly: "monthly", quarterly: "quarterly", semi_annual: "twice a year", annual: "yearly" };
  return period[loan.paymentFrequency];
}

export function paymentReference(payment: LoanPayment, inSentence = false) {
  const label = payment.checkbook?.reference || "Checkbook payment";
  return inSentence ? label.replace(/^Check(?= |book )/, "check") : label;
}

interface ScheduledPayment {
  period_number: number;
  due_date: string;
  scheduled_payment: string;
  principal_amount: string;
  interest_amount: string;
  ending_balance: string;
}

type Tab = "existing" | "pay" | "draw" | "schedule";

function validAmount(value: string) {
  return /^\$?(?:(?:\d{1,3}(?:,\d{3})+|\d+)(?:\.\d{0,2})?|\.\d{1,2})$/.test(value.trim());
}

function cents(value: string) {
  return Math.round(parseDecimal(value) * 100);
}

export function LoanActivityModal({ loan, onClose, onSaved, linkOnly }: {
  linkOnly?: boolean;
  loan: LoanRow;
  onClose: () => void;
  onSaved: () => void;
}) {
  const { activeTenant, activeCompany, liveAuthenticated, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const banks = usePostingAccounts().filter((a) => a.role === "bank");
  const line = loan.kind === "Line of Credit";
  const [tab, setTab] = useState<Tab>(loan.availablePayments.length ? "existing" : "pay");
  const [selected, setSelected] = useState<string[]>([]);
  const [date, setDate] = useState(todayIsoDate);
  const [total, setTotal] = useState(parseDecimal(loan.scheduledPayment).toFixed(2));
  const [principal, setPrincipal] = useState("");
  const [interest, setInterest] = useState("");
  const [dailyInterest, setDailyInterest] = useState(line);
  const [draw, setDraw] = useState("");
  const [bank, setBank] = useState("");
  const [memo, setMemo] = useState("");
  const [saving, setSaving] = useState(false);
  const [operationId] = useState(() => crypto.randomUUID());
  const bankCode = bank || banks.find((account) => account.code === "1100")?.code || banks[0]?.code || "";
  const included = loan.availablePayments.filter((p) => selected.includes(p.journal_entry_id));
  const principalPaid = included.reduce((n, p) => n + cents(p.principal_amount), 0);
  const interestPaid = included.reduce((n, p) => n + cents(p.interest_amount), 0);
  const remaining = cents(loan.principalRemaining) - principalPaid;
  const invalidSelection = !selected.length || included.length !== selected.length || remaining < 0;
  const invalidAmount = [total, principal, interest].some((amount) => amount.trim() && !validAmount(amount));
  const splitMismatch = (principal.trim() && interest.trim() && cents(principal) + cents(interest) !== cents(total))
    || cents(principal) > cents(total) || cents(interest) > cents(total);
  const reference = included.length === 1
    ? paymentReference(included[0], true)
    : countOf(included.length, "payment");
  const schedule = useQuery({
    queryKey: ["books-loan-amortization", activeTenant, activeCompany, loan.id],
    queryFn: () => bomcadApi.booksOp<{ schedule: ScheduledPayment[] }>(activeTenant, "books.loans.amortization", {
      company: activeCompany, loan_id: loan.id,
    }),
    enabled: liveAuthenticated && tab === "schedule",
    retry: false,
  });

  const save = async (event: React.FormEvent) => {
    event.preventDefault();
    if (saving || tab === "schedule" || !liveAuthenticated || (tab === "existing" && invalidSelection)) return;
    const common = { company: activeCompany, loan_id: loan.id };
    setSaving(true);
    try {
      if (tab === "existing") {
        await bomcadApi.booksOp(activeTenant, "books.loans.link_payments", { ...common, journal_entry_ids: selected });
        pushToast({
          tone: "ok", title: `Linked ${reference} to ${loan.lender}`,
          detail: `${formatMoney(principalPaid / 100)} principal · ${formatMoney(interestPaid / 100)} interest`,
        });
      } else if (tab === "pay") {
        if (invalidAmount || splitMismatch || !bankCode || cents(total) <= 0) return;
        await bomcadApi.booksOp(activeTenant, "books.loans.payment", {
          ...common, payment_id: `LPMT-${operationId}`, date, pay_from_account: bankCode,
          total_payment: parseDecimal(total).toFixed(2),
          principal_amount: principal.trim() ? parseDecimal(principal).toFixed(2) : undefined,
          interest_amount: interest.trim() ? parseDecimal(interest).toFixed(2) : undefined,
          use_actual_365_interest: dailyInterest, memo: memo.trim(),
        });
        pushToast({ tone: "ok", title: `Recorded ${formatMoney(total)} to ${loan.lender}` });
      } else {
        if (!line || !bankCode || !validAmount(draw) || cents(draw) <= 0) return;
        await bomcadApi.booksOp(activeTenant, "books.loans.draw", {
          ...common, draw_id: `DRAW-${operationId}`, date, deposit_account: bankCode,
          amount: parseDecimal(draw).toFixed(2), memo: memo.trim(),
        });
        pushToast({ tone: "ok", title: `Drew ${formatMoney(draw)} from ${loan.lender}` });
      }
      const keys = ["books-loans", "books-loan-payments", "books-loan-draws", "books-loan-amortization"];
      if (tab !== "existing") keys.push("finance-journal", "statements", "schedule-f", "overview", "books-accounts");
      await Promise.all(keys.map((key) => queryClient.invalidateQueries({ queryKey: [key, activeTenant] })));
      onSaved();
      onClose();
    } catch (err) {
      reportApiError(tab === "existing" ? "Link payments from the checkbook" : "Record loan activity", err);
      if (tab === "existing") {
        setSelected([]);
        await queryClient.invalidateQueries({ queryKey: ["books-loans", activeTenant] });
      }
    } finally {
      setSaving(false);
    }
  };

  const disabled = saving || !liveAuthenticated || (tab === "existing" ? invalidSelection
    : !bankCode || (tab === "pay" ? invalidAmount || Boolean(splitMismatch) || cents(total) <= 0 : !validAmount(draw) || cents(draw) <= 0));
  const action = tab === "existing" ? (included.length ? `Link ${reference}` : "Link selected payments")
    : tab === "pay" ? `Post payment of ${formatMoney(total)}` : `Post draw of ${formatMoney(draw)}`;
  return (
    <DrawerModal
      open
      onClose={onClose}
      title={loan.lender}
      subtitle={[
        loan.notes || loan.kind, `Account ${loan.glAccount}`,
        !line && `Borrowed ${formatMoney(loan.originalPrincipal)}`,
      ].filter(Boolean).join(" · ")}
      width="lg"
      testId="loan-activity-drawer"
      footer={tab === "schedule" ? <button className="btn btn-primary" onClick={onClose}>Done</button> : (
        <>
          <button className="btn" type="button" disabled={saving} onClick={onClose}>Cancel</button>
          <button className="btn btn-primary" type="submit" form="loan-activity-form" disabled={disabled}>
            {saving ? "Saving…" : action}
          </button>
        </>
      )}
    >
      <div className="loan-activity">
        <div className="loan-facts">
          <div>Balance<strong>{formatMoney(loan.principalRemaining)}</strong></div>
          <div>{line ? "Estimated interest" : "Scheduled payment"}<strong>{formatMoney(loan.scheduledPayment)} {frequencyLabel(loan)}</strong></div>
          {loan.startDate && <div>Opened<strong>{formatShortDate(loan.startDate, true)}</strong></div>}
        </div>
        {!linkOnly && <div className="subtabs" role="tablist" aria-label="Loan activity">
          {(["existing", "pay", ...(line ? ["draw"] as const : []), "schedule"] as const).map((key) => (
            <button key={key} type="button" className={`subtab${tab === key ? " active" : ""}`}
              role="tab" aria-selected={tab === key} disabled={saving} onClick={() => setTab(key)}>
              {{ existing: "In the checkbook", pay: "New payment", draw: "New draw", schedule: "Original schedule" }[key]}
              {key === "existing" && loan.availablePayments.length > 0 && <span className="tab-count">{loan.availablePayments.length}</span>}
            </button>
          ))}
        </div>}
        {tab === "schedule" ? (
          <div className="table-wrap">
            {schedule.isError ? (
              <LoadErrorBanner what="the payment schedule" error={schedule.error} onRetry={() => void schedule.refetch()} />
            ) : (
              <table className="data-table stack-on-phone">
                <thead><tr>
                  <th>Due</th><th className="align-right">Payment</th><th className="align-right">Principal</th>
                  <th className="align-right">Interest</th><th className="align-right">Projected balance</th>
                </tr></thead>
                <tbody>
                  {schedule.data?.schedule.map((row) => (
                    <tr key={row.period_number}>
                      <td className="lead-on-phone">{formatShortDate(row.due_date, true)}</td>
                      <td className="align-right money" data-label="Payment">{formatMoney(row.scheduled_payment)}</td>
                      <td className="align-right money" data-label="Principal">{formatMoney(row.principal_amount)}</td>
                      <td className="align-right money" data-label="Interest">{formatMoney(row.interest_amount)}</td>
                      <td className="align-right money" data-label="Projected balance">{formatMoney(row.ending_balance)}</td>
                    </tr>
                  ))}
                  {!schedule.data?.schedule.length && <tr><td colSpan={5}>{schedule.isLoading ? "Loading…" : "No scheduled payments."}</td></tr>}
                </tbody>
              </table>
            )}
          </div>
        ) : (
          <form id="loan-activity-form" className="books-drawer-form" onSubmit={save}>
            {tab === "existing" ? (
              <>
                <div>
                  <strong>Which payments belong to this loan?</strong>
                  <p className="cell-muted">Linking uses the split already in your checkbook. Your bank balance and cleared items stay the same.</p>
                </div>
                {loan.availablePayments.length === 0 && (
                  <p className="cell-muted">No unlinked payments to {loan.lender} with principal on {loan.glAccount}.</p>
                )}
                {loan.availablePayments.map((payment) => {
                  const id = payment.journal_entry_id;
                  const chosen = selected.includes(id);
                  const source = payment.checkbook;
                  return (
                    <label key={id} className={`loan-check${chosen ? " chosen" : ""}`}>
                      <input type="checkbox" checked={chosen} disabled={saving}
                        aria-label={`${paymentReference(payment)} · ${formatMoney(payment.total_payment)}`}
                        onChange={() => setSelected(chosen ? selected.filter((s) => s !== id) : [...selected, id])} />
                      <span className="loan-check-body">
                        <span className="loan-line"><strong>{paymentReference(payment)} · {formatShortDate(payment.date, true)}</strong>
                          <strong className="money">{formatMoney(payment.total_payment)}</strong></span>
                        <span className="cell-muted">From {payment.pay_from_account} · {source?.cleared_on ? `Cleared ${formatShortDate(source.cleared_on, true)}` : "Uncleared"}</span>
                        {payment.memo && <span>{payment.memo}</span>}
                        <span className="loan-line"><span>Principal · {loan.glAccount}</span><span className="money">{formatMoney(payment.principal_amount)}</span></span>
                        {source?.interest_account && <span className="loan-line"><span>Interest · {source.interest_account}</span><span className="money">{formatMoney(payment.interest_amount)}</span></span>}
                      </span>
                    </label>
                  );
                })}
                {included.length > 0 && (
                  <div className="loan-result" aria-live="polite">
                    <div className="loan-line"><span>Principal paid</span><span className="money">{formatMoney(principalPaid / 100)}</span></div>
                    <div className="loan-line"><span>Interest paid</span><span className="money">{formatMoney(interestPaid / 100)}</span></div>
                    {remaining < 0 ? <p role="alert">The principal exceeds the balance by {formatMoney(-remaining / 100)}.</p> :
                      <div className="loan-line"><strong>Balance after linking</strong><strong className="money">{formatMoney(remaining / 100)}</strong></div>}
                  </div>
                )}
              </>
            ) : (
              <>
                <div className="form-grid">
                  <div className="field"><label htmlFor="la-date">Date</label><input id="la-date" className="input" type="date" required value={date} onChange={(e) => setDate(e.target.value)} /></div>
                  <div className="field"><label htmlFor="la-bank">{tab === "draw" ? "Deposit into" : "Pay from"}</label>
                    <select id="la-bank" className="select" required value={bankCode} onChange={(e) => setBank(e.target.value)}>
                      {banks.map((a) => <option key={a.code} value={a.code}>{a.code} · {a.name}</option>)}
                    </select>
                  </div>
                </div>
                {tab === "pay" ? (
                  <>
                    <div className="field"><label htmlFor="la-total-pmt">Total payment</label><input id="la-total-pmt" className="input num" inputMode="decimal" required value={total} onChange={(e) => setTotal(e.target.value)} /></div>
                    <div className="form-grid">
                      <div className="field"><label htmlFor="la-princ">Principal</label><input id="la-princ" className="input num" inputMode="decimal" placeholder="Calculate automatically" value={principal} onChange={(e) => setPrincipal(e.target.value)} /></div>
                      <div className="field"><label htmlFor="la-int">Interest</label><input id="la-int" className="input num" inputMode="decimal" placeholder="Calculate automatically" value={interest} onChange={(e) => setInterest(e.target.value)} /></div>
                    </div>
                    {invalidAmount ? <p role="alert">Enter amounts in dollars and cents.</p>
                      : splitMismatch && <p role="alert">Principal and interest must add up to {formatMoney(total)}.</p>}
                    {!principal.trim() && !interest.trim() && (
                      <label>
                        <input type="checkbox" checked={dailyInterest} onChange={(e) => setDailyInterest(e.target.checked)} />
                        {" "}Calculate daily interest using Actual/365
                      </label>
                    )}
                  </>
                ) : (
                  <div className="field"><label htmlFor="la-draw-amt">Draw amount</label><input id="la-draw-amt" className="input num" inputMode="decimal" required value={draw} onChange={(e) => setDraw(e.target.value)} /></div>
                )}
                <div className="field"><label htmlFor="la-memo">Memo</label><input id="la-memo" className="input" value={memo} onChange={(e) => setMemo(e.target.value)} /></div>
              </>
            )}
          </form>
        )}
      </div>
    </DrawerModal>
  );
}
