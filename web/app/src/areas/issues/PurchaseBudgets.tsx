import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { RefreshCw } from "lucide-react";
import type { PurchaseBudget } from "../../api/issuesClient";
import { DrawerModal } from "../../components/DrawerModal";
import { formatLocalTimestamp, formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import { budgetId, cents } from "./purchase";
import { workBoard } from "./work";

export function usePurchaseBudgets(tenant: string, project?: string) {
  const { authUser } = useAppState();
  return useQuery({
    queryKey: ["issues", tenant, "budgets", project, authUser?.email],
    queryFn: () => workBoard.purchaseBudgets(tenant, project!),
    enabled: !!project, retry: false, refetchOnWindowFocus: "always", refetchOnMount: "always",
  });
}

type Props = {
  tenant: string; project: string; canWrite: boolean; selected: string; choose: (id: string) => void;
  open: (key: string) => void; create: () => void;
};

export function PurchaseBudgets(props: Props) {
  const query = usePurchaseBudgets(props.tenant, props.project);
  const budgets = query.data ?? [];
  const current = budgets.find(b => budgetId(b) === props.selected) ?? budgets[0];
  if (query.isError) return <p role="alert">Couldn’t check the budgets. <button className="btn-link" onClick={() => void query.refetch()}>Retry</button></p>;
  if (query.isPending) return <p role="status">Checking the budgets…</p>;
  if (!current) return <div className="work-detail">
    <h2>Start with a request</h2>
    <p>The first budget check sets the amount available to requests with the same budget and currency.</p>
    {props.canWrite && <button className="btn btn-primary" onClick={props.create}>Create a purchase request</button>}
  </div>;
  return <section className="purchase-budgets">
    <div className="work-row">
      {budgets.length > 1 ? <select className="select inline-select" aria-label="Budget" value={budgetId(current)}
        onChange={e => props.choose(e.target.value)}>
        {budgets.map(b => <option key={budgetId(b)} value={budgetId(b)}>{b.account} · {b.currency}</option>)}
      </select> : <h2>{current.account} · {current.currency}</h2>}
      <button type="button" className="btn btn-icon" aria-label="Refresh budget" disabled={query.isFetching}
        onClick={() => void query.refetch()}><RefreshCw size={14} /></button>
    </div>
    <BudgetPlan {...props} key={budgetId(current)} budget={current} busy={query.isFetching} />
  </section>;
}

function BudgetPlan({ tenant, project, canWrite, budget, busy, open }: Props & { budget: PurchaseBudget; busy: boolean }) {
  const { reportApiError, pushToast } = useAppState();
  const client = useQueryClient();
  const [adjusting, setAdjusting] = useState("");
  const [saving, setSaving] = useState(false);
  const [limit, setLimit] = useState("");
  const [reason, setReason] = useState("");
  const [selected, setSelected] = useState<string[]>([]);
  const money = (n: number) => formatMoney(n / 100, budget.currency);
  const available = budget.available_cents;
  const requested = budget.requests.filter(r => r.status !== "committed");
  const committed = budget.requests.filter(r => r.status === "committed");
  const sum = requested.reduce((n, r) => n + r.amount_cents, 0);
  const planned = requested.filter(r => selected.includes(r.key));
  const preview = planned.reduce((n, r) => n + r.amount_cents, 0);
  const amount = cents(limit);
  const changed = budget.stamp !== adjusting;
  const ready = !changed && amount !== null && amount >= budget.committed_cents && amount !== budget.limit_cents && reason.trim();
  const adjust = async () => {
    if (!ready || amount === null || busy || saving) return;
    setSaving(true);
    try {
      const updated = await workBoard.adjustPurchaseBudget(tenant, project,
        { stamp: adjusting, limit_cents: amount, reason });
      client.setQueriesData({ queryKey: ["issues", tenant, "budgets", project] }, updated);
      setAdjusting("");
      pushToast({ tone: "ok", title: "Budget set to " + money(amount) });
    } catch (err) {
      reportApiError("Change budget", err);
      void client.invalidateQueries({ queryKey: ["issues", tenant, "budgets", project] });
    } finally { setSaving(false); }
  };
  const summary = (after: number) => after >= 0
    ? <strong className="work-state">{money(after)} would remain</strong>
    : <strong className="work-hold">{money(-after)} short</strong>;
  const row = (item: PurchaseBudget["requests"][number]) => {
    const { key, title, quote, status, amount_cents } = item;
    const active = status !== "committed";
    return <div className="budget-row" key={key}>
      <button type="button" className="btn-link" onClick={() => open(key)}>
        {key} · {title}
        <small>{quote} · {active ? status === "decision" ? "Awaiting decision" : "Budget review" : "Approved"}</small>
      </button>
      <strong>{money(amount_cents)}</strong>
      {active && available != null && <>
        {summary(available - amount_cents)}
        {requested.length > 1 && <label>
          <input type="checkbox" checked={selected.includes(key)} aria-label={"Preview " + key} onChange={e =>
            setSelected(e.target.checked ? [...selected, key] : selected.filter(k => k !== key))} /> Preview
        </label>}
      </>}
    </div>;
  };
  return <>
    <div className="budget-summary">
      <div><small>Available</small><h2>{available == null ? "Unchecked" : money(available)}</h2></div>
      <div><small>Committed</small><strong>{money(budget.committed_cents)}</strong></div>
      <div><small>Budget</small><strong>{budget.limit_cents == null ? "Not set" : money(budget.limit_cents)}</strong></div>
      {budget.can_adjust && canWrite && <button className="btn" disabled={busy} onClick={() => {
        setLimit(""); setReason(""); setAdjusting(budget.stamp);
      }}>{available == null ? "Set budget" : "Change budget"}</button>}
    </div>
    {!!requested.length && <section>
      <div className="work-row">
        <h3>{money(sum)} pending</h3>
        {available != null && sum > available && <strong className="work-hold">{money(sum - available)} over budget</strong>}
      </div>
      {requested.map(row)}
      {!!planned.length && available != null && <div className="budget-preview" aria-live="polite">
        <span>Preview · {planned.map(r => r.key).join(" + ")} · {money(preview)}</span>
        {summary(available - preview)}
        <button type="button" className="btn-link" onClick={() => setSelected([])}>Clear preview</button>
      </div>}
    </section>}
    {(committed.length > 0 || budget.elsewhere_cents > 0) && <section>
      <h3>Commitments</h3>
      {committed.map(row)}
      {budget.elsewhere_cents > 0 && <div className="budget-row">
        <span>Other boards</span><strong>{money(budget.elsewhere_cents)}</strong>
      </div>}
    </section>}
    {!!budget.history.length && <details className="purchase-history">
      <summary>Budget history · {budget.history.length}</summary>
      {budget.history.map((entry, i) => <div className="budget-history" key={i}>
        <strong>{entry.action === "opening" ? "Opening budget" : entry.action === "limit" ? "Budget set to" : entry.action === "commit" ? "Committed" : "Released"} {money(entry.amount_cents)}</strong>
        {entry.key && <button className="btn-link" onClick={() => open(entry.key)}>
          {entry.key} · Request {entry.revision} · {entry.quote}
        </button>}
        <small>{entry.by || "Another board"} · {formatLocalTimestamp(entry.at)}</small>
        {entry.reason && <p>{entry.reason}</p>}
      </div>)}
    </details>}
    {adjusting && <DrawerModal open title={available == null ? "Set budget" : "Change budget"} subtitle={budget.account + " · " + budget.currency}
      onClose={() => setAdjusting("")}>
      <form className="work-form release-form" onSubmit={e => { e.preventDefault(); void adjust(); }}>
        <p>{money(budget.committed_cents)} committed{budget.limit_cents !== null && " of " + money(budget.limit_cents)} across this company.</p>
        <label>New total budget
          <input className="input" inputMode="decimal" required value={limit} onChange={e => setLimit(e.target.value)} />
        </label>
        {amount != null && (amount < budget.committed_cents
          ? <p className="work-hold">The total must cover existing commitments.</p>
          : <p>{money(amount - budget.committed_cents)} available after commitments.</p>)}
        <label>Reason for the change · Internal
          <textarea className="textarea" rows={3} required value={reason} onChange={e => setReason(e.target.value)} />
        </label>
        {changed && <p role="alert">The budget changed. Close this window and review the commitments first.</p>}
        <button className="btn btn-primary" disabled={!ready || busy || saving}>Sign budget</button>
      </form>
    </DrawerModal>}
  </>;
}
