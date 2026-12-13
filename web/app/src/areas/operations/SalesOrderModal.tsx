import React, { useEffect, useMemo, useRef, useState } from "react";
import { AlertTriangle, Copy, Plus, Save, ShoppingCart, Trash2 } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import type {
  CustomerRecord,
  ItemRecord,
  PlantRecord,
  PostalAddress,
  SalesOrderLineRecord,
  SalesOrderRecord,
  SalesOrderStatus,
} from "../../types/domain";

export interface SalesOrderPartners {
  sold_to?: string;
  ship_to_name?: string;
  bill_to_name?: string;
  payer_name?: string;
}

export interface ExtendedSalesOrderRecord extends SalesOrderRecord {
  partners?: SalesOrderPartners | null;
}

export interface ExtendedCustomerRecord extends CustomerRecord {
  credit_hold?: boolean;
  delivery_block?: string | null;
  billing_block?: string | null;
}

export interface SalesOrderPrefill {
  customerId?: string;
  currency?: string;
  customerPo?: string;
  requestedDate?: string;
  lines: Array<{
    item_id: string;
    description: string;
    qty_ordered: string;
    unit?: string;
    unit_price: string;
  }>;
}

export interface SalesOrderModalProps {
  open: boolean;
  onClose: () => void;
  tenant: string;
  company: string;
  isLiveServerConnected: boolean;
  customers: Array<{ id: string; version: number; data: ExtendedCustomerRecord }>;
  items: Array<{ id: string; version: number; data: ItemRecord }>;
  plants: Array<{ id: string; version: number; data: PlantRecord }>;
  editingOrder?: { id: string; version: number; data: ExtendedSalesOrderRecord } | null;
  prefill?: SalesOrderPrefill | null;
  existingOrderCount: number;
  onSaved: (order: ExtendedSalesOrderRecord, isEdit: boolean) => void;
  onError: (context: string, err: unknown) => void;
}

interface DraftLine {
  key: string;
  line_no: number;
  item_id: string;
  description: string;
  qty_ordered: string;
  qty_shipped: string;
  unit: string;
  unit_price: string;
  customMode: boolean;
}

interface DraftAddress {
  street: string;
  street2: string;
  city: string;
  state: string;
  postal_code: string;
  country_iso2: string;
}

const VALID_UNITS = [
  "ea",
  "set",
  "pair",
  "pack",
  "roll",
  "in",
  "ft",
  "mm",
  "cm",
  "m",
  "lb",
  "kg",
  "oz",
  "hr",
  "day",
] as const;

const CURRENCY_OPTIONS = ["USD", "EUR", "GBP", "CAD", "NOK", "JPY"] as const;

const DELIVERY_BLOCK_PRESETS = [
  "",
  "Engineering Sign-Off Required",
  "Awaiting Customer Approval",
  "Hold for Export Documentation",
  "Quality Inspection Hold",
] as const;

const BILLING_BLOCK_PRESETS = [
  "",
  "Pending Final Pricing Verification",
  "Awaiting Customer PO Amendment",
  "Pending Tax Exemption Certificate",
] as const;

function addDaysIso(isoDate: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

export function normalizeOrderUnit(raw?: string | null): string {
  const cleaned = (raw ?? "").trim().toLowerCase();
  if ((VALID_UNITS as readonly string[]).includes(cleaned)) {
    return cleaned;
  }
  return "ea";
}

function toDraftAddress(addr?: PostalAddress | null): DraftAddress {
  return {
    street: addr?.street ?? "",
    street2: addr?.street2 ?? "",
    city: addr?.city ?? "",
    state: addr?.state ?? "",
    postal_code: addr?.postal_code ?? "",
    country_iso2: addr?.country_iso2 ?? "US",
  };
}

function toPostalAddressOrUndefined(draft: DraftAddress): PostalAddress | undefined {
  const street = draft.street.trim();
  const city = draft.city.trim();
  const state = draft.state.trim();
  const postal = draft.postal_code.trim();
  if (!street && !city && !state && !postal) {
    return undefined;
  }
  return {
    street,
    street2: draft.street2.trim() || undefined,
    city,
    state,
    postal_code: postal,
    country_iso2: draft.country_iso2.trim().toUpperCase() || "US",
  };
}

function makeBlankLine(lineNo: number): DraftLine {
  return {
    key: `line-${lineNo}-${Math.random().toString(36).slice(2, 7)}`,
    line_no: lineNo,
    item_id: "",
    description: "",
    qty_ordered: "1",
    qty_shipped: "0",
    unit: "ea",
    unit_price: "0.00",
    customMode: false,
  };
}

export function SalesOrderModal({
  open,
  onClose,
  tenant,
  company,
  isLiveServerConnected,
  customers,
  items,
  plants,
  editingOrder,
  prefill,
  existingOrderCount,
  onSaved,
  onError,
}: SalesOrderModalProps) {
  const isEdit = Boolean(editingOrder);

  const defaultPlantId = useMemo(() => {
    const firstPlant = plants[0]?.data?.plant_id ?? plants[0]?.id;
    return firstPlant || "MAIN";
  }, [plants]);

  const [orderId, setOrderId] = useState("");
  const [customerId, setCustomerId] = useState("");
  const [plantId, setPlantId] = useState(defaultPlantId);
  const [customerPo, setCustomerPo] = useState("");
  const [orderDate, setOrderDate] = useState(todayIsoDate);
  const [requestedDate, setRequestedDate] = useState(() => addDaysIso(todayIsoDate(), 14));
  const [currency, setCurrency] = useState("USD");
  const [paymentTermsDays, setPaymentTermsDays] = useState("30");
  const [status, setStatus] = useState<SalesOrderStatus>("confirmed");

  const [soldToName, setSoldToName] = useState("");
  const [shipToName, setShipToName] = useState("");
  const [billToName, setBillToName] = useState("");
  const [payerName, setPayerName] = useState("");

  const [billTo, setBillTo] = useState<DraftAddress>(() => toDraftAddress(null));
  const [shipTo, setShipTo] = useState<DraftAddress>(() => toDraftAddress(null));

  const [deliveryBlock, setDeliveryBlock] = useState("");
  const [billingBlock, setBillingBlock] = useState("");

  const [lines, setLines] = useState<DraftLine[]>([makeBlankLine(10)]);
  const [saving, setSaving] = useState(false);
  const [validationError, setValidationError] = useState<string | null>(null);
  const initSessionRef = useRef<string | null>(null);

  const selectedCustomerObj = useMemo(
    () =>
      customers.find(
        (c) =>
          c.id === customerId ||
          c.data.id === customerId ||
          c.data.code === customerId,
      )?.data ?? null,
    [customers, customerId],
  );

  const applyCustomerDefaults = (cust: ExtendedCustomerRecord) => {
    setCustomerId(cust.id);
    setPaymentTermsDays(String(cust.payment_terms_days && cust.payment_terms_days > 0 ? cust.payment_terms_days : 30));
    const billing = cust.billing_address ?? cust.shipping_address ?? null;
    const shipping = cust.shipping_address ?? cust.billing_address ?? null;
    setBillTo(toDraftAddress(billing));
    setShipTo(toDraftAddress(shipping));
    setSoldToName(cust.name);
    setShipToName(cust.name);
    setBillToName(cust.name);
    setPayerName(cust.name);
  };

  useEffect(() => {
    if (!open) {
      initSessionRef.current = null;
      return;
    }
    const sessionKey = editingOrder
      ? `edit:${editingOrder.id}:${editingOrder.version}`
      : prefill
        ? `prefill:${prefill.lines.map((l) => l.item_id).join(",")}`
        : "create";
    if (initSessionRef.current === sessionKey) {
      return;
    }
    initSessionRef.current = sessionKey;
    setValidationError(null);

    if (editingOrder) {
      const ord = editingOrder.data;
      const matchedCust = customers.find((c) => c.id === ord.customer_id)?.data;
      const fallbackName = matchedCust?.name ?? ord.customer_id;
      setOrderId(ord.id);
      setCustomerId(ord.customer_id);
      setPlantId(ord.plant_id || defaultPlantId);
      setCustomerPo(ord.customer_po ?? "");
      setOrderDate(ord.order_date || todayIsoDate());
      setRequestedDate(ord.requested_date || addDaysIso(ord.order_date || todayIsoDate(), 14));
      setCurrency(ord.currency || "USD");
      setPaymentTermsDays(String(ord.payment_terms_days ?? matchedCust?.payment_terms_days ?? 30));
      setStatus(ord.status ?? "confirmed");
      setSoldToName(ord.partners?.sold_to ?? fallbackName);
      setShipToName(ord.partners?.ship_to_name ?? fallbackName);
      setBillToName(ord.partners?.bill_to_name ?? fallbackName);
      setPayerName(ord.partners?.payer_name ?? fallbackName);
      setBillTo(toDraftAddress(ord.bill_to ?? matchedCust?.billing_address));
      setShipTo(toDraftAddress(ord.ship_to ?? matchedCust?.shipping_address));
      setDeliveryBlock(ord.delivery_block ?? "");
      setBillingBlock(ord.billing_block ?? "");
      setLines(
        (ord.lines ?? []).length > 0
          ? ord.lines.map((l, idx) => {
              const catalogMatch = items.some((it) => it.id === l.item_id || it.data.sku === l.item_id);
              return {
                key: `edit-${l.line_no}-${idx}`,
                line_no: l.line_no || (idx + 1) * 10,
                item_id: l.item_id,
                description: l.description,
                qty_ordered: String(l.qty_ordered ?? "1"),
                qty_shipped: String(l.qty_shipped ?? "0"),
                unit: normalizeOrderUnit(l.unit),
                unit_price: String(l.unit_price ?? "0.00"),
                customMode: !catalogMatch,
              };
            })
          : [makeBlankLine(10)],
      );
      return;
    }

    // Creating a new Sales Order (optionally with prefill from 3D Configurator)
    const today = todayIsoDate();
    const year = today.slice(0, 4);
    const nextNum = 1001 + existingOrderCount;
    setOrderId(`SO-${year}-${nextNum}`);
    setPlantId(defaultPlantId);
    setOrderDate(today);
    setRequestedDate(prefill?.requestedDate || addDaysIso(today, 14));
    setCustomerPo(prefill?.customerPo ?? "");
    setCurrency(prefill?.currency || "USD");
    setStatus("confirmed");
    setDeliveryBlock("");
    setBillingBlock("");

    const prefillCust = prefill?.customerId
      ? customers.find((c) => c.id === prefill.customerId)?.data
      : customers[0]?.data;

    if (prefillCust) {
      applyCustomerDefaults(prefillCust);
    } else {
      setCustomerId(prefill?.customerId ?? "");
      setPaymentTermsDays("30");
      setBillTo(toDraftAddress(null));
      setShipTo(toDraftAddress(null));
      setSoldToName("");
      setShipToName("");
      setBillToName("");
      setPayerName("");
    }

    if (prefill && prefill.lines.length > 0) {
      setLines(
        prefill.lines.map((l, idx) => ({
          key: `prefill-${idx}-${Date.now()}`,
          line_no: (idx + 1) * 10,
          item_id: l.item_id,
          description: l.description,
          qty_ordered: l.qty_ordered,
          qty_shipped: "0",
          unit: normalizeOrderUnit(l.unit),
          unit_price: l.unit_price,
          customMode: !items.some((it) => it.id === l.item_id || it.data.sku === l.item_id),
        })),
      );
    } else {
      setLines([makeBlankLine(10)]);
    }
  }, [open, editingOrder, prefill, customers, items, defaultPlantId, existingOrderCount]);

  const grandTotal = useMemo(
    () =>
      lines.reduce(
        (sum, l) => sum + Math.max(0, parseDecimal(l.qty_ordered)) * Math.max(0, parseDecimal(l.unit_price)),
        0,
      ),
    [lines],
  );

  const handleSelectCatalogItem = (lineKey: string, selectedVal: string) => {
    setLines((prev) =>
      prev.map((l) => {
        if (l.key !== lineKey) return l;
        if (selectedVal === "__custom__") {
          return { ...l, customMode: true };
        }
        const found = items.find((it) => it.id === selectedVal || it.data.sku === selectedVal);
        if (!found) {
          return { ...l, item_id: selectedVal };
        }
        return {
          ...l,
          customMode: false,
          item_id: found.data.id || found.id,
          description: found.data.name || found.data.description || found.data.sku || found.id,
          unit: normalizeOrderUnit(found.data.base_unit),
          unit_price:
            parseDecimal(found.data.default_sell_price) > 0
              ? parseDecimal(found.data.default_sell_price).toFixed(2)
              : l.unit_price,
        };
      }),
    );
  };

  const handleUpdateLine = (lineKey: string, patch: Partial<DraftLine>) => {
    setLines((prev) => prev.map((l) => (l.key === lineKey ? { ...l, ...patch } : l)));
  };

  const handleAddLine = () => {
    const nextLineNo =
      lines.length > 0 ? Math.max(...lines.map((l) => l.line_no)) + 10 : 10;
    setLines((prev) => [...prev, makeBlankLine(nextLineNo)]);
  };

  const handleRemoveLine = (lineKey: string) => {
    setLines((prev) => (prev.length > 1 ? prev.filter((l) => l.key !== lineKey) : prev));
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    setValidationError(null);

    const trimmedId = orderId.trim();
    const trimmedCust = customerId.trim();
    const trimmedPlant = plantId.trim() || defaultPlantId;

    if (!trimmedId) {
      setValidationError("Please enter an order number.");
      return;
    }
    if (!trimmedCust) {
      setValidationError("Please select or enter a customer.");
      return;
    }

    const validLines: SalesOrderLineRecord[] = [];
    for (let i = 0; i < lines.length; i++) {
      const l = lines[i];
      const qtyNum = parseDecimal(l.qty_ordered);
      const priceNum = parseDecimal(l.unit_price);
      const desc = l.description.trim();
      const partCode = l.item_id.trim() || `CUSTOM-${(i + 1) * 10}`;
      if (!desc && !l.item_id.trim()) {
        setValidationError(`Line ${i + 1} needs a part or description.`);
        return;
      }
      if (qtyNum <= 0) {
        setValidationError(`Line ${i + 1} quantity must be greater than zero.`);
        return;
      }
      if (priceNum < 0) {
        setValidationError(`Line ${i + 1} unit price cannot be negative.`);
        return;
      }
      validLines.push({
        line_no: l.line_no || (i + 1) * 10,
        item_id: partCode,
        description: desc || partCode,
        qty_ordered: String(qtyNum),
        qty_shipped: l.qty_shipped || "0",
        unit: normalizeOrderUnit(l.unit),
        unit_price: priceNum.toFixed(2),
        requested_date: requestedDate || undefined,
      });
    }

    const partners: SalesOrderPartners | undefined =
      soldToName.trim() || shipToName.trim() || billToName.trim() || payerName.trim()
        ? {
            sold_to: soldToName.trim() || undefined,
            ship_to_name: shipToName.trim() || undefined,
            bill_to_name: billToName.trim() || undefined,
            payer_name: payerName.trim() || undefined,
          }
        : undefined;

    const termsInt = Math.max(0, Math.min(365, Math.round(parseDecimal(paymentTermsDays) || 30)));
    const payload: ExtendedSalesOrderRecord = {
      id: trimmedId,
      company,
      plant_id: trimmedPlant,
      customer_id: trimmedCust,
      customer_po: customerPo.trim() || undefined,
      order_date: orderDate || todayIsoDate(),
      requested_date: requestedDate || undefined,
      currency: currency.trim().toUpperCase() || "USD",
      payment_terms_days: termsInt,
      bill_to: toPostalAddressOrUndefined(billTo),
      ship_to: toPostalAddressOrUndefined(shipTo),
      status,
      lines: validLines,
      delivery_block: deliveryBlock.trim() || null,
      billing_block: billingBlock.trim() || null,
      credit_status: editingOrder?.data.credit_status ?? null,
      partners: partners ?? null,
      notes: editingOrder?.data.notes ?? [],
    };

    if (!isLiveServerConnected) {
      onSaved(payload, isEdit);
      onClose();
      return;
    }

    setSaving(true);
    try {
      if (editingOrder) {
        const res = await bomcadApi.updateMaster(
          tenant,
          "sales-orders",
          editingOrder.id,
          editingOrder.version,
          payload as unknown as Record<string, unknown>,
        );
        const savedData = (res?.data as unknown as ExtendedSalesOrderRecord) ?? payload;
        onSaved(savedData, true);
      } else {
        const res = await bomcadApi.createMaster(
          tenant,
          "sales-orders",
          payload as unknown as Record<string, unknown>,
        );
        const savedData = (res?.data as unknown as ExtendedSalesOrderRecord) ?? payload;
        onSaved(savedData, false);
      }
      onClose();
    } catch (err) {
      onError(isEdit ? `Save sales order ${trimmedId}` : "Create sales order", err);
    } finally {
      setSaving(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      variant="modal"
      width="xl"
      testId="sales-order-modal"
      title={isEdit ? `Edit Sales Order ${editingOrder?.id}` : "New Sales Order"}
      subtitle={
        isEdit
          ? "Update line items, requested ship date, partner addresses, or holds."
          : "Enter customer, line items, delivery details, and any initial holds."
      }
      footer={
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", width: "100%", gap: 12 }}>
          <div style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            Order Total:{" "}
            <strong className="mono money" style={{ color: "var(--text-primary)", fontSize: "var(--text-md)" }}>
              {formatMoney(grandTotal, currency)}
            </strong>{" "}
            <span style={{ color: "var(--text-muted)" }}>
              ({lines.length} {lines.length === 1 ? "line" : "lines"})
            </span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="sales-order-modal-form"
              className="btn btn-primary"
              data-testid="so-modal-save-btn"
              disabled={saving}
            >
              <Save size={13} />
              <span>{saving ? "Saving…" : isEdit ? "Save Changes" : "Create Sales Order"}</span>
            </button>
          </div>
        </div>
      }
    >
      <form
        id="sales-order-modal-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}
      >
        {validationError && (
          <div className="blocker-banner blocker-banner--error" role="alert">
            <div style={{ display: "flex", alignItems: "center", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              <span className="blocker-banner-title">{validationError}</span>
            </div>
          </div>
        )}

        {/* Order Header Details */}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="so-modal-id">Order Number</label>
            <input
              id="so-modal-id"
              data-testid="so-modal-id-input"
              className="input mono"
              value={orderId}
              readOnly={isEdit}
              onChange={(e) => setOrderId(e.target.value)}
              placeholder="SO-2026-1001"
              required
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-customer">Customer</label>
            {customers.length > 0 ? (
              <select
                id="so-modal-customer"
                data-testid="so-modal-customer-select"
                className="select"
                value={selectedCustomerObj ? selectedCustomerObj.id : "__custom__"}
                onChange={(e) => {
                  const val = e.target.value;
                  if (val === "__custom__") {
                    setCustomerId("");
                    return;
                  }
                  const found = customers.find((c) => c.id === val)?.data;
                  if (found) applyCustomerDefaults(found);
                }}
              >
                <option value="">Select a customer…</option>
                {customers.map((c) => (
                  <option key={c.id} value={c.id}>
                    {c.data.name} ({c.data.code || c.id})
                  </option>
                ))}
                {!selectedCustomerObj && customerId && (
                  <option value="__custom__">Other: {customerId}</option>
                )}
              </select>
            ) : (
              <input
                id="so-modal-customer"
                data-testid="so-modal-customer-input"
                className="input"
                value={customerId}
                onChange={(e) => setCustomerId(e.target.value)}
                placeholder="Enter customer ID (e.g. CUST-001)"
                required
              />
            )}
          </div>

          <div className="field">
            <label htmlFor="so-modal-plant">Fulfillment Plant</label>
            {plants.length > 0 ? (
              <select
                id="so-modal-plant"
                data-testid="so-modal-plant-select"
                className="select"
                value={plantId}
                onChange={(e) => setPlantId(e.target.value)}
              >
                {plants.map((p) => {
                  const pid = p.data.plant_id || p.id;
                  return (
                    <option key={pid} value={pid}>
                      {p.data.name ? `${p.data.name} (${pid})` : pid}
                    </option>
                  );
                })}
                {!plants.some((p) => (p.data.plant_id || p.id) === plantId) && plantId && (
                  <option value={plantId}>{plantId}</option>
                )}
              </select>
            ) : (
              <input
                id="so-modal-plant"
                className="input mono"
                value={plantId}
                onChange={(e) => setPlantId(e.target.value)}
                placeholder="MAIN"
              />
            )}
          </div>

          <div className="field">
            <label htmlFor="so-modal-po">Customer PO #</label>
            <input
              id="so-modal-po"
              data-testid="so-modal-po-input"
              className="input mono"
              value={customerPo}
              onChange={(e) => setCustomerPo(e.target.value)}
              placeholder="Optional customer PO"
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-order-date">Order Date</label>
            <input
              id="so-modal-order-date"
              type="date"
              className="input mono"
              value={orderDate}
              onChange={(e) => setOrderDate(e.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-req-date">Requested Ship Date</label>
            <input
              id="so-modal-req-date"
              data-testid="so-modal-req-date-input"
              type="date"
              className="input mono"
              value={requestedDate}
              onChange={(e) => setRequestedDate(e.target.value)}
            />
          </div>

          <div className="field">
            <label htmlFor="so-modal-currency">Currency</label>
            <select
              id="so-modal-currency"
              className="select mono"
              value={currency}
              onChange={(e) => setCurrency(e.target.value)}
            >
              {CURRENCY_OPTIONS.map((c) => (
                <option key={c} value={c}>
                  {c}
                </option>
              ))}
            </select>
          </div>

          <div className="field">
            <label htmlFor="so-modal-terms">Payment Terms (Days)</label>
            <input
              id="so-modal-terms"
              type="number"
              min={0}
              max={365}
              className="input mono num"
              value={paymentTermsDays}
              onChange={(e) => setPaymentTermsDays(e.target.value)}
            />
          </div>
        </div>

        {/* Account-level credit/block heads up when selecting a held customer */}
        {selectedCustomerObj &&
          (selectedCustomerObj.credit_hold ||
            selectedCustomerObj.delivery_block ||
            selectedCustomerObj.billing_block) && (
            <div className="blocker-banner blocker-banner--warning">
              <div style={{ display: "flex", alignItems: "flex-start", gap: 8 }}>
                <AlertTriangle size={15} style={{ color: "var(--status-orange)", marginTop: 2, flexShrink: 0 }} />
                <div>
                  <div className="blocker-banner-title">
                    Customer account notice for {selectedCustomerObj.name}
                  </div>
                  <div className="blocker-banner-detail">
                    {[
                      selectedCustomerObj.credit_hold ? "Account is currently on credit hold" : "",
                      selectedCustomerObj.delivery_block
                        ? `Account delivery block: ${selectedCustomerObj.delivery_block}`
                        : "",
                      selectedCustomerObj.billing_block
                        ? `Account billing block: ${selectedCustomerObj.billing_block}`
                        : "",
                    ]
                      .filter(Boolean)
                      .join(" · ")}{" "}
                    — You can still save this order and clear holds before shipping.
                  </div>
                </div>
              </div>
            </div>
          )}

        {/* Dynamic Multi-Line Items Editor */}
        <div className="card">
          <div className="card-header">
            <h3 className="card-title" style={{ fontSize: "var(--text-sm)" }}>
              <ShoppingCart size={13} />
              <span>Line Items</span>
            </h3>
            <button
              type="button"
              className="btn"
              data-testid="so-add-line-btn"
              onClick={handleAddLine}
            >
              <Plus size={12} />
              <span>Add Line</span>
            </button>
          </div>
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th style={{ width: 54 }}>Line</th>
                  <th style={{ minWidth: 175 }}>Part / Catalog Item</th>
                  <th style={{ minWidth: 190 }}>Description</th>
                  <th className="align-right" style={{ width: 82 }}>Qty</th>
                  <th style={{ width: 78 }}>Unit</th>
                  <th className="align-right" style={{ width: 110 }}>Unit Price</th>
                  <th className="align-right" style={{ width: 110 }}>Extended</th>
                  <th style={{ width: 42 }} aria-label="Remove line" />
                </tr>
              </thead>
              <tbody>
                {lines.map((line, idx) => {
                  const ext = Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_price));
                  return (
                    <tr key={line.key} style={{ cursor: "default" }}>
                      <td className="mono" style={{ color: "var(--text-muted)" }}>
                        {line.line_no}
                      </td>
                      <td>
                        {items.length > 0 && !line.customMode ? (
                          <select
                            className="select"
                            aria-label={`Line ${idx + 1} part`}
                            data-testid={`so-line-item-select-${idx}`}
                            value={line.item_id}
                            onChange={(e) => handleSelectCatalogItem(line.key, e.target.value)}
                          >
                            <option value="">Pick a part…</option>
                            {items.map((it) => (
                              <option key={it.id} value={it.data.id || it.id}>
                                {it.data.sku || it.id} — {it.data.name}
                              </option>
                            ))}
                            <option value="__custom__">+ Type custom part…</option>
                          </select>
                        ) : (
                          <div style={{ display: "flex", gap: 4 }}>
                            <input
                              className="input mono"
                              aria-label={`Line ${idx + 1} part number`}
                              data-testid={`so-line-item-input-${idx}`}
                              value={line.item_id}
                              onChange={(e) => handleUpdateLine(line.key, { item_id: e.target.value })}
                              placeholder="Part / SKU"
                            />
                            {items.length > 0 && (
                              <button
                                type="button"
                                className="btn btn-ghost"
                                title="Choose from catalog"
                                onClick={() => handleUpdateLine(line.key, { customMode: false })}
                                style={{ padding: "2px 6px", fontSize: "var(--text-xs)" }}
                              >
                                List
                              </button>
                            )}
                          </div>
                        )}
                      </td>
                      <td>
                        <input
                          className="input"
                          aria-label={`Line ${idx + 1} description`}
                          data-testid={`so-line-desc-${idx}`}
                          value={line.description}
                          onChange={(e) => handleUpdateLine(line.key, { description: e.target.value })}
                          placeholder="Item or service description"
                        />
                      </td>
                      <td className="align-right">
                        <input
                          type="number"
                          min={0.01}
                          step="any"
                          className="input mono num"
                          aria-label={`Line ${idx + 1} quantity`}
                          data-testid={`so-line-qty-${idx}`}
                          value={line.qty_ordered}
                          onChange={(e) => handleUpdateLine(line.key, { qty_ordered: e.target.value })}
                        />
                      </td>
                      <td>
                        <select
                          className="select mono"
                          aria-label={`Line ${idx + 1} unit`}
                          value={line.unit}
                          onChange={(e) => handleUpdateLine(line.key, { unit: e.target.value })}
                        >
                          {VALID_UNITS.map((u) => (
                            <option key={u} value={u}>
                              {u.toUpperCase()}
                            </option>
                          ))}
                        </select>
                      </td>
                      <td className="align-right">
                        <input
                          type="number"
                          min={0}
                          step="0.01"
                          className="input mono num"
                          aria-label={`Line ${idx + 1} unit price`}
                          data-testid={`so-line-price-${idx}`}
                          value={line.unit_price}
                          onChange={(e) => handleUpdateLine(line.key, { unit_price: e.target.value })}
                        />
                      </td>
                      <td className="align-right money" style={{ fontWeight: 650 }}>
                        {formatMoney(ext, currency)}
                      </td>
                      <td className="align-right">
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          disabled={lines.length <= 1}
                          onClick={() => handleRemoveLine(line.key)}
                          title="Remove line"
                          aria-label={`Remove line ${idx + 1}`}
                        >
                          <Trash2 size={13} />
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
              <tfoot>
                <tr>
                  <td colSpan={6} style={{ textAlign: "right", color: "var(--text-secondary)" }}>
                    Order Grand Total
                  </td>
                  <td className="align-right money" data-testid="so-modal-grand-total">
                    {formatMoney(grandTotal, currency)}
                  </td>
                  <td />
                </tr>
              </tfoot>
            </table>
          </div>
        </div>

        {/* 4-Party Partners & Addresses */}
        <div className="grid-2">
          <div className="card">
            <div className="card-header">
              <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                Ship-To Address
              </span>
              <button
                type="button"
                className="btn btn-ghost"
                style={{ fontSize: "var(--text-xs)", padding: "2px 6px" }}
                onClick={() => setShipTo({ ...billTo })}
              >
                <Copy size={11} />
                <span>Copy Bill-To</span>
              </button>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="field">
                <label htmlFor="so-ship-street">Street</label>
                <input
                  id="so-ship-street"
                  className="input"
                  value={shipTo.street}
                  onChange={(e) => setShipTo((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Street address"
                />
              </div>
              <div style={{ display: "grid", gridTemplateColumns: "1fr 72px 96px 64px", gap: 6 }}>
                <input
                  className="input"
                  value={shipTo.city}
                  onChange={(e) => setShipTo((p) => ({ ...p, city: e.target.value }))}
                  placeholder="City"
                  aria-label="Ship-to city"
                />
                <input
                  className="input mono"
                  value={shipTo.state}
                  onChange={(e) => setShipTo((p) => ({ ...p, state: e.target.value }))}
                  placeholder="State"
                  aria-label="Ship-to state"
                />
                <input
                  className="input mono"
                  value={shipTo.postal_code}
                  onChange={(e) => setShipTo((p) => ({ ...p, postal_code: e.target.value }))}
                  placeholder="Postal"
                  aria-label="Ship-to postal code"
                />
                <input
                  className="input mono"
                  value={shipTo.country_iso2}
                  onChange={(e) => setShipTo((p) => ({ ...p, country_iso2: e.target.value }))}
                  placeholder="US"
                  aria-label="Ship-to country"
                />
              </div>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <span className="card-title" style={{ fontSize: "var(--text-sm)" }}>
                Bill-To Address
              </span>
            </div>
            <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
              <div className="field">
                <label htmlFor="so-bill-street">Street</label>
                <input
                  id="so-bill-street"
                  className="input"
                  value={billTo.street}
                  onChange={(e) => setBillTo((p) => ({ ...p, street: e.target.value }))}
                  placeholder="Billing street address"
                />
              </div>
              <div style={{ display: "grid", gridTemplateColumns: "1fr 72px 96px 64px", gap: 6 }}>
                <input
                  className="input"
                  value={billTo.city}
                  onChange={(e) => setBillTo((p) => ({ ...p, city: e.target.value }))}
                  placeholder="City"
                  aria-label="Bill-to city"
                />
                <input
                  className="input mono"
                  value={billTo.state}
                  onChange={(e) => setBillTo((p) => ({ ...p, state: e.target.value }))}
                  placeholder="State"
                  aria-label="Bill-to state"
                />
                <input
                  className="input mono"
                  value={billTo.postal_code}
                  onChange={(e) => setBillTo((p) => ({ ...p, postal_code: e.target.value }))}
                  placeholder="Postal"
                  aria-label="Bill-to postal code"
                />
                <input
                  className="input mono"
                  value={billTo.country_iso2}
                  onChange={(e) => setBillTo((p) => ({ ...p, country_iso2: e.target.value }))}
                  placeholder="US"
                  aria-label="Bill-to country"
                />
              </div>
            </div>
          </div>
        </div>

        {/* 4-Party Partner Names + Optional Holds */}
        <div className="form-grid">
          <div className="field">
            <label htmlFor="so-partner-sold">Sold-To Partner</label>
            <input
              id="so-partner-sold"
              className="input"
              value={soldToName}
              onChange={(e) => setSoldToName(e.target.value)}
              placeholder="Ordering customer"
            />
          </div>
          <div className="field">
            <label htmlFor="so-partner-ship">Ship-To Partner</label>
            <input
              id="so-partner-ship"
              className="input"
              value={shipToName}
              onChange={(e) => setShipToName(e.target.value)}
              placeholder="Receiving facility or job site"
            />
          </div>
          <div className="field">
            <label htmlFor="so-partner-bill">Bill-To Partner</label>
            <input
              id="so-partner-bill"
              className="input"
              value={billToName}
              onChange={(e) => setBillToName(e.target.value)}
              placeholder="Invoice recipient"
            />
          </div>
          <div className="field">
            <label htmlFor="so-partner-payer">Payer</label>
            <input
              id="so-partner-payer"
              className="input"
              value={payerName}
              onChange={(e) => setPayerName(e.target.value)}
              placeholder="Paying entity"
            />
          </div>

          <div className="field">
            <label htmlFor="so-delivery-block">Initial Delivery Block (Optional)</label>
            <input
              id="so-delivery-block"
              list="so-delivery-block-presets"
              className="input"
              value={deliveryBlock}
              onChange={(e) => setDeliveryBlock(e.target.value)}
              placeholder="None (ready to ship)"
            />
            <datalist id="so-delivery-block-presets">
              {DELIVERY_BLOCK_PRESETS.filter(Boolean).map((p) => (
                <option key={p} value={p} />
              ))}
            </datalist>
          </div>

          <div className="field">
            <label htmlFor="so-billing-block">Initial Billing Block (Optional)</label>
            <input
              id="so-billing-block"
              list="so-billing-block-presets"
              className="input"
              value={billingBlock}
              onChange={(e) => setBillingBlock(e.target.value)}
              placeholder="None (ready to bill)"
            />
            <datalist id="so-billing-block-presets">
              {BILLING_BLOCK_PRESETS.filter(Boolean).map((p) => (
                <option key={p} value={p} />
              ))}
            </datalist>
          </div>
        </div>
      </form>
    </DrawerModal>
  );
}
