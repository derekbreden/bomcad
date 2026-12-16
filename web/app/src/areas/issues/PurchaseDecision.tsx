import { useState } from "react";
import { Download, PenLine } from "lucide-react";
import type { IssueRecord } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { formatLocalTimestamp, triggerBlobDownload } from "../../lib/format";
import { cost, currentApproval, sharingBudget, signedSteps, supplierRevision, total, type Offer, type PurchaseEntry } from "./purchase";
import { PurchaseFields, purchaseDraft, purchaseFields } from "./PurchaseFields";
import { purchaseCopy } from "./purchaseCopy";
import { workBoard } from "./work";

const signedAction: Record<string, string> = {
  "Submit request": "Requested", "Verify budget": "Budget verified", "Recheck budget": "Recheck requested",
  "Approve purchase": "Approved", "Decline purchase": "Declined", "Return for changes": "Returned", "Reopen": "Reopened",
};

export function decisionOwner(name: string) {
  return name === "You" ? "Your decision" : "Decision by " + name;
}

export function PurchaseCard({ issue, offer, lead }: { issue: IssueRecord; offer: Offer; lead: string }) {
  const last = signedSteps(issue).at(-1);
  return <div className="purchase-card">
    <strong>{cost(offer)} <small>{offer.currency}</small></strong>
    <span>{offer.supplier} · {offer.quote}</span>
    {last?.balance != null && <span className="work-state">{cost(offer, last.balance - total(offer))} remaining</span>}
    {last && <span className="cell-muted">{signedAction[last.action]} · {last.by}</span>}
    {issue.status === "decision" && <strong className="work-state purchase-next">{decisionOwner(lead)}</strong>}
    {issue.status === "draft" && last && <span className="work-hold">Revision requested</span>}
  </div>;
}

function Signatures({ entries }: { entries: PurchaseEntry[] }) {
  return <ol className="review-signatures purchase-signatures">
    {entries.map((step, i) => <li key={i}>
      <div>
        <strong>{signedAction[step.action]} · {step.by}</strong> <small>{formatLocalTimestamp(step.at)}</small>
        <p>{step.balance != null && <b>{cost(step.offer, step.balance)} available · </b>}{step.note}</p>
      </div>
    </li>)}
  </ol>;
}

function Breakdown({ offer }: { offer: Offer }) {
  return <>
    <strong>{offer.supplier} · {offer.quote}</strong>
    <p>{offer.terms}</p>
    <small>{cost(offer, offer.price_cents)} quoted{offer.extras_cents > 0 && " + " + cost(offer, offer.extras_cents) + " additional costs"}</small>
  </>;
}

function Differences({ previous, current, issue }: { previous: PurchaseEntry; current: Offer; issue: IssueRecord }) {
  const { offer, revision } = previous;
  const change = total(current) - total(offer);
  const amount = offer.currency !== current.currency ? offer.currency + " → " + current.currency :
    change ? cost(current, change, true) : "Same total";
  const changed = [
    offer.supplier !== current.supplier && "supplier",
    offer.quote !== current.quote && (offer.quote + " → " + current.quote),
    offer.terms !== current.terms && "terms",
    offer.account !== current.account && "budget",
    offer.price_cents !== current.price_cents && "price",
    offer.extras_cents !== current.extras_cents && "additional costs",
    previous.purpose !== issue.description && "business case",
    previous.title !== issue.title && "purchase",
  ].filter(Boolean);
  return <div className="work-note">
    <strong>{amount} from request {revision} · {cost(offer)} previously</strong>
    {changed.length > 0 && <p>Changed {changed.join(", ")}</p>}
    <p>{previous.by} · {previous.note}</p>
  </div>;
}

type PurchaseSave = (patch: NonNullable<ReturnType<typeof purchaseFields>>, version: number) => void;

export function EditPurchase({ issue, busy, cancel, save, proposal }: {
  proposal?: Offer;
  issue: IssueRecord; busy: boolean; cancel: () => void; save: PurchaseSave;
}) {
  const [draft, setDraft] = useState(() => purchaseDraft(issue, proposal));
  const [version] = useState(issue.version);
  const patch = purchaseFields(draft);
  const stale = version !== issue.version;
  const latest = signedSteps(issue).at(-1);
  return <form className="work-form" onSubmit={(ev) => {
    ev.preventDefault();
    if (!stale && patch && !busy) save(patch, version);
  }}>
    {latest && <p className="work-note">{proposal && <strong>Approval withdrawn · </strong>}{latest.by} · {latest.note}</p>}
    <PurchaseFields draft={draft} onChange={setDraft} />
    {stale && <p role="alert">The request changed. Cancel to review it before editing.</p>}
    <div className="drawer-actions-row">
      <button className="btn btn-primary" disabled={!patch || busy || stale}>Save changes</button>
      <button type="button" className="btn" disabled={busy} onClick={cancel}>Cancel</button>
    </div>
  </form>;
}

export function PurchaseDecision({ issue, offer, tenant, edit, refresh, related = [], onSelect, compare }: {
  compare?: (replacement: Offer) => void;
  related?: IssueRecord[]; onSelect: (key: string) => void;
  issue: IssueRecord; offer: Offer; tenant: string; edit?: (proposal?: Offer) => void; refresh: () => void;
}) {
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const log = signedSteps(issue);
  const draft = issue.status === "draft";
  const revision = (log.at(-1)?.revision ?? 0) + Number(draft);
  const current = log.filter(step => step.revision === revision);
  const previous = log.filter(step => step.revision < revision);
  const last = previous.at(-1);
  const oldRevisions = [...new Set(previous.map(s => s.revision))].reverse();
  const balance = [...current].reverse().find(step => step.action === "Verify budget" || step.action === "Recheck budget")?.balance;
  const approved = currentApproval(issue);
  const replacement = supplierRevision(issue);
  const others = sharingBudget(issue, related);
  const combined = others.reduce((sum, item) => sum + item.amount, total(offer));

  async function download() {
    setBusy(true);
    setError("");
    try {
      const result = await workBoard.getIssue(tenant, issue.key);
      const page = purchaseCopy(result.issue, issue, inBrowserSample);
      if (!page) {
        setError("The request changed. Review the current decision before downloading.");
        refresh();
        return;
      }
      triggerBlobDownload(new Blob([page], { type: "text/html;charset=utf-8" }), issue.key + "-request-" + revision + "-approval.html");
    } catch {
      setError("Couldn’t verify the current approval. Reconnect and try again.");
    } finally {
      setBusy(false);
    }
  }

  return <>
    <div className="purchase-figures">
      <div><small>Request {revision} · {offer.currency}</small><h2>{cost(offer)}</h2></div>
      <div><small>{offer.account}</small>
        {balance != null ? <>
          <h3 className="work-state">{cost(offer, balance - total(offer))} {issue.resolution === "declined" ? "would remain" : "remaining"}</h3>
          <small>of {cost(offer, balance)} available</small>
        </> : <h3>{current.at(-1)?.action === "Recheck budget" ? "Recheck requested" : "Budget unverified"}</h3>}
      </div>
    </div>
    <div className="purchase-breakdown"><Breakdown offer={offer} /></div>
    <div><small>Business case</small><p>{issue.description}</p></div>
    {others.length > 0 && <div className="purchase-others">
      <div className="work-row">
        <strong>{offer.account} · {cost(offer, combined)} requested together</strong>
        {balance != null && combined > balance &&
          <strong className="work-hold">{cost(offer, combined - balance)} over budget</strong>}
      </div>
      {others.map(item => <button key={item.key} className="btn-link" type="button" onClick={() => onSelect(item.key)}>
        {item.key} · {item.title} · {cost(offer, item.amount)}
      </button>)}
    </div>}
    {last && <Differences previous={last} current={offer} issue={issue} />}
    {edit && draft && <button type="button" className="btn purchase-edit" onClick={() => edit()}><PenLine size={13} /> Edit request</button>}
    {current.length > 0 && <Signatures entries={current} />}
    {approved && <div className="work-row">
      <button type="button" disabled={busy} className="btn btn-primary" onClick={() => void download()}>
        <Download size={14} /> Download approval</button>
      <small>Supplier terms and approval only</small>
      {error && <span role="alert">{error}</span>}
    </div>}
    {replacement && ((approved && compare) || (draft && edit && last?.action === "Reopen")) &&
      <div className="work-row purchase-incoming">
        <div><small>Revised quote from {replacement.supplier}</small>
          <h3>{replacement.quote} · {cost(replacement)}</h3>
        </div>
        {approved && compare
          ? <button type="button" className="btn" onClick={() => compare(replacement)}>Compare revised quote</button>
          : <button type="button" className="btn" onClick={() => edit?.(replacement)}>Use revised quote</button>}
      </div>}
    {oldRevisions.map(rev => {
      const steps = previous.filter(step => step.revision === rev);
      const first = steps[0];
      return <details key={rev} className="purchase-history">
        <summary>Request {rev} · {first.offer.quote} · {cost(first.offer)} · {steps.at(-1)?.action === "Reopen" ? "Reopened" : "Returned"}</summary>
        <h3>{first.title}</h3>
        <div className="purchase-breakdown"><Breakdown offer={first.offer} /></div>
        <p>{first.purpose}</p>
        <p>Budget · {first.offer.account}</p>
        <Signatures entries={steps} />
      </details>;
    })}
  </>;
}

export function ComparePurchase({ issue, approved, proposal, onCancel, onReopen, busy }: {
  issue: IssueRecord; approved: PurchaseEntry; proposal: Offer;
  onCancel: () => void; onReopen: (reason: string) => void; busy: boolean;
}) {
  const [reason, setReason] = useState("");
  const [version] = useState(issue.version);
  const stale = issue.version !== version;
  const offer = approved.offer;
  const balance = signedSteps(issue).at(-2)?.balance;
  const change = total(proposal) - total(offer);
  const remaining = balance == null ? undefined : balance - total(proposal);
  return <form className="work-detail purchase-ticket" onSubmit={ev => {
    ev.preventDefault();
    if (!busy && !stale && reason.trim()) onReopen(reason.trim());
  }}>
    <div className="purchase-comparison">
      <section>
        <small>Approved by {approved.by}</small>
        <h2>{cost(offer)}</h2>
        <Breakdown offer={offer} />
      </section>
      <section>
        <small>Proposed · {proposal.currency}</small>
        <h2>{cost(proposal)}</h2>
        <Breakdown offer={proposal} />
      </section>
    </div>
    <div>
      <h3>{change ? cost(offer, Math.abs(change)) + (change > 0 ? " more" : " less") : "No change in price"}</h3>
      {remaining !== undefined && <p>
        At the last budget check, this quote would {remaining >= 0
          ? "leave " + cost(offer, remaining) + " available." : "exceed the budget by " + cost(offer, -remaining) + "."}
      </p>}
    </div>
    <label className="purchase-reason">Reason for reopening (internal)
      <textarea className="textarea" rows={2} required value={reason} onChange={ev => setReason(ev.target.value)} />
    </label>
    <p>Withdrawing approval keeps the signed copy of {offer.quote} in history. Review {proposal.quote} as a draft before sending it back for a budget check.</p>
    {stale && <p role="alert">This request changed. Return to the decision and compare again.</p>}
    <div className="drawer-actions-row">
      <button type="submit" className="btn btn-primary" disabled={stale || busy || !reason.trim()}>Withdraw approval</button>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>Keep approval</button>
    </div>
  </form>;
}
