import type {
  AdjustPurchaseBudgetRequest, BudgetEntry, IssueDetail, IssueProject, IssueRecord, PurchaseBudget,
} from "../../api/issuesClient";
import { followsPreset } from "./issueLabels";
import { budgetFor, budgetId, maxCents, purchase, signedSteps, total, type Offer } from "./purchase";

type Limit = { project: string; entry: BudgetEntry };
type Fund = {
  name?: string; currency: string; opening?: BudgetEntry; committed: number; elsewhere: number;
  requests: PurchaseBudget["requests"]; history: BudgetEntry[];
};

export function sampleBudgets(details: IssueDetail[], projectFor: (key: string) => IssueProject) {
  const limits = new Map<string, Limit[]>();

  function read(project: string): PurchaseBudget[] {
    const board = projectFor(project);
    if (!board || !followsPreset(board.workflow, "capex")) throw new Error("Choose a capital purchases board.");
    const map = new Map<string, Fund>();
    function account(offer: Offer, local: boolean) {
      const key = budgetId(offer);
      let fund = map.get(key);
      if (!fund) {
        fund = { currency: offer.currency, committed: 0, elsewhere: 0, requests: [], history: [] };
        map.set(key, fund);
      }
      if (local) fund.name ??= offer.account.trim();
      return fund;
    }
    for (const { issue } of details) {
      const current = purchase(issue);
      if (!current || issue.company !== board.company) continue;
      const local = issue.project_key === project;
      let committed: Offer | undefined;
      for (const step of signedSteps(issue)) {
        const fund = account(step.offer, local);
        if (step.action === "Verify budget") {
          if (step.balance != null && (!fund.opening || fund.opening.at > step.at)) fund.opening = {
            action: "opening", amount_cents: step.balance, at: step.at, reason: "",
            key: local ? issue.key : "", quote: local ? step.offer.quote : "", revision: local ? step.revision : 0,
            by: local ? step.by : "", actor_id: local ? step.actorId : "",
          };
          continue;
        }
        if (step.action === "Approve purchase") committed = step.offer;
        else if (step.action === "Reopen" && committed) committed = undefined;
        else continue;
        if (local) fund.history.push({
          action: committed ? "commit" : "release", key: issue.key, quote: step.offer.quote,
          revision: step.revision, amount_cents: total(step.offer), by: step.by, actor_id: step.actorId,
          at: step.at, reason: "",
        });
      }
      const offer = committed ?? current;
      const fund = account(offer, local);
      const amount_cents = total(offer);
      if (committed) {
        fund.committed += amount_cents;
        if (!local) fund.elsewhere += amount_cents;
      }
      if (local && (committed || ["review", "decision"].includes(issue.status))) {
        fund.requests.push({
          key: issue.key, title: issue.title, quote: offer.quote, amount_cents,
          status: committed ? "committed" : issue.status,
        });
      }
    }
    return Array.from(map).sort(([a], [b]) => a.localeCompare(b)).flatMap(([key, fund]) => {
      if (!fund.name) return [];
      const changes = limits.get(board.company + "/" + key) ?? [];
      const limit_cents = changes.at(-1)?.entry.amount_cents ?? fund.opening?.amount_cents ?? null;
      if (fund.opening && (!changes[0] || changes[0].entry.at > fund.opening.at)) fund.history.push(fund.opening);
      const stamp = JSON.stringify([board.company, project, key, limit_cents, changes.length, fund.committed, fund.requests, fund.history]);
      const history = fund.history.concat(changes.map(l => l.project === project ? l.entry :
        { ...l.entry, actor_id: "", by: "", reason: "" })).sort((a,b) => b.at.localeCompare(a.at));
      return structuredClone([{
        account: fund.name, currency: fund.currency, committed_cents: fund.committed, elsewhere_cents: fund.elsewhere,
        limit_cents, available_cents: limit_cents === null ? null : limit_cents - fund.committed,
        stamp, requests: fund.requests, history, can_adjust: !board.archived,
      }]);
    });
  }

  function adjust(project: string, change: AdjustPurchaseBudgetRequest) {
    const budget = read(project).find(b => b.stamp === change.stamp);
    if (!budget) throw new Error("The budget changed. Review its commitments first.");
    if (!budget.can_adjust || !change.reason.trim() || new TextEncoder().encode(change.reason.trim()).length > 2000) {
      throw new Error("An administrator must explain a change to the shared budget.");
    }
    const amount = change.limit_cents;
    if (!Number.isSafeInteger(amount) || amount < budget.committed_cents || amount > maxCents || amount === budget.limit_cents) {
      throw new Error("Enter a different total that covers the committed amount.");
    }
    const key = projectFor(project).company + "/" + budgetId(budget);
    limits.set(key, [...(limits.get(key) ?? []), { project, entry: {
      key: "", quote: "", revision: 0, action: "limit", amount_cents: amount, by: "You", actor_id: "You",
      at: new Date().toISOString(), reason: change.reason.trim(),
    } }]);
    return read(project);
  }

  function available(issue: IssueRecord) {
    const offer = purchase(issue);
    return offer ? budgetFor(read(issue.project_key), offer)?.available_cents ?? null : null;
  }

  return { read, adjust, available };
}
