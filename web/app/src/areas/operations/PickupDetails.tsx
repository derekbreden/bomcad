import { useQuery } from "@tanstack/react-query";
import type { ReactNode } from "react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate } from "../../lib/format";
import type { CustomerRecord, SalesOrderRecord } from "../../types/domain";
import type { PickupCheckout } from "./counterCheckout";
import { pickupSummary, type PickupReceipts } from "./orderAmounts";
import { useOpenInvoice } from "./InvoiceBalance";
import { useAppState } from "../../state/AppStateContext";
import { printPickupTag } from "./pickupTag";
import "./StockEntry.css";

interface Props {
  tenant: string;
  order: SalesOrderRecord;
  name: string;
  customer?: CustomerRecord;
  receipt?: PickupReceipts[string];
  exempt?: boolean;
  children?: ReactNode;
  offer?: PickupCheckout;
  pending: boolean;
  busy: boolean;
  blockers: string[];
  onClose: () => void;
  onCollect: (checkout: PickupCheckout) => void;
  onRelease?: () => void;
  onShelf: () => void;
}

export function PickupDetails({ tenant, order, name, customer, offer, pending, busy, blockers, receipt, exempt, children,
  onClose, onCollect, onRelease, onShelf }: Props) {
  const { pushToast } = useAppState();
  const openInvoice = useOpenInvoice();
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
  const taxExempt = offer?.taxExempt ?? exempt ?? contact?.tax_exempt;
  const hold = pickupSummary(order, taxExempt, receipt);
  if (!hold) return null;
  const collecting = hold.state === "Held";
  const money = (value: string) => formatMoney(value, order.currency);
  const when = collecting ? "Pickup " : "Scheduled pickup ";
  return <DrawerModal open title={name} subtitle={when + formatShortDate(order.requested_date, true) + " · " + order.id}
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
      {hold.staffNote && <div className="pickup-note"><div className="cell-muted">Staff note</div>{hold.staffNote}</div>}
      {hold.amount && <>
        <div className="stock-entry-row">
          <span>{line.qty_ordered} {line.unit} × {money(line.unit_price)}</span>
          {hold.subtotal && <strong className="money">{money(hold.subtotal)}</strong>}
        </div>
        {hold.tax !== undefined && <div className="stock-entry-row">
          <span>{!collecting ? "Sales tax" : taxExempt ? "Tax exempt" : "Sales tax (" + hold.rate + "%)"}</span>
          <strong className="money">{money(hold.tax)}</strong>
        </div>}
        <div className="stock-entry-summary">
          <span>{hold.label}</span>
          <strong className="money">{money(hold.amount)}</strong>
        </div>
      </>}
      {!collecting && !pending ? <>
        <span className="status-signal neutral"><span className="dot" />{hold.state}
          {receipt && " · " + formatShortDate(receipt.date, true)}</span>
        {receipt && <button type="button" className="btn" onClick={() => openInvoice({
          reference: receipt.invoice_id, date: receipt.date,
        })}>View receipt {receipt.invoice_id}</button>}
      </> : offer ? <>
        {!pending && <span className="status-signal ok"><span className="dot" />Ready for pickup</span>}
        <button type="button" className="btn btn-primary" data-testid="sales-order-pickup"
          disabled={busy} onClick={() => onCollect(offer)}>
          {pending ? "Check pickup payment" : "Collect payment at pickup"}
        </button>
      </> : busy ? <span role="status">Checking availability…</span> :
        <div role="status">{blockers.join(" ") || "Pickup payment is unavailable. Check the order and stock."}</div>}
      {collecting && !pending && <button type="button" className="btn" disabled={busy} onClick={() => {
        if (!printPickupTag(order, contact?.name || name)) pushToast({
          tone: "warn", title: "Couldn’t open the tag", detail: "Allow pop-ups and try again.",
        });
      }}>Print pickup tag</button>}
      <div className="stock-entry-row">
        <button type="button" className="btn" data-testid="so-view-stock" onClick={onShelf}>View on shelf</button>
        {onRelease && collecting && !pending && <button type="button" className="btn btn-ghost" disabled={busy}
          onClick={onRelease}>Release hold</button>}
      </div>
      {children}
    </div>
  </DrawerModal>;
}
