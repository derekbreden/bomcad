import { useQueryClient } from "@tanstack/react-query";
import { useRef, useState, type ReactNode } from "react";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate, todayIsoDate } from "../../lib/format";
import type { CustomerRecord, SalesOrderRecord } from "../../types/domain";
import { refreshShipment, type PickupCheckout } from "./counterCheckout";
import { changeSampleHold } from "./SalesSampleOrders";
import { PickupDateField, StaffNote, StaffNoteField, usePickupContact } from "./PickupPlan";
import { pickupSummary, type PickupReceipts } from "./orderAmounts";
import { useOpenInvoice } from "./InvoiceBalance";
import { useAppState } from "../../state/AppStateContext";
import { yourStockLink } from "../../lib/yourStock";
import { pickupDate, printPickupTag } from "./pickupTag";
import "./StockEntry.css";

interface Props {
  tenant: string;
  order: SalesOrderRecord;
  version: number;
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

export function PickupDetails({ tenant, order, version, name, customer, offer, pending, busy, blockers, receipt, exempt, children,
  onClose, onCollect, onRelease, onShelf }: Props) {
  const { pushToast } = useAppState();
  const openInvoice = useOpenInvoice();
  const client = useQueryClient();
  const [edit, setEdit] = useState<{ version: number; day: string; note: string }>();
  const [saving, setSaving] = useState(false);
  const [error, setError] = useState("");
  const submitting = useRef(false);
  const contact = usePickupContact({ tenant, order, customer });
  const line = order.lines[0];
  const taxExempt = offer?.taxExempt ?? exempt ?? contact?.tax_exempt;
  const hold = pickupSummary(order, taxExempt, receipt);
  if (!hold) return null;
  const collecting = hold.state === "Held";
  const money = (value: string) => formatMoney(value, order.currency);
  const when = collecting ? "Pickup " + pickupDate(order.requested_date)
    : "Scheduled pickup " + formatShortDate(order.requested_date, true);
  const today = todayIsoDate();
  const editable = onRelease && !pending && order.status === "confirmed" && !Number(line.qty_shipped);
  const editing = editable && edit;
  const stale = edit && edit.version !== version;
  const ready = editing && !stale && !saving && !busy && editing.day &&
    (editing.day === order.requested_date || editing.day >= today) &&
    (editing.day !== order.requested_date || editing.note.trim() !== (hold.staffNote ?? ""));
  const save = async () => {
    if (!ready || !editing || submitting.current) return;
    submitting.current = true;
    setSaving(true);
    setError("");
    try {
      const change = { company: order.company, expected_version: editing.version,
        requested_date: editing.day, staff_note: editing.note.trim() };
      if (inBrowserSample) {
        changeSampleHold(client, tenant, order, change);
      } else {
        await bomcadApi.rescheduleSalesOrder(tenant, order.id, change);
        await refreshShipment(client, tenant);
      }
      setEdit(undefined);
    } catch (cause) {
      const failure = formatApiError(cause);
      setError(failure.message);
      if (failure.status === 409) await refreshShipment(client, tenant);
    } finally {
      submitting.current = false;
      setSaving(false);
    }
  };
  const close = () => {
    if (saving) return;
    if (editing) setEdit(undefined);
    else onClose();
  };
  return <DrawerModal open title={editing ? "Edit pickup" : name}
    subtitle={(editing ? name : when) + " · " + order.id}
    onClose={close} width="sm" testId="sales-order-detail-panel">
    <div className="stock-entry">
      {!editing && (contact?.phone || contact?.email) && <div className="stock-entry-row pickup-private">
        {contact.phone && <a className="btn-link" href={"tel:" + contact.phone}>{contact.phone}</a>}
        {contact.email && <a className="btn-link" href={"mailto:" + contact.email}>{contact.email}</a>}
      </div>}
      <div>
        <strong>{line.description}</strong>
        <div className="cell-muted">{line.item_id}{offer?.item.shelves.length === 1 &&
          " · " + offer.item.shelves[0].storageLocation}</div>
      </div>
      {editing ? <form className="stock-entry" onSubmit={e => { e.preventDefault(); void save(); }}>
        <fieldset disabled={saving || !!stale}>
          <div className="stock-entry-row">
            <span>{line.qty_ordered} {line.unit}</span>
            {hold.amount && <span>{hold.label} <strong>{money(hold.amount)}</strong></span>}
          </div>
          <PickupDateField value={editing.day} min={order.requested_date && order.requested_date < today ? order.requested_date : today}
            onChange={day => setEdit({ ...editing, day })} />
          {editing.day && <div className="cell-muted">{pickupDate(editing.day)}</div>}
          <StaffNoteField value={editing.note} onChange={note => setEdit({ ...editing, note })} />
        </fieldset>
        {stale && !saving ? <>
          <p role="alert">This pickup changed. Your edits haven’t been saved.</p>
          <button type="button" className="btn" onClick={close}>Review latest pickup</button>
        </> : <>
          {error && <p role="alert">{error}</p>}
          <div className="stock-entry-row">
            <button type="button" className="btn btn-ghost" disabled={saving} onClick={close}>Cancel</button>
            <button className="btn btn-primary" type="submit" disabled={!ready}>{saving ? "Saving…" : "Save pickup"}</button>
          </div>
        </>}
      </form> : <>
        <StaffNote note={hold.staffNote} />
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
        {collecting && !pending && <div className="stock-entry-row">
          {editable && <button type="button" className="btn" disabled={busy} onClick={() => {
            setError("");
            setEdit({ version, day: order.requested_date ?? todayIsoDate(), note: hold.staffNote ?? "" });
          }}>Edit pickup</button>}
          <button type="button" className="btn" disabled={busy} onClick={() => {
            if (!printPickupTag(order, contact?.name || name, yourStockLink({ order: order.id }))) pushToast({
              tone: "warn", title: "Couldn’t open the tag", detail: "Allow pop-ups and try again.",
            });
          }}>Print pickup tag</button>
        </div>}
        <div className="stock-entry-row">
          <button type="button" className="btn" data-testid="so-view-stock" onClick={onShelf}>View on shelf</button>
          {onRelease && collecting && !pending && <button type="button" className="btn btn-ghost" disabled={busy}
            onClick={onRelease}>Release hold</button>}
        </div>
        {children}
      </>}
    </div>
  </DrawerModal>;
}
