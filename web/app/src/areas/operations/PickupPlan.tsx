import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import type { CustomerRecord, SalesOrderRecord } from "../../types/domain";
import { pickupHold } from "./counterCheckout";
import { pickupDate } from "./pickupTag";

type Contact = { tenant: string; order: SalesOrderRecord; customer?: CustomerRecord };

export function usePickupContact({ tenant, order, customer }: Contact) {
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
  return customer ?? lookup.data;
}

export function PickupDateField({ value, onChange, min }: {
  value: string; onChange: (value: string) => void; min: string;
}) {
  return <label className="field">Pickup date
    <input className="input" required type="date" min={min} value={value} onChange={e => onChange(e.target.value)} />
  </label>;
}

export function StaffNoteField({ value, onChange }: { value: string; onChange: (value: string) => void }) {
  return <label className="field pickup-private">Staff note (optional)
    <textarea className="input" rows={2} maxLength={240} value={value} onChange={e => onChange(e.target.value)} />
  </label>;
}

export function StaffNote({ note }: { note?: string }) {
  return note ? <div className="pickup-note"><div className="cell-muted">Staff note</div>{note}</div> : null;
}

export function PickupHandoff(props: Contact & { name: string }) {
  const contact = usePickupContact(props);
  return <>
    <div>
      <div className="stock-entry-row">
        <strong>{props.name}</strong>
        {contact?.phone && <a className="btn-link pickup-private" href={"tel:" + contact.phone}>{contact.phone}</a>}
      </div>
      <div className="cell-muted">Scheduled pickup · {pickupDate(props.order.requested_date)}</div>
    </div>
    <StaffNote note={pickupHold(props.order)?.staffNote} />
  </>;
}
