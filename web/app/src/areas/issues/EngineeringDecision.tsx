import { PlateBrief } from "../engineering/plate/PlateFiles";
import { useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { canKeepHeldMachiningCopy, keepHeldMachiningCopy } from "./heldMachiningCopy";
import { ArrowRight, ArrowUpRight, CheckCircle2, RotateCcw, XCircle } from "lucide-react";
import type { IssueDetail } from "../../api/issuesClient";
import { formatMoney, formatShortDate, formatSignedMoney } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { prepareReviewInBom } from "./StudyReview";
import { useReviewQuotes } from "./reviewQuotes";
import { affectedOrders, fitProblem, needsRevision, reviewEntries, reviewStatus } from "./engineeringReview";
import { alignment, dimension } from "../engineering/ModelSpacing";
import { clampCenters } from "../engineering/monitorLayout";

const recorded = (at: string) => new Date(at).toLocaleString(undefined, {
  month: "short", day: "numeric", year: "numeric", hour: "numeric", minute: "2-digit",
});
const cost = (value: number | null) => value == null ? "Pending" : formatMoney(value);

function decisionLabel(action: string, revision: string) {
  switch (action) {
    case "Investigate": return "Investigation started";
    case "Record verification": return "Verification recorded";
    case "Approve revision": return "Approved Rev " + revision;
    case "Approve one order": return "Exception for one order";
    case "Reject revision": return "Rejected Rev " + revision;
    case "Return for revision": return "Changes requested";
    case "Reopen": return "Reopened for verification";
    default: return action;
  }
}

interface Props {
  detail: IssueDetail;
  study: QuoteStudy;
  lead: string;
  onSelect: (key: string) => void;
}

export function EngineeringDecision({ detail, study, lead, onSelect }: Props) {
  const { issue, links, activity } = detail;
  const client = useQueryClient();
  const { activeTenant, navigate } = useAppState();
  const { id: quote, ids, select, restored, prior, sender } = useReviewQuotes(issue.key, study);
  const {
    currentMaterialCost, materialCost, partId, fromRevision, toRevision, quantity, evidence: e,
  } = study;
  const signed = reviewEntries(issue);
  const returned = needsRevision(issue);
  const [copyNotice, setCopyNotice] = useState("");
  const showWorkingCopy = canKeepHeldMachiningCopy(activeTenant, detail, quote);
  const editablePlate = showWorkingCopy && e?.plate;
  const fit = fitProblem(study);
  const layout = e?.layout;
  const author = activity.find(entry => entry.action === "created")?.actor_name;
  const goToStudy = (openPlate = false) => {
    if (prepareReviewInBom(client, restored, issue, openPlate)) navigate("eng.materials");
  };
  const goToQuote = () => {
    if (!quote) return;
    emitNavHints({ "bomcad.sales.focusQuoteId": quote });
    navigate("ops.quotes");
  };
  return <section className="engineering-decision" aria-label="Engineering review">
    <div className="work-row">
      <strong className={issue.resolution === "approved" ? "work-state" : "work-hold"}>{reviewStatus(issue)}</strong>
      {issue.status_category !== "done" && <span>Approving lead · {lead}</span>}
      {quote && <span className="drawer-actions-row">
        {ids.length > 1 && <select className="select inline-select" aria-label="Linked quote" value={quote}
          onChange={ev => select(ev.target.value)}>{ids.map(id => <option key={id}>{id}</option>)}</select>}
        <button type="button" className="btn" onClick={goToQuote}>Return to quote <ArrowRight size={14} /></button>
      </span>}
    </div>
    <div>
      <h3>{study.partName || partId}</h3>
      <p>{e?.reason || issue.description.split("\n")[0]}</p>
      <small>Submitted {author && "by " + author} · {recorded(issue.created_at)}</small>
    </div>
    <section className="review-comparison" aria-label="Current and proposed revisions">
      <div>
        <small>Current · Rev {fromRevision || "—"}</small>
        {e && <><strong>{e.currentPart}</strong><span>{e.currentQty} {e.unit} {e.basis}</span></>}
        <span>{cost(currentMaterialCost)} in materials</span>
      </div>
      <ArrowRight size={17} aria-hidden />
      <div>
        <small>Proposed · Rev {toRevision}</small>
        {e && <><strong>{e.proposedPart}</strong><span>{e.proposedQty} {e.unit} {e.basis}</span></>}
        <span>{cost(materialCost)} in materials</span>
      </div>
    </section>
    <div className="work-row">
      <div>Batch of {quantity} {study.unit} · {formatShortDate(study.effectiveDate, true)}
        {study.plant && " · " + study.plant}</div>
      {currentMaterialCost !== null && materialCost !== null &&
        <strong>{formatSignedMoney(materialCost - currentMaterialCost)} per batch</strong>}
    </div>
    {!e && <p>{study.change}</p>}
    {prior && <div className="review-return">
      <strong>{prior.key} · Requested by {prior.signature.by}</strong>
      <p>{prior.signature.note}</p>
      {prior.study.evidence?.measurement && <small>Rev {prior.study.toRevision} · {prior.study.evidence.measurement}</small>}
    </div>}
    {editablePlate && <div className="work-row">
      <button type="button" className="btn btn-primary" onClick={() => goToStudy(true)}>
        Edit a copy of Rev {editablePlate.revision} <ArrowUpRight size={13} />
      </button>
    </div>}
    {e?.plate && <PlateBrief plate={e.plate} previous={prior?.study.evidence?.plate}
      viewLabel={editablePlate ? "View Rev " + editablePlate.revision + " drawing" : undefined}
      job={{ qty: quantity, label: [study.partId, "Rev " + study.toRevision, e.proposedPart].join(" · ") }}/>}
    {layout?.pair ? <div className="review-fit" data-problem={!!fit}>
      <div><strong>{dimension(layout.gap)}</strong><span>Housing walls</span></div>
      <div><strong>{Number((clampCenters + layout.move.distance).toFixed(3))} mm centers</strong>
        <span>{alignment(layout.move.distance)}</span></div>
      {fit && <p>{fit} Check the mounting holes at {clampCenters} mm centers.</p>}
    </div> : e?.measurement && <div className="work-note"><strong>Model check</strong><p>{e.measurement}</p></div>}
    {quote && (returned || prior) && <div className="work-row">
      <span>Sales follow-up · {quote}{sender && " · " + sender}</span>
      {returned && <span className="work-hold">Order on hold</span>}
    </div>}
    {showWorkingCopy && quote && <div className="work-row">
      <button type="button" className="btn" onClick={async () => {
        try {
          await keepHeldMachiningCopy(client, detail, quote);
          setCopyNotice("Saved in this browser. Reopen it from the machining quote guide.");
        } catch (error) {
          setCopyNotice(error instanceof DOMException ? "This browser couldn’t save the quote. Keep this tab open." :
            error instanceof Error ? error.message : "The quote couldn’t be saved.");
        }
      }}>Keep editable quote</button>
      {copyNotice && <span role="status">{copyNotice}</span>}
    </div>}
    {e?.shortages && <p><strong className="work-hold">Supply to check</strong> · {e.shortages}</p>}
    {e && <p>{[e.orderImpact, ...affectedOrders(study)].filter(Boolean).join(" · ")}</p>}
    <div className="work-row">
      <details>
        <summary>{study.components.length} {study.components.length === 1 ? "component" : "components"} for this batch</summary>
        <dl>{study.components.map(c => <div key={c.part_id + c.unit}>
          <dt>{c.part_id}</dt><dd>{c.qty_required} {c.unit}{c.qty_fixed && (Number(c.qty_fixed) === Number(c.qty_required)
            ? " per batch" : " including " + c.qty_fixed + " per batch")}</dd>
        </div>)}</dl>
      </details>
      {e && !editablePlate && <button type="button" className={returned ? "btn btn-primary" : "btn-link"} onClick={() => goToStudy()}>
        {returned ? "Revise in BOM" : "Open change study"} <ArrowUpRight size={13} />
      </button>}
    </div>
    {links.map(({ id, target }) => target.kind === "issue" && ["causes", "caused_by"].includes(target.relation)
      ? <button type="button" key={id} className="btn-link" onClick={() => onSelect(target.target_key)}>
        {target.relation === "causes" ? "Revised proposal" : "Previous proposal"} · {target.target_key}
      </button> : null)}
    {signed.length > 0 && <ol className="review-signatures" aria-label="Verification and decision history">
      {signed.map(entry => {
        const Icon = entry.action === "Reject revision" ? XCircle :
          ["Return for revision", "Reopen"].includes(entry.action) ? RotateCcw : CheckCircle2;
        return <li key={entry.at + entry.action}>
          <Icon size={16} aria-hidden />
          <div>
            <strong>{decisionLabel(entry.action, toRevision)} · {entry.by || entry.actorId}</strong>
            <small> {recorded(entry.at)}</small>
            <p>{entry.note}</p>
          </div>
        </li>;
      })}
    </ol>}
  </section>;
}
