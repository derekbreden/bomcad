import { useState } from "react";
import { Printer } from "lucide-react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { RowActionMenu, type RowActionItem } from "../../../components/RowActionMenu";
import { countOf, formatLocalTimestamp, formatMoney, formatShortDate, triggerBlobDownload } from "../../../lib/format";
import { useAppState, useCapabilities } from "../../../state/AppStateContext";
import type { CheckbookCheckRow } from "./checkbookRecords";

export type CheckChoice = "handwritten" | "queued" | "print";

export function CheckIssueButtons({ form, disabled, onChoose }: {
  form: "checkbook-write-check-form" | "money-out-check-form";
  disabled: boolean;
  onChoose: (choice: CheckChoice) => Promise<void>;
}) {
  const register = form === "checkbook-write-check-form";
  const order: CheckChoice[] = register ? ["print", "queued", "handwritten"] : ["handwritten", "queued", "print"];
  const testIds = register
    ? { print: "checkbook-write-check-print-btn", queued: "checkbook-write-check-queue", handwritten: "checkbook-write-check-submit" }
    : { print: "write-print-check-btn", queued: "money-out-check-queue", handwritten: "money-out-check-handwritten" };
  return <>{order.map(choice => {
    const primary = choice === order[2];
    return (
      <button
        key={choice}
        type={primary ? "submit" : "button"}
        className={primary ? "btn btn-primary" : "btn"}
        form={form}
        disabled={disabled}
        data-testid={testIds[choice]}
        onClick={primary ? undefined : e => {
          if (e.currentTarget.form?.reportValidity()) void onChoose(choice);
        }}
      >
        {choice === "print" && <Printer size={13} />}
        {choice === "print" ? "Save and print" : choice === "queued" ? "Print later" : "Record handwritten check"}
      </button>
    );
  })}</>;
}

export type CheckStock = "preprinted" | "blank";
export type PrintCheck = Pick<CheckbookCheckRow,
  "check_id" | "check_number" | "bank_account_code" | "payee_name" | "amount" | "queued"
>;

export function checkIssueLabel(check: CheckbookCheckRow) {
  if (check.printed_at) return "Printed";
  if (check.issue_method === "handwritten") return "Handwritten";
  if (check.queued) return "Queued to print";
  return "";
}

export function CheckStatus({ check }: { check: CheckbookCheckRow }) {
  const issue = checkIssueLabel(check);
  const state = check.voided ? "Voided" : check.cleared ? "Cleared" : "";
  const detail = check.voided && check.void_date
    ? [formatShortDate(check.void_date, true), check.void_reason].filter(Boolean).join(" · ")
    : check.printed_at ? "Confirmed " + formatLocalTimestamp(check.printed_at) : undefined;
  return (
    <div title={detail}>
      <span className={`status-signal ${check.voided ? "err" : check.cleared ? "ok" : check.queued ? "warn" : "neutral"}`}>
        <span className="dot" />
        <span>{state || issue || "Issued"}</span>
      </span>
      {state && issue && <div className="payee-memo">{issue}</div>}
    </div>
  );
}

interface PrintRun {
  tenant: string;
  company: string;
  checks: PrintCheck[];
  selected: string[];
}

export function useCheckPrinting(stock: CheckStock, offsetX: number, offsetY: number) {
  const { activeTenant, activeCompany, isLiveServerConnected, pushToast, reportApiError } = useAppState();
  const { can_post_journal: canConfirm } = useCapabilities();
  const queryClient = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [review, setReview] = useState<PrintRun>();
  const run = review?.tenant === activeTenant && review.company === activeCompany ? review : undefined;

  function ask(checks: PrintCheck[]) {
    if (!canConfirm) return;
    setReview({ tenant: activeTenant, company: activeCompany, checks, selected: checks.map(c => c.check_id) });
  }

  async function download(checks: PrintCheck[], batch: boolean, paper: CheckStock) {
    if (busy || !checks.length) return;
    if (!isLiveServerConnected) {
      pushToast({ tone: "info", title: "Connect to your company to download checks." });
      return;
    }
    const original = checks.every(c => c.queued);
    if (batch && (!original || checks.some(c => c.bank_account_code !== checks[0].bank_account_code))) return;
    setBusy(true);
    try {
      const options = { company: activeCompany, offset_x_mm: original ? offsetX : 0, offset_y_mm: original ? offsetY : 0 };
      const pdf = batch
        ? await bomcadApi.batchPrintChecksPdf(activeTenant, {
            ...options, check_ids: checks.map(c => c.check_id),
            preprinted_stock: paper === "preprinted", draw_form_guides: paper === "blank",
          })
        : await bomcadApi.downloadCheckPdf(activeTenant, checks[0].check_id, {
            ...options, stock: original ? paper : "blank",
          });
      triggerBlobDownload(pdf.blob, pdf.filename || (batch ? "checks.pdf" : `check-${checks[0].check_number}.pdf`));
      if (original) ask(checks);
    } catch (err) {
      reportApiError(original ? "Download checks from the print queue" : "Download check copy", err);
    } finally {
      setBusy(false);
    }
  }

  async function confirm() {
    if (!run?.selected.length || busy || !canConfirm) return;
    setBusy(true);
    try {
      await bomcadApi.booksOp(activeTenant, "books.checks.confirm_print", {
        company: activeCompany, check_ids: run.selected,
      });
      setReview(undefined);
      pushToast({ tone: "ok", title: `Marked ${countOf(run.selected.length, "check")} as printed` });
    } catch (err) {
      reportApiError("Confirm printed checks", err);
    } finally {
      await queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] });
      setBusy(false);
    }
  }

  const print = (check: PrintCheck, paper = stock) => download([check], false, paper);
  const batch = (checks: PrintCheck[]) => download(checks, true, stock);
  function printOptions(check: CheckbookCheckRow, entryId?: string): RowActionItem[] {
    if (!check.queued) {
      return entryId ? [{ label: "Download check copy", disabled: busy, onClick: () => void print(check) }] : [];
    }
    return [
      { label: "Print on pre-printed checks", disabled: busy, onClick: () => void print(check, "preprinted"),
        testId: entryId ? `checkbook-print-preprinted-${entryId}` : `print-preprinted-${check.check_id}` },
      { label: "Print on blank stock", disabled: busy, onClick: () => void print(check, "blank"),
        testId: entryId ? `checkbook-print-blank-${entryId}` : `print-blank-${check.check_id}` },
      ...(canConfirm ? [{ label: "Mark as printed…", disabled: busy, onClick: () => ask([check]) }] : []),
    ];
  }

  function actions(check: CheckbookCheckRow, onVoid: () => void, voiding = false) {
    const overflow = printOptions(check);
    if (!check.voided && !check.cleared && canConfirm) {
      overflow.push({ label: "Void check", tone: "danger", dividerBefore: Boolean(overflow.length),
        disabled: voiding || busy, onClick: onVoid });
    }
    return (
      <RowActionMenu
        menuLabel={`Actions for check #${check.check_number}`}
        primary={{
          label: check.queued ? "Print PDF" : "Copy PDF",
          title: check.queued ? "Download check for printing" : "Download a non-negotiable copy",
          disabled: busy, onClick: () => void print(check), testId: `batch-print-single-${check.check_id}`,
        }}
        overflow={overflow}
      />
    );
  }

  const close = () => { if (!busy) setReview(undefined); };
  const dialog = run && (
    <DrawerModal
      open onClose={close} variant="modal" width="sm" testId="check-print-confirm"
      title={run.checks.length === 1 ? "Did this check print correctly?" : "Which checks printed correctly?"}
      subtitle="Checks you leave unconfirmed stay in the print queue."
      footer={<>
        <button className="btn" disabled={busy} onClick={close}>Not yet</button>
        <button className="btn btn-primary" disabled={busy || !run.selected.length} onClick={() => void confirm()}>
          {busy ? "Saving…" : "Confirm printed"}
        </button>
      </>}
    >
      {run.checks.map(c => (
        <label key={c.check_id} style={{ display: "flex", alignItems: "center", gap: 10, paddingBlock: 8 }}>
          {run.checks.length > 1 && <input
            type="checkbox" disabled={busy} checked={run.selected.includes(c.check_id)}
            onChange={e => setReview({ ...run, selected: e.target.checked
              ? [...run.selected, c.check_id] : run.selected.filter(id => id !== c.check_id) })}
          />}
          <span style={{ flex: 1, overflowWrap: "anywhere" }}>
            <strong>#{c.check_number} · {c.payee_name}</strong>
            <span className="payee-memo" style={{ display: "block" }}>Account {c.bank_account_code}</span>
          </span>
          <span className="money">{formatMoney(c.amount)}</span>
        </label>
      ))}
    </DrawerModal>
  );
  return { busy, print, batch, printOptions, actions, dialog };
}
