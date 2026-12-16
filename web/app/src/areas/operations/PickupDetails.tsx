import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate } from "../../lib/format";
import type { CustomerRecord, SalesOrderRecord } from "../../types/domain";
import { saleTotals } from "../books/receiptAmounts";
import { pickupHold, type PickupCheckout } from "./counterCheckout";
import { useAppState } from "../../state/AppStateContext";
import { printPickupTag } from "./pickupTag";
import "./StockEntry.css";

interface Props {
  tenant: string;
  order: SalesOrderRecord;
  name: string;
  customer?: CustomerRecord;
  offer?: PickupCheckout;
  pending: boolean;
  busy: boolean;
  blockers: string[];
  onClose: () => void;
  onCollect: (checkout: PickupCheckout) => void;
  onRelease?: () => void;
  onShelf: () => void;
}

export function PickupDetails({ tenant, order, name, customer, offer, pending, busy, blockers,
  onClose, onCollect, onRelease, onShelf }: Props) {
  const { pushToast } = useAppState();
  const line = order.lines[0];
  const lookup = useQuery({
    queryKey: ["pickup-customer", tenant, order.company, order.customer_id],
    enabled: !inBrowserSample && !customer,
    queryFn: async () => {
      const { items } = await bomcadApi.listMaster<CustomerRecord>(tenant, "customers", {
        company: order.company, search: order.customer_id,
      });
      return items.find(row => row.id === order.customer_id && row.data.company === order.company)?.data ?? null;
    },
  });
  const contact = customer ?? lookup.data;
  const exempt = offer?.taxExempt ?? contact?.tax_exempt;
  const hold = pickupHold(order);
  const tax = exempt ? "0" : hold?.taxRate;
  const totals = saleTotals(line.qty_ordered, line.unit_price, tax ?? "0", order.currency);
  const money = (value: string) => formatMoney(value, order.currency);
  return <DrawerModal open title={name} subtitle={"Pickup " + formatShortDate(order.requested_date, true) + " · " + order.id}
    onClose={onClose} width="sm" testId="sales-order-detail-panel">
    <div className="stock-entry">
      {(contact?.phone || contact?.email) && <div className="stock-entry-row">
        {contact.phone && <a className="btn-link" href={"tel:" + contact.phone}>{contact.phone}</a>}
        {contact.email && <a className="btn-link" href={"mailto:" + contact.email}>{contact.email}</a>}
      </div>}
      <div>
        <strong>{line.description}</strong>
        <div className="cell-muted">{line.item_id}{offer?.item.shelves.length === 1 &&
          " · " + offer.item.shelves[0].storageLocation}</div>
      </div>
      {hold?.staffNote && <div className="pickup-note"><div className="cell-muted">Staff note</div>{hold.staffNote}</div>}
      {totals && <>
        <div className="stock-entry-row">
          <span>{line.qty_ordered} {line.unit} × {money(line.unit_price)}</span>
          <strong className="money">{money(totals.subtotal)}</strong>
        </div>
        {tax !== undefined && <div className="stock-entry-row">
          <span>{exempt ? "Tax exempt" : "Sales tax (" + tax + "%)"}</span>
          <strong className="money">{money(totals.tax)}</strong>
        </div>}
        <div className="stock-entry-summary">
          <span>{tax === undefined ? "Before tax" : "Due at pickup"}</span>
          <strong className="money">{money(totals.paid)}</strong>
        </div>
      </>}
      {offer ? <>
        {!pending && <span className="status-signal ok"><span className="dot" />Ready for pickup</span>}
        <button type="button" className="btn btn-primary" data-testid="sales-order-pickup"
          disabled={busy} onClick={() => onCollect(offer)}>
          {pending ? "Check pickup payment" : "Collect payment at pickup"}
        </button>
      </> : busy ? <span role="status">Checking availability…</span> :
        <div role="status">{blockers.join(" ") || "Pickup payment is unavailable. Check the order and stock."}</div>}
      {!pending && <button type="button" className="btn" disabled={busy} onClick={() => {
        if (!printPickupTag(order, contact?.name || name)) pushToast({
          tone: "warn", title: "Couldn’t open the tag", detail: "Allow pop-ups and try again.",
        });
      }}>Print pickup tag</button>}
      <div className="stock-entry-row">
        <button type="button" className="btn" data-testid="so-view-stock" onClick={onShelf}>View on shelf</button>
        {onRelease && !pending && <button type="button" className="btn btn-ghost" disabled={busy}
          onClick={onRelease}>Release hold</button>}
      </div>
    </div>
  </DrawerModal>;
}
