import { postalLines } from "../../../lib/postalAddress";
import { formatSalesAmount, guestSaleTotals, recordView, salesKind, type GuestSalesRecord } from "./guestSalesRecord";

export function GuestSalesList({ records, onOpen }: {
  records: GuestSalesRecord[];
  onOpen: (record: GuestSalesRecord) => void;
}) {
  return <ul className="gs-saved-list">
    {records.map(record => {
      const fields = record.draft;
      const address = postalLines(fields.address).join(", ");
      return <li key={record.id + "/" + record.revisions.length}>
        <button type="button" className="gs-saved-row" onClick={() => onOpen(record)}>
          <span><strong>{fields.customer.trim() || "Untitled customer"}</strong>{address && <small>{address}</small>}</span>
          <span>{fields.job.trim() || `Untitled ${salesKind(record.kind).noun}`}</span>
          <span className="gs-saved-state">{recordView(record) === "edit" ? "Draft" : formatSalesAmount(guestSaleTotals(fields).total)}</span>
        </button>
      </li>;
    })}
  </ul>;
}
