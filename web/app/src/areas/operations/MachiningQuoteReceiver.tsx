import { useMemo, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { arrayBufferToBase64, formatMoney } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { newContactId, useMasterContacts } from "../books/components/ContactsBookPanel";
import { contactKey, personKey } from "../books/customerMatch";
import { summarize } from "../engineering/plate/drawing";
import { designFile } from "../engineering/plate/plateWork";
import { reviewStatus } from "../issues/engineeringReview";
import { requestReview } from "../issues/StudyReview";
import { workBoard } from "../issues/work";
import { useCompanyPlant } from "./companyPlant";
import { quoteStudies, type MachiningQuoteFields } from "./machiningQuotes";
import { quoteRequest, reviewDecisions, reviewStudy } from "./quoteArrival";
import { customerAddress } from "./stockArrival";

/**
 * Brings a machining quote into the company's sales: the customer joins its customers or matches
 * the one it has, the drawing goes into the vault, the quote is saved with every quantity it
 * offered, and the engineering review is asked for again with the decisions it already had.
 * The quote then opens.
 */
export function MachiningQuoteReceiver({ work, tenant, company, finish }: ReceiverProps<MachiningQuoteFields>) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const { quote, customer, review } = work.draft;
  const contacts = useMasterContacts("customers", true, company.code);
  const { plant, pending } = useCompanyPlant(tenant, company.code);
  const match = useMemo(() => contacts.data?.find(contact => contactKey(contact) === personKey(customer.name, customerAddress(customer))),
    [contacts.data, customer]);
  const study = quoteStudies(quote)[0];
  const plate = study?.evidence?.plate;
  const offered = quote.qty_options?.length ? quote.qty_options.flatMap(option => option.batch ? [option.batch] : []) : quote.lines;

  async function bringIn() {
    if (busy || !contacts.data) return;
    setBusy(true);
    setError("");
    try {
      let id = match?.id;
      if (!id) {
        id = newContactId("customers", customer.name, contacts.data.map(contact => contact.id));
        await bomcadApi.createMaster(tenant, "customers", { ...customer, id, code: id, company: company.code });
      }
      if (plate) {
        const file = designFile(plate);
        await bomcadApi.uploadTenantFile(tenant, {
          filename: file.name, mime_type: "application/json", company: company.code,
          content_base64: arrayBufferToBase64(await file.arrayBuffer()), revision: plate.revision,
          linked_entity_kind: "drawing", pdm_state: "in_work",
        });
      }
      const at = { tenant, company: company.code, plant };
      await bomcadApi.createSalesQuote(tenant, quoteRequest(work.draft, { ...at, customer: id }));
      const reviewed = reviewStudy(work.draft, at);
      if (reviewed) {
        const asked = await requestReview(reviewed, reviewed.evidence?.reason || quote.id);
        const decisions = reviewDecisions(work.draft);
        if (decisions) await workBoard.addComment(tenant, asked.issue.key, { body: decisions });
      }
      await Promise.all(["sales-quotes", "master-contacts", "tenant-files", "issues"]
        .map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
      emitNavHints({ "bomcad.sales.focusQuoteId": quote.id });
      navigate("ops.quotes");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
      void contacts.refetch();
    }
  }

  const canBring = caps.can_write_sales && !caps.is_agent;
  return <ReceiveFrame busy={busy} actions={contacts.data && !pending && canBring &&
    <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : "Save quote"}
    </button>}>
    <section className="receive-summary" aria-label="Quote">
      <h3>{String(quote.title ?? quote.id)}</h3>
      <p className="cell-muted">Quote {quote.id} · {customer.name} · {contacts.data
        ? match ? "Already in " + company.name : "New customer" : "Checking customers…"}</p>
    </section>
    <div className="table-wrap">
      <table className="data-table stack-on-phone">
        <thead><tr><th>Quantity</th><th className="num">Each</th><th className="num">Total</th></tr></thead>
        <tbody>{offered.map(line => <tr key={line.qty}>
          <td data-label="Quantity">{line.qty} {line.unit}</td>
          <td data-label="Each" className="num">{formatMoney(line.unit_price)}</td>
          <td data-label="Total" className="num">{formatMoney(line.line_total ?? Number(line.qty) * Number(line.unit_price))}</td>
        </tr>)}</tbody>
      </table>
    </div>
    {plate && <p>Drawing · {summarize(plate)}</p>}
    {review && <section className="receive-summary" aria-label="Engineering review">
      <h3>Engineering review · {reviewStatus(review.detail.issue)}</h3>
      <p className="cell-muted">{reviewDecisions(work.draft).split("\n").filter(Boolean).join(" · ") || review.detail.issue.key}</p>
    </section>}
    {!canBring && <p role="alert">Ask someone who can write quotes in {company.name} to bring this in.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
