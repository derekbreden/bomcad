import { agentOf, asAgent } from "../../lib/actors";
import { formatLocalTimestamp, formatMoney, formatShortDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import type { Customer360Response } from "../../types/domain";

const asStr = (val: unknown, fallback = "—") =>
  val === null || val === undefined ? fallback : typeof val === "string" ? val.trim() || fallback : typeof val === "number" || typeof val === "boolean" ? String(val) : fallback;
const UUID_RE = /^[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;
const looksLikeUuid = (s: string) => UUID_RE.test(s.trim());
const resolveAuditActor = (ev: Record<string, unknown>) => {
  const actorName = asStr(ev.actor_name, "");
  if (actorName && !looksLikeUuid(actorName)) return actorName;
  const actorId = asStr(ev.actor_id, "");
  if (!actorId) return "—";
  const person = agentOf(actorId);
  if (person !== undefined) return asAgent(looksLikeUuid(person) ? "Team member" : person);
  return looksLikeUuid(actorId) ? "Team member" : actorId;
};

export function CustomerAccountHistory({ c360, onOpenOrder, onOpenBooksReceivables }: {
  c360: Customer360Response;
  onOpenOrder: (id: string) => void;
  onOpenBooksReceivables: () => void;
}) {
  const showInvoice = (id: string, date: string) => {
    emitNavHints({ "bomcad.books.focusInvoiceId": id, "bomcad.books.invoiceDate": date });
    onOpenBooksReceivables();
  };

  return (
    <>
      {c360.open_invoices.length > 0 && (
        <section data-testid="customer-360-open-invoices">
          <h3 className="customer-section-title">Unpaid invoices</h3>
          {c360.open_invoices.map((inv, idx) => {
            const pastDue = Number(inv.days_past_due ?? 0);
            return (
              <div key={asStr(inv.invoice_id, String(idx))} className="customer-record-row">
                <span>
                  {inv.kind === "credit_note" ? asStr(inv.invoice_id) : (
                    <button type="button" className="btn-link"
                      onClick={() => showInvoice(asStr(inv.invoice_id), asStr(inv.date, ""))}>
                      {asStr(inv.invoice_id)}
                    </button>
                  )}
                  <span className="cell-muted"> · due {formatShortDate(asStr(inv.due_date ?? inv.date), true)}</span>
                </span>
                <span className="customer-record-right">
                  {pastDue > 0 && <span style={{ color: "var(--err-ink)" }}>{pastDue} days late</span>}
                  <span className="money">{formatMoney(asStr(inv.open_amount, "0"), asStr(inv.currency, "USD"))}</span>
                </span>
              </div>
            );
          })}
        </section>
      )}

      {c360.credit_history.length > 0 && (
        <section data-testid="customer-360-audit-trail">
          <h3 className="customer-section-title">Account history</h3>
          {c360.credit_history.map((ev, idx) => {
            const invoiceDate = asStr(ev.invoice_date, "");
            const source = asStr(ev.aggregate_id, "");
            const time = asStr(ev.occurred_at, "");
            const label = asStr(ev.summary);
            const open = invoiceDate && source
              ? () => showInvoice(source, invoiceDate)
              : c360.orders.some(order => order.id === source) ? () => onOpenOrder(source) : null;
            return (
              <div key={asStr(ev.event_id, String(idx))} className="customer-record-row">
                <div style={{ minWidth: 0 }}>
                  {open ? <button type="button" className="btn-link" onClick={open}>{label}</button> : label}
                  <div className="cell-muted">{resolveAuditActor(ev)}</div>
                </div>
                <span className="cell-muted num">
                  {invoiceDate ? formatShortDate(time.slice(0, 10), true) : formatLocalTimestamp(time)}
                </span>
              </div>
            );
          })}
        </section>
      )}
    </>
  );
}
