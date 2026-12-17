import type { PurchaseBudget } from "../../api/issuesClient";
import { useState } from "react";
import { Download, PenLine } from "lucide-react";
import type { IssueRecord } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { formatLocalTimestamp, triggerBlobDownload } from "../../lib/format";
import { cost, currentApproval, signedSteps, supplierRevision, total, type Offer, type PurchaseEntry } from "./purchase";
import { PurchaseFields, purchaseDraft, purchaseFields } from "./PurchaseFields";
import { purchaseCopy, type PurchaseCopyAudience } from "./purchaseCopy";
import { PurchaseTiming } from "./PurchaseTiming";
import { workBoard } from "./work";

const signedAction: Record<string, string> = {
  "Submit request": "Requested", "Verify budget": "Budget verified", "Recheck budget": "Recheck requested",
  "Approve purchase": "Approved", "Decline purchase": "Declined", "Return for changes": "Returned", "Reopen": "Reopened",
};

export function decisionOwner(name: string) {
  return name === "You" ? "Your decision" : "Decision by " + name;
}

export function PurchaseCard({ issue, offer, lead, budget }: { budget?: PurchaseBudget; issue: IssueRecord; offer: Offer; lead: string }) {
  const last = signedSteps(issue).at(-1);
  const available = budget?.available_cents;
  const active = ["decision", "review"].includes(issue.status);
  const short = active && available != null && available < total(offer);
  return <div className="purchase-card">
    <strong>{cost(offer)} <small>{offer.currency}</small></strong>
    <span>{offer.supplier} · {offer.quote}</span>
    {available != null && active && <span className={short ? "work-hold" : "work-state"}>
      {short ? cost(offer, total(offer) - available) + " short" : cost(offer, available - total(offer)) + " would remain"}</span>}
    {currentApproval(issue) && <strong className="work-state">Committed · {offer.account}</strong>}
    {last && <span className="cell-muted">{signedAction[last.action]} · {last.by}</span>}
    {issue.status === "decision" && !short && <strong className="work-state purchase-next">{decisionOwner(lead)}</strong>}
    {issue.status === "draft" && last && <span className="work-hold">Revision requested</span>}
  </div>;
}

function Signatures({ entries }: { entries: PurchaseEntry[] }) {
  return <ol className="review-signatures purchase-signatures">
    {entries.map((step, i) => <li key={i}>
      <div>
        <strong>{signedAction[step.action]} · {step.by}</strong> <small>{formatLocalTimestamp(step.at)}</small>
        <p>
          {step.action === "Approve purchase" ? <b>{cost(step.offer)} committed · </b> :
            step.balance != null && <b>{cost(step.offer, step.balance)} available at check · </b>}
          {step.note}
        </p>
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

export function EditPurchase({ issue, busy, cancel, save, proposal, budgets }: {
  proposal?: Offer; budgets?: PurchaseBudget[];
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
    <PurchaseFields budgets={budgets} draft={draft} onChange={setDraft} />
    {stale && <p role="alert">The request changed. Cancel to review it before editing.</p>}
    <div className="drawer-actions-row">
      <button className="btn btn-primary" disabled={!patch || busy || stale}>Save changes</button>
      <button type="button" className="btn" disabled={busy} onClick={cancel}>Cancel</button>
    </div>
  </form>;
}

export function PurchaseDecision({ issue, offer, tenant, edit, refresh, budget, onBudget, onSelect, compare }: {
  compare?: (replacement: Offer) => void;
  budget?: PurchaseBudget; onBudget?: () => void; onSelect: (key: string) => void;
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
  const available = budget?.available_cents;
  const pending = !approved && issue.resolution !== "declined";
  const remaining = available == null ? null : available - (pending ? total(offer) : 0);
  const others = budget?.requests.filter(item => item.key !== issue.key) ?? [];
  const combined = others.filter(item => item.status !== "committed")
    .reduce((sum, item) => sum + item.amount_cents, pending ? total(offer) : 0);

  async function download(audience: PurchaseCopyAudience) {
    setBusy(true);
    setError("");
    try {
      const result = await workBoard.getIssue(tenant, issue.key);
      const page = purchaseCopy(result.issue, issue, inBrowserSample, audience);
      if (!page) {
        setError("The request changed. Review the current decision before downloading.");
        refresh();
        return;
      }
      const name = audience === "internal" ? "internal-decision" : "approval";
      triggerBlobDownload(new Blob([page], { type: "text/html;charset=utf-8" }), issue.key + "-request-" + revision + "-" + name + ".html");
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
        {remaining !== null && available != null ? <>
          <h3 className={remaining < 0 ? "work-hold" : "work-state"}>{cost(offer, Math.abs(remaining))} {remaining < 0 ? "short" : pending ? "would remain" : "available"}</h3>
          <small>{pending ? (remaining < 0 ? "" : "of ") + cost(offer, available) + " available" : approved ? "After this commitment" : "No commitment"}</small>
        </> : <h3>{!budget ? "Checking budget…" : "Budget unverified"}</h3>}
      </div>
    </div>
    <div className="purchase-breakdown"><Breakdown offer={offer} /></div>
    {pending && <PurchaseTiming key={issue.key} company={issue.company} tenant={tenant} offer={offer} />}
    <div><small>Business case</small><p>{issue.description}</p></div>
    {budget && <div className="purchase-others">
      <div className="work-row">
        <strong>{budget.account}{budget.limit_cents != null && " · " + cost(offer, budget.committed_cents) + " of " + cost(offer, budget.limit_cents) + " committed"}</strong>
        {onBudget && <button type="button" className="btn-link" onClick={onBudget}>View budget</button>}
      </div>
      {others.map(item => <button key={item.key} className="btn-link" type="button" onClick={() => onSelect(item.key)}>
        {item.key} · {item.title} · {cost(offer, item.amount_cents)} · {item.status === "committed" ? "Committed" : "Pending"}
      </button>)}
      {budget.elsewhere_cents > 0 && <span>{cost(offer, budget.elsewhere_cents)} committed on other boards</span>}
      {available != null && combined > available && others.some(r => r.status !== "committed") &&
        <span className="work-hold">{cost(offer, combined)} requested · {cost(offer, combined - available)} over budget</span>}
      {balance != null && available != null && pending && balance !== available &&
        <span className="work-hold">Finance checked {cost(offer, balance)}. The available amount has changed.</span>}
    </div>}
    {last && <Differences previous={last} current={offer} issue={issue} />}
    {edit && draft && <button type="button" className="btn purchase-edit" onClick={() => edit()}><PenLine size={13} /> Edit request</button>}
    {current.length > 0 && <Signatures entries={current} />}
    {approved && <div className="work-row">
      <button type="button" disabled={busy} className="btn btn-primary" onClick={() => void download("internal")}>
        <Download size={14} /> Save internal decision</button>
      <button type="button" disabled={busy} className="btn" onClick={() => void download("supplier")}>
        <Download size={14} /> Download supplier approval</button>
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

export function ComparePurchase({ issue, approved, proposal, onCancel, onReopen, busy, budget }: {
  issue: IssueRecord; approved: PurchaseEntry; proposal: Offer; budget?: PurchaseBudget;
  onCancel: () => void; onReopen: (reason: string) => void; busy: boolean;
}) {
  const [reason, setReason] = useState("");
  const [version] = useState(issue.version);
  const stale = issue.version !== version;
  const offer = approved.offer;
  const available = budget?.available_cents;
  const change = total(proposal) - total(offer);
  const remaining = available == null ? undefined : available - change;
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
        Replacing this commitment would {remaining >= 0
          ? "leave " + cost(offer, remaining) + " available." : "exceed the budget by " + cost(offer, -remaining) + "."}
      </p>}
    </div>
    <label className="purchase-reason">Reason for reopening (internal)
      <textarea className="textarea" rows={2} required value={reason} onChange={ev => setReason(ev.target.value)} />
    </label>
    <p>Withdrawing approval frees {cost(offer)} and keeps the signed copy of {offer.quote} in history. Review {proposal.quote} as a draft before sending it back for a budget check.</p>
    {stale && <p role="alert">This request changed. Return to the decision and compare again.</p>}
    <div className="drawer-actions-row">
      <button type="submit" className="btn btn-primary" disabled={stale || busy || !reason.trim()}>Withdraw approval</button>
      <button type="button" className="btn" disabled={busy} onClick={onCancel}>Keep approval</button>
    </div>
  </form>;
}
