import { useState, type ChangeEvent, type FormEvent } from "react";
import { Plus } from "lucide-react";
import { PaperView } from "../../kept/PaperView";
import { OpenWorkFile, SavedWork } from "../../kept/SavedWork";
import { useKeptWork, useWorkDrop } from "../../kept/useKeptWork";
import { findRevision, latestRevision, newWork, reviseWork, sameFields, type KeptWork } from "../../kept/work";
import { cost, currencies } from "./purchase";
import {
  blankDecision, decisionAmounts, decisionSheet, decisions, purchaseDecisions, type PurchaseDecision,
} from "./purchaseWork";
import "./localPurchaseDecision.css";

type View = "edit" | "saved" | number;
type Decision = KeptWork<PurchaseDecision>;

const shownView = (work: Decision): View => {
  const latest = latestRevision(work);
  return latest && sameFields(latest.fields, work.draft) ? latest.revision : "edit";
};

const fileName = (work: Decision, revision: number) =>
  ["Purchase decision", work.draft.quote.replace(/[^\p{L}\p{N} -]+/gu, "-").trim().slice(0, 60) || work.id,
    revision > 1 && "Rev " + revision].filter(Boolean).join(" - ");

export function LocalPurchaseDecision() {
  const kept = useKeptWork([purchaseDecisions], purchaseDecisions, () => newWork(purchaseDecisions, blankDecision()));
  const [chosen, setView] = useState<View>();
  const [issue, setIssue] = useState("");
  const work = kept.opened?.work;
  const view = chosen ?? (kept.opened && (kept.opened.shown ?? shownView(kept.opened.work)));

  const open = async (input: File | string) => {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (!result) {
      setIssue("Choose the PDF of a purchase decision saved here.");
      return;
    }
    setView(result.shown ?? shownView(result.work));
  };
  const holding = useWorkDrop(input => void open(input));

  if (!work) return <p className="tool-opening" role="status">Opening the decision form…</p>;
  const fields = work.draft;
  const change = (next: PurchaseDecision) => void kept.keep({ ...work, draft: next, updatedAt: new Date().toISOString() }, work);
  const bind = (field: keyof PurchaseDecision) => ({
    value: fields[field],
    onChange: (event: ChangeEvent<HTMLInputElement | HTMLSelectElement | HTMLTextAreaElement>) => {
      setIssue("");
      change({ ...fields, [field]: event.currentTarget.value });
    },
  });
  const { offer, total, available, remaining } = decisionAmounts(fields);
  const revision = typeof view === "number" ? findRevision(work, view) : undefined;
  const show = (next: Decision) => {
    setIssue("");
    kept.show(next);
    setView(shownView(next));
  };
  const save = (event: FormEvent) => {
    event.preventDefault();
    try {
      const revised = reviseWork(purchaseDecisions, work);
      void kept.keep(revised, work);
      setView(latestRevision(revised)!.revision);
    } catch (err) {
      setIssue(err instanceof Error ? err.message : "Check the decision.");
    }
  };

  return <div className={"local-purchase-tool" + (holding ? " kept-holding" : "")}>
    <div className="kept-toolbar">
      {view === "saved"
        ? <button type="button" className="btn" onClick={() => setView(shownView(work))}>Back to current decision</button>
        : <button type="button" className="btn btn-ghost" onClick={() => setView("saved")}>Saved decisions</button>}
      {(view === "saved" || revision) && <button type="button" className="btn" onClick={() => show(newWork(purchaseDecisions, blankDecision()))}>
        <Plus size={15} /> New decision
      </button>}
      <OpenWorkFile label="Open PDF" onOpen={file => void open(file)} />
    </div>
    {kept.unkept && <p className="kept-status" role="status">This decision couldn’t be kept on this device. Save it to download its PDF.</p>}
    {kept.unread && <p className="kept-issue" role="alert">This link couldn’t be opened. Ask for the PDF or a new link.</p>}
    {issue && <p className="kept-issue" role="alert">{issue}</p>}
    {view === "saved" ? <SavedWork kind={purchaseDecisions} onOpen={show}
      detail={decision => [decision.supplier, decision.quote].filter(Boolean).join(" · ")}
      state={decision => shownView(decision) === "edit" ? "Draft" : decision.draft.decision} />
    : revision ? <PaperView kind={purchaseDecisions} work={work} revision={revision} sheetOf={decisionSheet}
      filename={fileName(work, revision.revision)}
      editLabel={revision.revision === latestRevision(work)?.revision && shownView(work) !== "edit" ? "Revise decision" : "Back to draft"}
      onEdit={() => setView("edit")} onSelectRevision={setView} />
    : <form className="local-purchase" onSubmit={save}>
      <label>Purchase<input className="input" {...bind("title")} required maxLength={120} /></label>
      <div className="local-purchase-pair">
        <label>Supplier<input className="input" {...bind("supplier")} required maxLength={180} /></label>
        <label>Quote reference<input className="input" {...bind("quote")} required maxLength={120} /></label>
      </div>
      <div className="local-purchase-pair">
        <label>Quoted price<input className="input" {...bind("price")} required inputMode="decimal" maxLength={24} /></label>
        <label>Additional costs<input className="input" {...bind("extras")} inputMode="decimal" placeholder="Optional" maxLength={24} /></label>
        <label>Available budget<input className="input" {...bind("available")} required inputMode="decimal" maxLength={24} /></label>
        <label>Currency<select className="select" {...bind("currency")}>
          {currencies.map(currency => <option key={currency}>{currency}</option>)}
        </select></label>
      </div>
      {(total !== null || fields.price || (fields.available && available === null)) && <div className="local-purchase-summary" aria-live="polite">
        {total !== null ? <span>Quote total <strong>{cost(offer, total)}</strong></span> :
          fields.price && <span>Enter a positive quote and costs to two decimal places.</span>}
        {remaining !== null ? <strong className={remaining < 0 ? "local-purchase-over" : undefined}>
          {cost(offer, Math.abs(remaining))} {remaining < 0 ? "over budget" : "would remain"}
        </strong> :
          fields.available && available === null && <span>Enter a budget to two decimal places.</span>}
      </div>}
      <label>Decision<select className="select" {...bind("decision")} required>
        <option value="">Choose a decision</option>
        {decisions.map(decision => <option key={decision}>{decision}</option>)}
      </select></label>
      <label>Reason<textarea className="textarea" rows={3} {...bind("reason")} required maxLength={2000} /></label>
      <div className="local-purchase-actions">
        <button className="btn btn-primary" type="submit" disabled={remaining === null}>Save decision</button>
        {latestRevision(work) && <button type="button" className="btn btn-ghost" onClick={() => setView(latestRevision(work)!.revision)}>
          Last saved decision
        </button>}
      </div>
    </form>}
  </div>;
}
