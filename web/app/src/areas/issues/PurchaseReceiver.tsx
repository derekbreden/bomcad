import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { formatApiError } from "../../api/client";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState } from "../../state/AppStateContext";
import { followsPreset } from "./issueLabels";
import { usePurchaseBudgets } from "./PurchaseBudgets";
import { PurchaseFields, purchaseDraft, purchaseFields } from "./PurchaseFields";
import type { PurchaseDecision } from "./purchaseWork";
import { workBoard } from "./work";
import "./purchase.css";

/**
 * Brings a purchase decision onto the company's capital requests board: the quote becomes a
 * request once the person names the budget and terms, and an approve or hold decision submits it
 * for review with the reason. A decline stays a draft with its reason, on the record.
 */
export function PurchaseReceiver({ work, tenant, company, finish }: ReceiverProps<PurchaseDecision>) {
  const { navigate } = useAppState();
  const client = useQueryClient();
  const decision = work.draft;
  const [draft, setDraft] = useState(() => ({
    ...purchaseDraft(), title: decision.title, purpose: decision.reason, supplier: decision.supplier,
    quote: decision.quote, currency: decision.currency, price: decision.price, extras: decision.extras,
  }));
  const [chosenBoard, setBoard] = useState<string>();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const projects = useQuery({
    queryKey: ["issues", tenant, "projects"], queryFn: () => workBoard.listProjects(tenant), retry: false,
  });
  const boards = projects.data?.filter(project =>
    project.company === company.code && !project.archived && followsPreset(project.workflow, "capex")) ?? [];
  const board = boards.find(project => project.key === chosenBoard) ?? boards[0];
  const budgets = usePurchaseBudgets(tenant, board?.key);
  const request = purchaseFields(draft);
  const submits = decision.decision !== "Decline";
  const note = decision.decision && decision.reason.trim() ? decision.decision + ": " + decision.reason.trim() : "";

  async function bringIn() {
    if (!board || !request || busy) return;
    setBusy(true);
    setError("");
    try {
      const created = await workBoard.createIssue(tenant, { project_key: board.key, ...request });
      let issue = created.issue;
      if (submits) {
        issue = (await workBoard.transitionIssue(tenant, issue.key, {
          expected_version: issue.version, action: "Submit request", comment: note || null,
        })).issue;
      } else if (note) {
        await workBoard.addComment(tenant, issue.key, { body: note });
      }
      await client.invalidateQueries({ queryKey: ["issues", tenant] });
      emitNavHints({ "bomcad.issues.focusProjectKey": board.key, "bomcad.issues.focusIssueKey": issue.key });
      navigate("work.issues");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
    }
  }

  return <ReceiveFrame busy={busy} actions={board &&
    <button type="button" className="btn btn-primary" disabled={!request || busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : submits ? "Submit request" : "Save draft"}
    </button>}>
    <section className="receive-summary" aria-label="Decision">
      <h3>{decision.title || "Untitled purchase"}</h3>
      {decision.decision && <p className="cell-muted">{decision.decision}{decision.reason ? " · " + decision.reason : ""}</p>}
    </section>
    {projects.isPending ? <p role="status">Finding the capital requests board…</p>
      : projects.isError ? <p role="alert">Couldn’t open the ticket boards.</p>
      : !board ? <p role="alert">Add a capital requests board in Tickets to bring purchases in.</p>
      : <fieldset className="receive-fields" disabled={busy}>
        {boards.length > 1 && <label className="field">Board
          <select className="select" value={board.key} onChange={event => setBoard(event.target.value)}>
            {boards.map(project => <option key={project.key} value={project.key}>{project.name}</option>)}
          </select>
        </label>}
        <PurchaseFields draft={draft} onChange={setDraft} budgets={budgets.data} />
      </fieldset>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
