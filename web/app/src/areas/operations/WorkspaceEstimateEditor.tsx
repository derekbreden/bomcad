import { useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi, formatApiError } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { workspaceSalesRequest } from "../books/workspaceSalesCopy";
import { GuestSalesEditor } from "./guest/GuestSalesEditor";
import { downloadEditableSale } from "./guest/guestSalesCopy";
import { reviewGuestSale, salesFieldsEqual, type GuestSalesRecord } from "./guest/guestSalesRecord";
import "./guest/guestSales.css";

export function WorkspaceEstimateEditor({ tenant, company, customerId, customerName, validUntil, record, onClose }: {
  tenant: string;
  company: string;
  customerId: string;
  customerName: string;
  validUntil?: string;
  record: GuestSalesRecord;
  onClose: () => void;
}) {
  const [initial] = useState(() => ({ ...record.draft, customer: customerName, dueDate: validUntil ?? record.draft.dueDate }));
  const [draft, setDraft] = useState(initial);
  const [error, setError] = useState("");
  const [busy, setBusy] = useState(false);
  const saving = useRef(false);
  const submitted = useRef<GuestSalesRecord>(undefined);
  const client = useQueryClient();
  const editing = { ...record, draft };
  const save = async () => {
    if (saving.current) return;
    if (salesFieldsEqual(initial, draft)) {
      onClose();
      return;
    }
    saving.current = true;
    setError("");
    setBusy(true);
    try {
      const reviewed = submitted.current ?? reviewGuestSale(editing);
      if (reviewed.revisions.length > record.revisions.length) {
        submitted.current = reviewed;
        const { operation, payload } = workspaceSalesRequest(reviewed, company, { id: customerId });
        await bomcadApi.booksOp(tenant, operation, payload);
        await Promise.all(["books-estimates", "sales-quotes", "master-quotes"].map(
          key => client.invalidateQueries({ queryKey: [key, tenant] }),
        ));
      }
      onClose();
    } catch (problem) {
      setError(formatApiError(problem).message);
    } finally {
      saving.current = false;
      setBusy(false);
    }
  };
  return <DrawerModal open title="Revise estimate" subtitle={record.id} width="xl"
    onClose={() => { if (!saving.current) onClose(); }}>
    <div className="guest-sales">
      {error && <p className="gs-issue" role="alert">{error}</p>}
      <GuestSalesEditor record={editing} submitLabel="Save revision" busy={busy} onReview={() => void save()}
        onChange={fields => {
          submitted.current = undefined;
          setError("");
          setDraft(fields);
        }}
        onDownload={() => downloadEditableSale(editing)} />
    </div>
  </DrawerModal>;
}
