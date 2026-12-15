import React, { useEffect, useState } from "react";
import { Save, Truck } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { formatStatusLabel } from "../../lib/enumLabels";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  PoExpediteNoteRecord,
  PurchaseOrderRecord,
  StatusTone,
} from "../../types/domain";
import { formatShortDate } from "../../lib/format";

export type VendorAckStatus =
  | "unconfirmed"
  | "expedite_requested"
  | "confirmed"
  | "expedited"
  | "in_transit"
  | "at_risk";

export const VENDOR_ACK_OPTIONS: Array<{ value: VendorAckStatus; label: string }> = [
  { value: "unconfirmed", label: formatStatusLabel("unconfirmed") },
  { value: "expedite_requested", label: formatStatusLabel("expedite_requested") },
  { value: "confirmed", label: formatStatusLabel("confirmed") },
  { value: "expedited", label: formatStatusLabel("expedited") },
  { value: "in_transit", label: formatStatusLabel("in_transit") },
  { value: "at_risk", label: formatStatusLabel("at_risk") },
];

function allowsVendorConfirmedDate(status: VendorAckStatus): boolean {
  return status === "confirmed" || status === "expedited" || status === "in_transit";
}

export function formatVendorAckMeta(status?: string): {
  label: string;
  badgeClass: string;
  tone: StatusTone;
} {
  const key = (status ?? "unconfirmed").toLowerCase();
  const label = formatStatusLabel(key);
  switch (key) {
    case "confirmed":
      return { label, badgeClass: "badge-green", tone: "green" };
    case "expedited":
      return { label, badgeClass: "badge-blue", tone: "blue" };
    case "expedite_requested":
      return { label, badgeClass: "badge-amber", tone: "amber" };
    case "in_transit":
      return { label, badgeClass: "badge-teal", tone: "teal" };
    case "at_risk":
      return { label, badgeClass: "badge-red", tone: "red" };
    default:
      return { label: formatStatusLabel("unconfirmed"), badgeClass: "badge-amber", tone: "amber" };
  }
}

export function poDelivery(po: PurchaseOrderRecord) {
  const open = (po.lines ?? []).filter((line) => Number(line.qty_ordered) > Number(line.qty_received ?? 0));
  const lines = open.length ? open : po.lines ?? [];
  const requiredDate = po.required_date || lines.find((line) => line.required_date)?.required_date || po.expected_date;
  const confirmedDate = po.vendor_confirmed_date || lines.find((line) => line.vendor_confirmed_date)?.vendor_confirmed_date;
  return {
    requiredDate,
    confirmedDate,
    delta: computePoDeliveryDelta(requiredDate, confirmedDate, po.vendor_ack_status),
  };
}

export function computePoDeliveryDelta(
  requiredDate?: string,
  confirmedDate?: string,
  ackStatus?: string,
): {
  label: string;
  badgeClass: string;
  tone: StatusTone;
  daysDiff: number | null;
} {
  const ack = (ackStatus ?? "").toLowerCase();
  if (ack === "at_risk") {
    return { label: formatStatusLabel("at_risk"), badgeClass: "badge-red", tone: "red", daysDiff: null };
  }
  if (ack === "expedite_requested" && !confirmedDate) {
    return {
      label: formatStatusLabel("expedite_requested"),
      badgeClass: "badge-amber",
      tone: "amber",
      daysDiff: null,
    };
  }
  if (!requiredDate || !confirmedDate) {
    if (ack === "in_transit") {
      return { label: formatStatusLabel("in_transit"), badgeClass: "badge-teal", tone: "teal", daysDiff: null };
    }
    if (ack === "expedited") {
      return { label: formatStatusLabel("expedited"), badgeClass: "badge-blue", tone: "blue", daysDiff: null };
    }
    if (ack === "confirmed") {
      return { label: formatStatusLabel("confirmed"), badgeClass: "badge-green", tone: "green", daysDiff: 0 };
    }
    return { label: "Awaiting confirmation", badgeClass: "badge-amber", tone: "amber", daysDiff: null };
  }

  const reqMs = Date.parse(`${requiredDate}T00:00:00Z`);
  const confMs = Date.parse(`${confirmedDate}T00:00:00Z`);
  if (!Number.isFinite(reqMs) || !Number.isFinite(confMs)) {
    return { label: "Scheduled", badgeClass: "badge-neutral", tone: "neutral", daysDiff: null };
  }

  const daysDiff = Math.round((confMs - reqMs) / 86_400_000);
  const days = Math.abs(daysDiff);
  const label = days === 0
    ? "On time"
    : `${days} ${days === 1 ? "day" : "days"} ${daysDiff < 0 ? "early" : "late"}`;
  if (daysDiff <= 0) return { label, badgeClass: "badge-green", tone: "green", daysDiff };
  if (daysDiff <= 3) return { label, badgeClass: "badge-amber", tone: "amber", daysDiff };
  return { label, badgeClass: "badge-red", tone: "red", daysDiff };
}

export interface PoExpediteDrawerProps {
  po: PurchaseOrderRecord | null;
  vendorName: string;
  activeTenant: string;
  activeCompany: string;
  isLiveServerConnected: boolean;
  authorName: string;
  onClose: () => void;
  onUpdated: (updated: PurchaseOrderRecord) => void;
  onInvalidate: () => Promise<void>;
  pushToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  reportApiError: (actionLabel: string, err: unknown) => void;
}

export function PoExpediteDrawer({
  po,
  vendorName,
  activeTenant,
  activeCompany,
  isLiveServerConnected,
  authorName,
  onClose,
  onUpdated,
  onInvalidate,
  pushToast,
  reportApiError,
}: PoExpediteDrawerProps) {
  const caps = useCapabilities();
  const canEditExpedite =
    !isLiveServerConnected ||
    caps.can_manage_procurement ||
    caps.can_approve_po ||
    caps.can_edit_planning_params;
  const [requiredDate, setRequiredDate] = useState("");
  const [confirmedDate, setConfirmedDate] = useState("");
  const [ackStatus, setAckStatus] = useState<VendorAckStatus>("unconfirmed");
  const [carrier, setCarrier] = useState("");
  const [trackingNumber, setTrackingNumber] = useState("");
  const [note, setNote] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!po) return;
    const delivery = poDelivery(po);
    const rawAck = (po.vendor_ack_status ?? "unconfirmed").toLowerCase();
    const validAck: VendorAckStatus =
      rawAck === "confirmed" ||
      rawAck === "expedited" ||
      rawAck === "expedite_requested" ||
      rawAck === "in_transit" ||
      rawAck === "at_risk"
        ? rawAck
        : "unconfirmed";

    setRequiredDate(delivery.requiredDate ?? "");
    setConfirmedDate(delivery.confirmedDate ?? "");
    setAckStatus(validAck);
    setCarrier(po.carrier ?? "");
    setTrackingNumber(po.tracking_number ?? "");
    setNote("");
  }, [po]);

  const canSetConfirmedDate = allowsVendorConfirmedDate(ackStatus);
  const effectiveConfirmedDate = canSetConfirmedDate ? confirmedDate.trim() || undefined : undefined;
  const liveDelta = computePoDeliveryDelta(requiredDate || undefined, effectiveConfirmedDate, ackStatus);
  const ackMeta = formatVendorAckMeta(ackStatus);
  const historyNotes: PoExpediteNoteRecord[] = [...(po?.expedite_notes ?? [])].reverse();

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!po) return;
    setSubmitting(true);
    try {
      const trimmedConfirmedDate = confirmedDate.trim();
      const submittedConfirmedDate =
        canSetConfirmedDate && trimmedConfirmedDate ? trimmedConfirmedDate : undefined;

      if (isLiveServerConnected) {
        const res = await bomcadApi.expeditePurchaseOrder(activeTenant, po.id, {
          company: activeCompany,
          required_date: requiredDate.trim() || undefined,
          ...(submittedConfirmedDate ? { vendor_confirmed_date: submittedConfirmedDate } : {}),
          vendor_ack_status: ackStatus,
          carrier: carrier.trim(),
          tracking_number: trackingNumber.trim(),
          note: note.trim() || undefined,
        });
        await onInvalidate();
        if (res.record) {
          onUpdated(res.record);
        }
        setNote("");
        pushToast({
          tone: "ok",
          title: `Saved ${po.id}`,
          detail:
            ackStatus === "expedite_requested"
              ? `Expedite recorded${requiredDate ? ` for ${formatShortDate(requiredDate, true)}` : ""}. Supplier confirmation pending.`
              : submittedConfirmedDate
                ? `Supplier promised ${formatShortDate(submittedConfirmedDate, true)}.`
                : undefined,
        });
      } else {
        const createdNote: PoExpediteNoteRecord = {
          id: `EXP-${po.id}-${String((po.expedite_notes?.length ?? 0) + 1).padStart(3, "0")}`,
          created_at: new Date().toISOString(),
          author: authorName || "Buyer",
          note:
            note.trim() ||
            `Status: ${ackMeta.label}${submittedConfirmedDate ? ` · Confirmed ${submittedConfirmedDate}` : ""}`,
          confirmed_date: submittedConfirmedDate,
          status: ackStatus,
        };
        const updatedPo: PurchaseOrderRecord = {
          ...po,
          required_date: requiredDate.trim() || po.required_date,
          vendor_confirmed_date: submittedConfirmedDate,
          expected_date: submittedConfirmedDate || po.expected_date,
          vendor_ack_status: ackStatus,
          carrier: carrier.trim() || undefined,
          tracking_number: trackingNumber.trim() || undefined,
          expedite_notes: [...(po.expedite_notes ?? []), createdNote],
          lines: (po.lines ?? []).map((l) => ({
            ...l,
            required_date: requiredDate.trim() || l.required_date,
            vendor_confirmed_date: submittedConfirmedDate,
            vendor_promise_date: submittedConfirmedDate || l.vendor_promise_date,
          })),
        };
        onUpdated(updatedPo);
        setNote("");
        pushToast({ tone: "ok", title: `Saved ${po.id}` });
      }
    } catch (err) {
      reportApiError(`Expedite ${po.id}`, err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={Boolean(po)}
      onClose={onClose}
      title={po ? `Expedite ${po.id}` : "Expedite"}
      subtitle={po ? vendorName : undefined}
      variant="drawer"
      width="lg"
      testId="po-expedite-drawer"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Close
          </button>
          <button
            type="submit"
            form="po-expedite-form"
            className="btn btn-primary"
            data-testid="po-expedite-submit-btn"
            disabled={submitting || !canEditExpedite}
            title={!canEditExpedite ? "Only buyers and planners can change this." : undefined}
          >
            <Save size={13} />
            <span>
              {submitting ? "Saving…" : ackStatus === "expedite_requested" && requiredDate
                ? `Record request for ${formatShortDate(requiredDate)}`
                : "Save"}
            </span>
          </button>
        </div>
      }
    >
      {po && (
        <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          <form
            id="po-expedite-form"
            onSubmit={(e) => void handleSubmit(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="po-exp-req-date">
                  {ackStatus === "expedite_requested" ? "Requested delivery on PO" : "Needed by"}
                </label>
                <input
                  id="po-exp-req-date"
                  type="date"
                  className="input mono"
                  data-testid="po-expedite-required-date"
                  required={ackStatus === "expedite_requested"}
                  value={requiredDate}
                  onChange={(e) => setRequiredDate(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="po-exp-conf-date">Supplier promised</label>
                <input
                  id="po-exp-conf-date"
                  type="date"
                  className="input mono"
                  data-testid="po-expedite-confirmed-date"
                  value={canSetConfirmedDate ? confirmedDate : ""}
                  disabled={!canSetConfirmedDate}
                  title={
                    !canSetConfirmedDate
                      ? "Available once supplier confirms or ships"
                      : undefined
                  }
                  onChange={(e) => {
                    if (canSetConfirmedDate) setConfirmedDate(e.target.value);
                  }}
                />
                {liveDelta.daysDiff !== null && (
                  <span
                    data-testid="po-expedite-delta-badge"
                    style={{
                      fontSize: "var(--text-xs)",
                      color: liveDelta.tone === "red" ? "var(--err-ink)" : liveDelta.tone === "amber" ? "var(--warn-ink)" : "var(--ok-ink)",
                    }}
                  >
                    {liveDelta.label}
                  </span>
                )}
              </div>
              <div className="field">
                <label htmlFor="po-exp-ack">Delivery status</label>
                <select
                  id="po-exp-ack"
                  className="select"
                  data-testid="po-expedite-ack-status"
                  value={ackStatus}
                  onChange={(e) => setAckStatus(e.target.value as VendorAckStatus)}
                >
                  {VENDOR_ACK_OPTIONS.map((opt) => (
                    <option key={opt.value} value={opt.value}>
                      {opt.label}
                    </option>
                  ))}
                </select>
              </div>
            </div>
            <div className="form-grid">
              <div className="field">
                <label htmlFor="po-exp-carrier">Carrier</label>
                <input
                  id="po-exp-carrier"
                  className="input"
                  data-testid="po-expedite-carrier"
                  placeholder="e.g. UPS Freight, FedEx, DHL"
                  value={carrier}
                  onChange={(e) => setCarrier(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="po-exp-tracking">Tracking Number</label>
                <input
                  id="po-exp-tracking"
                  className="input mono"
                  data-testid="po-expedite-tracking"
                  placeholder="e.g. 1Z999AA10123456784"
                  value={trackingNumber}
                  onChange={(e) => setTrackingNumber(e.target.value)}
                />
              </div>
            </div>
            <div className="form-grid">
              <div className="field" style={{ gridColumn: "1 / -1" }}>
                <label htmlFor="po-exp-note">Internal note</label>
                <textarea
                  id="po-exp-note"
                  className="textarea"
                  data-testid="po-expedite-note"
                  rows={3}
                  placeholder="Who did you speak with? When will you follow up?"
                  value={note}
                  onChange={(e) => setNote(e.target.value)}
                />
              </div>
            </div>
          </form>

          {(historyNotes.length > 0 || po.carrier || po.tracking_number) && (
            <section data-testid="po-expedite-history">
              <h3 className="card-title" style={{ marginBottom: 6 }}>
                History
              </h3>
              {(po.carrier || po.tracking_number) && (
                <div className="cell-muted" style={{ fontSize: "var(--text-xs)", paddingBottom: 6 }}>
                  <Truck size={12} style={{ verticalAlign: "-2px", marginRight: 4 }} />
                  Shipping with {po.carrier || "a carrier"}
                  {po.tracking_number ? <span className="mono">, tracking {po.tracking_number}</span> : null}
                </div>
              )}
              {historyNotes.map((entry) => {
                const entryAck = entry.status ? formatVendorAckMeta(entry.status) : null;
                return (
                  <div key={entry.id} className="capa-action-row" style={{ alignItems: "flex-start" }}>
                    <div style={{ minWidth: 0 }}>
                      <div>{entry.note}</div>
                      <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        {[
                          entry.author || "Buyer",
                          entryAck?.label,
                          entry.confirmed_date ? `promised ${formatShortDate(entry.confirmed_date)}` : "",
                        ]
                          .filter(Boolean)
                          .join(" · ")}
                      </div>
                    </div>
                    <span className="cell-muted num" style={{ fontSize: "var(--text-xs)", whiteSpace: "nowrap" }}>
                      {entry.created_at ? formatShortDate(entry.created_at.slice(0, 10)) : ""}
                    </span>
                  </div>
                );
              })}
            </section>
          )}
        </div>
      )}
    </DrawerModal>
  );
}
