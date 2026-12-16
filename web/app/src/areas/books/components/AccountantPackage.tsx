import { useEffect, useRef, useState } from "react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { formatMoney, formatShortDate, triggerBlobDownload } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import { formatReportDates } from "../reportPeriod";
import { extractLiveLoans, LoanActivityModal, type LoanRow, paymentReference } from "./LoanActivityModal";

type Dates = { from: string; to: string };
type Review = { dates: Dates; loans: LoanRow[]; loan?: LoanRow; unavailable?: boolean };

export function useAccountantPackage({ company, companyName, profile, extended, dates }: {
  company?: string; companyName: string; profile: string; extended: boolean; dates: Dates;
}) {
  const { activeTenant, liveAuthenticated, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const [pending, setPending] = useState(false);
  const [current, setCurrent] = useState<Review>();
  const request = useRef(0);
  useEffect(() => {
    setCurrent(undefined);
    setPending(false);
    return () => { request.current++; };
  }, [activeTenant, company, extended]);

  const close = () => {
    request.current++;
    setCurrent(undefined);
    setPending(false);
  };

  async function download(period: Dates) {
    const id = ++request.current;
    setPending(true);
    try {
      const response = await bomcadApi.downloadCpaZip(activeTenant, {
        ...period, company, profile, ...(extended ? { extended: true } : {}),
      });
      if (id !== request.current) return;
      const name = companyName.replace(/[^a-z0-9]+/gi, "-").replace(/^-|-$/g, "");
      const filename = [name, "CPA", period.from, "to", period.to].join("-") + ".zip";
      triggerBlobDownload(response.blob, filename);
      setCurrent(undefined);
      pushToast({ tone: "ok", title: "CPA package · " + formatReportDates(period), detail: filename });
    } catch (err) {
      if (id === request.current) {
        if (isLiveServerConnected) reportApiError("Download the package for your CPA", err);
        else pushToast({ tone: "info", title: "Connect to your company to download the CPA package" });
      }
    } finally {
      if (id === request.current) setPending(false);
    }
  }

  async function prepare(period = dates, afterLink = false) {
    if (!extended || !liveAuthenticated) return download(period);
    const id = ++request.current;
    setPending(true);
    try {
      const raw = await bomcadApi.booksOp<unknown>(activeTenant, "books.loans.list", { company });
      if (id !== request.current) return;
      const loans = (extractLiveLoans(raw) ?? []).map(loan => ({
        ...loan, availablePayments: loan.availablePayments.filter(payment => payment.date <= period.to),
      })).filter(loan => loan.availablePayments.length);
      if (!loans.length && !afterLink) return download(period);
      setCurrent({ dates: period, loans });
    } catch {
      if (id === request.current) setCurrent({ dates: period, loans: [], unavailable: true });
    } finally {
      if (id === request.current) setPending(false);
    }
  }

  const review = !current ? null : current.loan ? (
    <LoanActivityModal linkOnly loan={current.loan} onSaved={() => void prepare(current.dates, true)}
      onClose={() => setCurrent(state => state && { ...state, loan: undefined })} />
  ) : (
    <DrawerModal open title="Loan schedule" subtitle={companyName + " · " + formatReportDates(current.dates)}
      width="md" testId="cpa-loan-review" onClose={close}
      footer={<>
        <button type="button" className="btn" onClick={close}>Cancel</button>
        <button type="button" className="btn btn-primary" disabled={pending} onClick={() => void download(current.dates)}>
          {pending ? "Preparing…" : current.loans.length ? "Download with review notes" : "Download package"}
        </button>
      </>}>
      <div className="loan-activity">
        {current.unavailable ? <p role="alert">Couldn’t check loan payments. You can still download the package and review the loan schedule.</p>
          : !current.loans.length ? <p role="status">The linked payments are included in the loan schedule.</p>
          : <p>These payments are in the checkbook. Link the ones that belong to each loan, or leave them flagged for your accountant.</p>}
        {current.loans.map(loan => (
          <div className="loan-result" key={loan.id}>
            <div><strong>{loan.lender}</strong>
              <p className="cell-muted">{[loan.notes || loan.kind, "Account " + loan.glAccount, loan.id].join(" · ")}</p>
            </div>
            {loan.availablePayments.map(payment => (
              <div key={payment.journal_entry_id}>
                <div className="loan-line">
                  <span>{paymentReference(payment)} · {formatShortDate(payment.date, true)}</span>
                  <strong className="money">{formatMoney(payment.total_payment)}</strong>
                </div>
                <p className="cell-muted">{formatMoney(payment.principal_amount)} principal · {formatMoney(payment.interest_amount)} interest</p>
              </div>
            ))}
            <button className="btn" type="button" disabled={pending} onClick={() => setCurrent({ ...current, loan })}>
              {loan.availablePayments.length === 1 ? "Review " + paymentReference(loan.availablePayments[0], true) : "Review payments"}
            </button>
          </div>
        ))}
      </div>
    </DrawerModal>
  );
  return { prepare, pending, review };
}
