import React, { useEffect, useState } from "react";
import { CalendarClock, Clock, Send, Truck } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { formatStatusLabel } from "../../lib/enumLabels";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  PoExpediteNoteRecord,
  PurchaseOrderRecord,
  StatusTone,
} from "../../types/domain";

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
  if (daysDiff <= 0) {
    return {
      label: daysDiff === 0 ? "On Time" : `${Math.abs(daysDiff)}d Early`,
      badgeClass: "badge-green",
      tone: "green",
      daysDiff,
    };
  }
  if (daysDiff <= 3) {
    return {
      label: `+${daysDiff}d Late`,
      badgeClass: "badge-amber",
      tone: "amber",
      daysDiff,
    };
  }
  return {
    label: `+${daysDiff}d Late`,
    badgeClass: "badge-red",
    tone: "red",
    daysDiff,
  };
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
    const firstLine = (po.lines ?? [])[0];
    const initRequired = po.required_date || firstLine?.required_date || po.expected_date || "";
    const initConfirmed = po.vendor_confirmed_date || firstLine?.vendor_confirmed_date || "";
    const rawAck = (po.vendor_ack_status ?? "unconfirmed").toLowerCase();
    const validAck: VendorAckStatus =
      rawAck === "confirmed" ||
      rawAck === "expedited" ||
      rawAck === "expedite_requested" ||
      rawAck === "in_transit" ||
      rawAck === "at_risk"
        ? rawAck
        : "unconfirmed";

    setRequiredDate(initRequired);
    setConfirmedDate(initConfirmed);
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
          title: `Updated delivery tracking for ${po.id}`,
          detail:
            ackStatus === "expedite_requested"
              ? `Expedite request logged (${ackMeta.label}) — awaiting vendor confirmation.`
              : submittedConfirmedDate
                ? `Vendor confirmed ${submittedConfirmedDate} (${ackMeta.label}).`
                : `Status marked ${ackMeta.label}.`,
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
        pushToast({
          tone: "ok",
          title: `Updated delivery tracking for ${po.id}`,
          detail: `Preview expedite log recorded (${ackMeta.label}).`,
        });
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
      title={po ? `Expedite & Delivery Tracking · ${po.id}` : "Expedite & Delivery Tracking"}
      subtitle={po ? `${vendorName} · Track vendor confirmation, shipping, and expedite follow-ups.` : undefined}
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
            title={!canEditExpedite ? "Requires procurement or planning access" : undefined}
          >
            <Send size={13} />
            <span>{submitting ? "Saving…" : "Save Tracking & Log Note"}</span>
          </button>
        </div>
      }
    >
      {po && (
        <div style={{ display: "flex", flexDirection: "column", gap: 16 }}>
          {/* Required vs Vendor Confirmed Summary Strip */}
          <div className="kpi-grid">
            <div className="kpi-card">
              <span className="kpi-label">Required Date</span>
              <span className="kpi-value mono date-cell" style={{ fontSize: "var(--text-md)" }}>
                {requiredDate || "Not set"}
              </span>
              <span className="kpi-sub">MRP / Shop need date</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Vendor Confirmed</span>
              <span className="kpi-value mono date-cell" style={{ fontSize: "var(--text-md)" }}>
                {effectiveConfirmedDate || "Pending"}
              </span>
              <span className="kpi-sub">
                <span className={`badge ${liveDelta.badgeClass}`} data-testid="po-expedite-delta-badge">
                  {liveDelta.label}
                </span>
              </span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Vendor Ack Status</span>
              <div style={{ marginTop: 4 }}>
                <span className={`badge ${ackMeta.badgeClass}`}>{ackMeta.label}</span>
              </div>
              <span className="kpi-sub mono">
                {carrier || trackingNumber ? `${carrier || "Carrier"} ${trackingNumber || ""}`.trim() : "No shipment yet"}
              </span>
            </div>
          </div>

          <form
            id="po-expedite-form"
            onSubmit={(e) => void handleSubmit(e)}
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
          >
            <div className="form-grid">
              <div className="field">
                <label htmlFor="po-exp-req-date">Required Date</label>
                <input
                  id="po-exp-req-date"
                  type="date"
                  className="input mono"
                  data-testid="po-expedite-required-date"
                  value={requiredDate}
                  onChange={(e) => setRequiredDate(e.target.value)}
                />
              </div>
              <div className="field">
                <label htmlFor="po-exp-conf-date">Vendor Confirmed Date</label>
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
                {!canSetConfirmedDate && (
                  <span
                    data-testid="po-expedite-confirmed-date-hint"
                    style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}
                  >
                    Available once supplier confirms or ships
                  </span>
                )}
              </div>
              <div className="field">
                <label htmlFor="po-exp-ack">Vendor Ack Status</label>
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
              <div className="field" style={{ gridColumn: "1 / -1" }}>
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
              <div className="field" style={{ gridColumn: "1 / -1" }}>
                <label htmlFor="po-exp-note">Expedite / Follow-Up Note</label>
                <textarea
                  id="po-exp-note"
                  className="textarea"
                  data-testid="po-expedite-note"
                  rows={3}
                  placeholder="e.g. Spoke with sales rep — material ships via 2-day air Friday morning."
                  value={note}
                  onChange={(e) => setNote(e.target.value)}
                />
              </div>
            </div>
          </form>

          {/* Live Expedite History Timeline */}
          <div className="card" data-testid="po-expedite-history">
            <div className="card-header">
              <h3 className="card-title">
                <Clock size={14} />
                <span>Expedite &amp; Delivery History</span>
              </h3>
              <span className="badge badge-neutral mono">{historyNotes.length} update(s)</span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
              {historyNotes.length === 0 ? (
                <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
                  No expedite updates logged yet. Record vendor confirmations, carrier details, or follow-up notes above.
                </div>
              ) : (
                historyNotes.map((entry) => {
                  const entryAck = entry.status ? formatVendorAckMeta(entry.status) : null;
                  const ts = entry.created_at ? entry.created_at.replace("T", " ").slice(0, 16) : "";
                  return (
                    <div
                      key={entry.id}
                      style={{
                        padding: "8px 10px",
                        borderRadius: "var(--radius-sm)",
                        border: "1px solid var(--border-hairline)",
                        background: "var(--bg-panel)",
                        display: "flex",
                        flexDirection: "column",
                        gap: 4,
                      }}
                    >
                      <div
                        style={{
                          display: "flex",
                          justifyContent: "space-between",
                          alignItems: "center",
                          gap: 8,
                          flexWrap: "wrap",
                        }}
                      >
                        <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                          <strong style={{ fontSize: "var(--text-xs)" }}>{entry.author || "Buyer"}</strong>
                          {entryAck && (
                            <span className={`badge ${entryAck.badgeClass}`} style={{ fontSize: 10 }}>
                              {entryAck.label}
                            </span>
                          )}
                          {entry.confirmed_date && (
                            <span className="badge badge-neutral mono" style={{ fontSize: 10 }}>
                              <CalendarClock size={10} />
                              <span>Confirmed {entry.confirmed_date}</span>
                            </span>
                          )}
                        </div>
                        <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          {ts}
                        </span>
                      </div>
                      <div style={{ fontSize: "var(--text-sm)", color: "var(--text-primary)" }}>{entry.note}</div>
                    </div>
                  );
                })
              )}
              {(po.carrier || po.tracking_number) && (
                <div
                  style={{
                    display: "inline-flex",
                    alignItems: "center",
                    gap: 6,
                    fontSize: "var(--text-xs)",
                    color: "var(--text-secondary)",
                    paddingTop: 4,
                    borderTop: "1px solid var(--border-hairline)",
                  }}
                >
                  <Truck size={12} />
                  <span>
                    Active shipment: <strong>{po.carrier || "Carrier"}</strong>{" "}
                    {po.tracking_number ? <span className="mono">#{po.tracking_number}</span> : null}
                  </span>
                </div>
              )}
            </div>
          </div>
        </div>
      )}
    </DrawerModal>
  );
}
