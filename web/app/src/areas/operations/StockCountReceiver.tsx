import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { ReceiveFrame, type ReceiverProps } from "../../receive/frame";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type { ItemRecord } from "../../types/domain";
import { newContactId, useMasterContacts } from "../books/components/ContactsBookPanel";
import { useCompanyPlant } from "./companyPlant";
import { holdFor, stockArrival } from "./stockArrival";
import type { StockFields } from "./stockCounts";

/**
 * Brings a person's own stock into their company: new items open with their counts on the same
 * shelves, the customers they hold stock for join the company's customers or match the ones it
 * has, and each hold becomes an order. Inventory then opens on them.
 */
export function StockCountReceiver({ work, tenant, company, finish }: ReceiverProps<StockFields>) {
  const { navigate } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const contacts = useMasterContacts("customers", true, company.code);
  const items = useQuery({
    queryKey: ["receive-stock-items", tenant, company.code],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(tenant, "items", { company: company.code, limit: 500 }),
    retry: false,
  });
  const { plant, pending } = useCompanyPlant(tenant, company.code);
  const arrival = useMemo(() => contacts.data && items.data ? stockArrival(work.draft, {
    items: items.data.items.flatMap(row => [row.id, row.data.sku]), customers: contacts.data,
  }) : undefined, [contacts.data, items.data, work.draft]);
  const fresh = arrival ? arrival.opening.length + arrival.empty.length : 0;
  const names = new Map(work.draft.customers.map(({ data }) => [data.id, data.name]));

  async function bringIn() {
    if (busy || !arrival || !contacts.data) return;
    setBusy(true);
    setError("");
    try {
      if (arrival.opening.length) {
        await bomcadApi.postOpeningStock(tenant, { company: company.code, plant, posting_date: todayIsoDate(), rows: arrival.opening });
      }
      for (const item of arrival.empty) {
        await bomcadApi.createMaster(tenant, "items", { ...item, company: company.code });
      }
      for (const move of arrival.moves) {
        await bomcadApi.postStockMovement(tenant, {
          movement_type: "311", company: company.code, plant, storage_location: move.from, dest_storage_location: move.to,
          part_id: move.part, qty: move.qty, unit: move.unit, posting_date: todayIsoDate(), reference: work.id,
        });
      }
      const ids = new Map<string, string>();
      const taken = contacts.data.map(contact => contact.id);
      for (const { customer, match } of arrival.customers) {
        if (match) {
          ids.set(customer.id, match.id);
          continue;
        }
        const id = newContactId("customers", customer.name, taken);
        taken.push(id);
        ids.set(customer.id, id);
        await bomcadApi.createMaster(tenant, "customers", { ...customer, id, code: id, company: company.code });
      }
      for (const hold of arrival.holds) await bomcadApi.holdSalesOrder(tenant, holdFor(hold, company.code, plant, ids));
      await Promise.all(["master", "ledger-stock", "ops-multi-plant-stock", "master-contacts", "master-sales-orders"]
        .map(key => client.invalidateQueries({ queryKey: [key, tenant] })));
      emitNavHints({ "bomcad.inventory.tab": "shelf" });
      navigate("ops.inventory");
      finish();
    } catch (err) {
      setError(formatApiError(err).message);
      setBusy(false);
      void Promise.all([items.refetch(), contacts.refetch()]);
    }
  }

  const canBring = caps.can_post_stock && !caps.is_agent;
  const loading = contacts.isPending || items.isPending || pending;
  return <ReceiveFrame busy={busy} actions={arrival && canBring &&
    <button type="button" className="btn btn-primary" disabled={busy} onClick={() => void bringIn()}>
      {busy ? "Saving…" : fresh ? "Add " + countOf(fresh, "part") : "Open Inventory"}
    </button>}>
    <section className="receive-summary" aria-label="Stock count">
      <h3>{countOf(work.draft.items.length, "part")}</h3>
      {arrival && <p className="cell-muted">{arrival.existing.length} already in {company.name} · {fresh} new</p>}
    </section>
    {loading ? <p role="status">Checking the parts and customers in {company.name}…</p>
      : !arrival ? <p role="alert">Couldn’t check the parts and customers in {company.name}.</p>
      : <>
        <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead><tr><th>Part</th><th>Shelf</th><th className="num">On hand</th><th>In {company.name}</th></tr></thead>
            <tbody>{work.draft.items.map(({ data: item }) => {
              const row = arrival.opening.find(opening => opening.part_id === item.id);
              const moved = arrival.moves.filter(move => move.part === item.id).map(move => move.to);
              return <tr key={item.id}>
                <td data-label="Part">{item.name}<small className="cell-muted"> · {item.sku}</small></td>
                <td data-label="Shelf">{row ? [row.storage_location, ...moved].join(", ") : "—"}</td>
                <td data-label="On hand" className="num">{row ? row.qty + " " + row.unit : "0 " + item.base_unit}</td>
                <td data-label={"In " + company.name}>{arrival.existing.includes(item) ? "Already there" : "New"}</td>
              </tr>;
            })}</tbody>
          </table>
        </div>
        {arrival.holds.length > 0 && <div className="table-wrap">
          <table className="data-table stack-on-phone">
            <thead><tr><th>Held for</th><th>Part</th><th>Pickup</th></tr></thead>
            <tbody>{arrival.holds.map(hold => <tr key={hold.id}>
              <td data-label="Held for">{names.get(hold.customer_id) ?? hold.customer_id}</td>
              <td data-label="Part">{hold.lines.map(line => line.qty_ordered + " × " + line.description).join(", ")}</td>
              <td data-label="Pickup">{hold.requested_date ? formatShortDate(hold.requested_date, true) : "—"}</td>
            </tr>)}</tbody>
          </table>
        </div>}
      </>}
    {!canBring && <p role="alert">Ask someone who can count stock in {company.name} to bring this in.</p>}
    {error && <p role="alert">{error}</p>}
  </ReceiveFrame>;
}
