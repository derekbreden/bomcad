import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../../api/client";
import { RowActionMenu, type RowActionItem } from "../../../components/RowActionMenu";
import { formatMoney, formatShortDate, parseDecimal, triggerBlobDownload } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";
import type { CompanyRecord, PlantRecord, PurchaseOrderRecord, StatusTone } from "../../../types/domain";
import { PoExpediteDrawer, formatVendorAckMeta, poDelivery } from "../PoExpediteDrawer";
import { ReceivingAddress } from "../ReceivingAddress";
import { formatQty } from "../shelfAvailability";
import { CancelOrder } from "./CancelOrder";
import { EditOrderLines } from "./EditOrderLines";
import {
  changePreviewOrders,
  formatPoStatus,
  isOpenPoStatus,
  sumPoLines,
  useIssueOrder,
  usePurchaseOrders,
  usePurchasingRights,
} from "./purchaseOrders";
import { ReceiveDelivery } from "./ReceiveDelivery";
import { masterRecords, refreshSupply, useSuppliers } from "./supplyRecords";

const SIGNAL_BY_TONE: Partial<Record<StatusTone, string>> = {
  green: "ok",
  amber: "warn",
  orange: "warn",
  red: "err",
  blue: "run",
  teal: "run",
};

/** The company's purchase orders, each row with what can be done to it next. */
export function PurchaseOrderTable({
  selectedId,
  onSelect,
}: {
  selectedId?: string | null;
  onSelect?: (id: string) => void;
}) {
  const {
    activeTenant,
    activeCompany,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    inspect,
    pushToast,
    reportApiError,
  } = useAppState();
  const client = useQueryClient();
  const { orders, query } = usePurchaseOrders(true);
  const { supplierName } = useSuppliers(true);
  const { canApprovePo, canCreateDraftPo, canPostStock } = usePurchasingRights();
  const { issuing, issue } = useIssueOrder();
  const plantsQuery = useQuery({
    ...masterRecords<PlantRecord>(activeTenant, "plants"),
    enabled: liveAuthenticated,
    retry: false,
  });
  const companiesQuery = useQuery({
    ...masterRecords<CompanyRecord>(activeTenant, "companies"),
    enabled: liveAuthenticated,
    retry: false,
  });
  const [receiving, setReceiving] = useState<PurchaseOrderRecord | null>(null);
  const [expediting, setExpediting] = useState<PurchaseOrderRecord | null>(null);
  const [editing, setEditing] = useState<PurchaseOrderRecord | null>(null);
  const [cancelling, setCancelling] = useState<PurchaseOrderRecord | null>(null);
  const [addressFor, setAddressFor] = useState<PurchaseOrderRecord | null>(null);
  const [downloading, setDownloading] = useState<string | null>(null);

  const inspectOrder = (po: PurchaseOrderRecord) => {
    const lines = po.lines ?? [];
    const { requiredDate, confirmedDate, delta } = poDelivery(po);
    const ackMeta = po.vendor_ack_status ? formatVendorAckMeta(po.vendor_ack_status) : null;
    const statusMeta = formatPoStatus(po.status);
    const vendorName = supplierName(po.vendor_id);
    onSelect?.(po.id);
    inspect({
      id: po.id,
      kind: "Purchase Order",
      area: "operations",
      title: `${po.id} · ${vendorName}`,
      status: { label: statusMeta.label, tone: statusMeta.tone },
      deepLink: `bomcad://${activeTenant}/operations/purchasing/${po.id}`,
      sections: [
        {
          title: "Delivery",
          items: [
            { label: "Supplier", value: vendorName },
            ...(po.is_subcontract ? [{ label: "Type", value: "Subcontract" }] : []),
            { label: "Ordered", value: po.order_date, mono: true },
            { label: "Needed by", value: requiredDate || "—", mono: true },
            ...(!confirmedDate && po.expected_date && po.expected_date !== requiredDate
              ? [{ label: "Expected delivery", value: po.expected_date, mono: true }] : []),
            { label: "Supplier promised", value: confirmedDate || "Not yet", mono: true },
            { label: "Standing", value: delta.label, tone: delta.tone },
            ...(ackMeta ? [{ label: "Supplier reply", value: ackMeta.label, tone: ackMeta.tone }] : []),
            ...(po.carrier || po.tracking_number
              ? [{ label: "Shipment", value: `${po.carrier ?? ""} ${po.tracking_number ?? ""}`.trim(), mono: true }]
              : []),
            { label: "Amount", value: formatMoney(sumPoLines(po), po.currency), mono: true },
          ],
        },
        {
          title: "Lines",
          items: lines.map((l) => {
            const cat = String(l.item_category ?? "stock");
            const charge = [
              l.expense_account ? `account ${l.expense_account}` : "",
              l.cost_center ? `cost center ${l.cost_center}` : "",
              l.work_order_id ? `work order ${l.work_order_id}` : "",
            ]
              .filter(Boolean)
              .join(", ");
            const kind = cat === "non_stock" ? "Non-stock" : cat === "service" ? "Service" : "";
            return {
              label: `${l.description || l.item_id}${kind ? ` (${kind}${charge ? `, ${charge}` : ""})` : ""}`,
              value: `${l.qty_received ?? "0"} of ${l.qty_ordered} ${l.unit} received · ${formatMoney(l.unit_cost, po.currency)} each`,
            };
          }),
        },
      ],
    });
  };

  const receivingPlant = (po: PurchaseOrderRecord) => {
    const stored = plantsQuery.data?.items.find(record =>
      !record.archived && record.data.company === activeCompany && record.data.plant_id === po.plant_id);
    if (stored) return stored;
    const country = companiesQuery.data?.items.find(c => c.data.company_code === activeCompany)?.data.country_iso2 || "US";
    return { id: po.plant_id, data: {
      company: activeCompany, plant_id: po.plant_id, name: po.plant_id, country_iso2: country,
      calendar_code: country + "_STD", timezone: Intl.DateTimeFormat().resolvedOptions().timeZone,
      address: undefined,
    } };
  };
  const deliveryPlant = addressFor && receivingPlant(addressFor);

  const downloadPdf = async (po: PurchaseOrderRecord, addressSaved = false) => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Purchase Order PDF preview for ${po.id}`,
        detail: "Connect to your workspace to download a branded supplier PO PDF.",
      });
      return;
    }
    const plant = receivingPlant(po);
    const address = plant?.data.address;
    if (!addressSaved && plant && (!address?.street?.trim() || !address?.city?.trim())) {
      setAddressFor(po);
      return;
    }
    setDownloading(po.id);
    try {
      const { blob, filename } = await bomcadApi.downloadPurchaseOrderPdf(activeTenant, {
        po_id: po.id,
        company: activeCompany,
      });
      triggerBlobDownload(blob, filename || `${po.id}.pdf`);
      pushToast({ tone: "ok", title: `Downloaded PDF for ${po.id}` });
    } catch (err) {
      reportApiError(`Download PDF for ${po.id}`, err);
    } finally {
      setDownloading(null);
    }
  };

  return (
    <>
      <div className="table-wrap">
        <table className="data-table stack-on-phone purchase-order-table">
          <thead>
            <tr>
              <th>Supplier</th>
              <th>For</th>
              <th>Delivery</th>
              <th className="align-right">Amount</th>
              <th className="align-right" aria-label="Actions" />
            </tr>
          </thead>
          <tbody>
            {orders.length === 0 && (
              <tr>
                <td colSpan={5} style={{ textAlign: "center", color: "var(--text-muted)", padding: 14 }}>
                  {query.isLoading ? "Loading purchase orders…" : "No purchase orders yet."}
                </td>
              </tr>
            )}
            {orders.map((po) => {
              const lines = po.lines ?? [];
              const poTotal = sumPoLines(po);
              const delivery = poDelivery(po);
              const statusMeta = formatPoStatus(po.status);
              const isDraft = (po.status ?? "").toLowerCase() === "draft";
              const partial = (po.status ?? "").toLowerCase() === "partially_received";
              const isOpen = isOpenPoStatus(po.status);
              const vendorName = supplierName(po.vendor_id);
              const linkedWo = lines.find((l) => l.work_order_id)?.work_order_id;
              const primary: RowActionItem | undefined =
                isDraft && canApprovePo
                  ? {
                      label: issuing === po.id ? "Issuing…" : "Issue PO",
                      disabled: issuing === po.id,
                      testId: `po-issue-btn-${po.id}`,
                      onClick: () => void issue(po),
                    }
                  : isOpen && !isDraft && canPostStock
                    ? {
                        label: "Receive",
                        disabled: lines.length === 0,
                        testId: `po-receive-btn-${po.id}`,
                        onClick: () => setReceiving(po),
                      }
                    : undefined;
              const secondary: RowActionItem | undefined =
                isOpen && (canApprovePo || canCreateDraftPo)
                  ? {
                      label: "Expedite",
                      testId: `po-reschedule-btn-${po.id}`,
                      onClick: () => setExpediting(po),
                    }
                  : undefined;
              const overflow: RowActionItem[] = [];
              if (isOpen && lines.length > 0 && canApprovePo) {
                overflow.push({
                  label: "Edit lines",
                  testId: `po-edit-line-btn-${po.id}`,
                  onClick: () => setEditing(po),
                });
              }
              overflow.push({
                label: downloading === po.id ? "Preparing PDF…" : "Download PDF",
                disabled: downloading === po.id,
                testId: `po-pdf-btn-${po.id}`,
                onClick: () => void downloadPdf(po),
              });
              if (isOpen && canApprovePo) {
                overflow.push({
                  label: "Cancel PO",
                  tone: "danger",
                  dividerBefore: true,
                  testId: `po-cancel-btn-${po.id}`,
                  onClick: () => setCancelling(po),
                });
              }
              return (
                <tr
                  key={po.id}
                  className={selectedId === po.id ? "selected" : undefined}
                  data-testid={`po-row-${po.id}`}
                  onClick={() => inspectOrder(po)}
                >
                  <td className="lead-on-phone">
                    <div className="cell-focal">{vendorName}</div>
                    <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                      <span className="mono">{po.id}</span>
                      {(isDraft || !isOpen || partial) && (
                        <span> · {statusMeta.label}</span>
                      )}
                    </div>
                  </td>
                  <td data-label="For">
                    {lines.length === 0
                      ? "No lines yet"
                      : lines.length === 1
                        ? `${lines[0].qty_ordered} ${lines[0].unit} ${lines[0].description || lines[0].item_id}`
                        : `${lines[0].description || lines[0].item_id} and ${lines.length - 1} more`}
                    {partial && lines.length === 1 && (
                      <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        {lines[0].qty_received} received · {formatQty(Math.max(0, parseDecimal(lines[0].qty_ordered) - parseDecimal(lines[0].qty_received ?? "0")))} still due
                      </div>
                    )}
                    {linkedWo && (
                      <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        For work order <span className="mono">{linkedWo}</span>
                      </div>
                    )}
                  </td>
                  <td data-label="Delivery">
                    {delivery.requiredDate && (
                      <div className="num">Needed {formatShortDate(delivery.requiredDate)}</div>
                    )}
                    {!delivery.confirmedDate && po.expected_date && po.expected_date !== delivery.requiredDate && (
                      <div className="num">Expected {formatShortDate(po.expected_date)}</div>
                    )}
                    {delivery.confirmedDate && (
                      <div className="num">Promised {formatShortDate(delivery.confirmedDate)}</div>
                    )}
                    {!delivery.requiredDate && !delivery.confirmedDate && (!isOpen || isDraft) && "—"}
                    {isOpen && !isDraft && (
                      <span
                        className={`status-signal ${SIGNAL_BY_TONE[delivery.delta.tone] ?? "neutral"}`}
                        data-testid={`po-delta-badge-${po.id}`}
                        style={{ fontSize: "var(--text-xs)" }}
                      >
                        <span className="dot" />
                        <span>{delivery.delta.label}</span>
                      </span>
                    )}
                  </td>
                  <td className="align-right money" data-label="Amount" style={{ fontWeight: 600 }}>
                    {formatMoney(poTotal, po.currency)}
                    {partial && (
                      <div className="cell-muted" style={{ fontSize: "var(--text-xs)" }}>
                        {formatMoney(sumPoLines(po, "outstanding"), po.currency)} on order
                      </div>
                    )}
                  </td>
                  <td className="row-actions align-right" onClick={(e) => e.stopPropagation()}>
                    <RowActionMenu
                      primary={primary}
                      secondary={secondary}
                      overflow={overflow}
                      menuLabel={`Actions for ${po.id}`}
                    />
                  </td>
                </tr>
              );
            })}
          </tbody>
        </table>
      </div>

      {receiving && <ReceiveDelivery key={receiving.id} order={receiving} onClose={() => setReceiving(null)} />}
      {editing && <EditOrderLines key={editing.id} order={editing} onClose={() => setEditing(null)} />}
      {cancelling && <CancelOrder key={cancelling.id} order={cancelling} onClose={() => setCancelling(null)} />}
      {addressFor && deliveryPlant && <ReceivingAddress
        key={addressFor.id} tenant={activeTenant} plant={deliveryPlant} order={addressFor.id}
        close={() => setAddressFor(null)}
        download={async () => {
          setAddressFor(null);
          await plantsQuery.refetch();
          await downloadPdf(addressFor, true);
        }} />}
      <PoExpediteDrawer
        po={expediting}
        vendorName={expediting ? supplierName(expediting.vendor_id) : ""}
        activeTenant={activeTenant}
        activeCompany={activeCompany}
        isLiveServerConnected={isLiveServerConnected}
        authorName={authUser?.display_name ?? authUser?.email ?? "Buyer"}
        onClose={() => setExpediting(null)}
        onUpdated={(updated) => {
          setExpediting(updated);
          if (!isLiveServerConnected) {
            changePreviewOrders(client, activeTenant, (all) => all.map((p) => (p.id === updated.id ? updated : p)));
          }
        }}
        onInvalidate={() => refreshSupply(client, activeTenant)}
        pushToast={pushToast}
        reportApiError={reportApiError}
      />
    </>
  );
}
