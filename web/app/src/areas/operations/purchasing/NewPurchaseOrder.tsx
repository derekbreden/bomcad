import React, { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Plus, ShoppingCart, Trash2 } from "lucide-react";
import { bomcadApi } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { inBrowserSample } from "../../../lib/browserSample";
import { formatStatusLabel } from "../../../lib/enumLabels";
import { countOf, formatMoney, parseDecimal, todayIsoDate, validDate } from "../../../lib/format";
import { unitOptions } from "../../../lib/stockUnits";
import { useAppState } from "../../../state/AppStateContext";
import type {
  CompanyRecord,
  ItemRecord,
  PlantRecord,
  PoLineRecord,
  PurchaseOrderRecord,
  WorkOrderRecord,
} from "../../../types/domain";
import { shelfQueries } from "../shelfData";
import { changePreviewOrders, usePurchasingRights } from "./purchaseOrders";
import {
  catalogItems,
  currencyOf,
  masterRecords,
  openWorkOrderList,
  plantList,
  refreshSupply,
  useSapTerms,
  useSuppliers,
} from "./supplyRecords";

type LineCategory = "stock" | "non_stock" | "service";

interface DraftLine {
  item_category: LineCategory;
  item_id: string;
  description: string;
  qty_ordered: string;
  unit: string;
  unit_cost: string;
  expense_account: string;
  cost_center: string;
  work_order_id: string;
  vendor_promise_date: string;
}

interface Draft {
  id: string;
  vendorId: string;
  plantId: string;
  status: "draft" | "issued";
  expected: string;
  lines: DraftLine[];
}

/** A part someone means to buy, and how many. */
export interface StartingLine {
  item_id: string;
  description?: string;
  qty: number;
  unit?: string;
  unit_cost?: string;
  needed_by?: string;
}

/** What a new purchase order starts from: the plant it is for and the parts already chosen. */
export interface PurchaseOrderStart {
  plant?: string;
  lines: StartingLine[];
}

const EXPENSE_ACCOUNT_PRESETS = [
  { code: "6320", label: "6320 Shop Supplies" },
  { code: "6200", label: "6200 Tooling & Consumables" },
  { code: "5200", label: "5200 Outside Processing" },
  { code: "6100", label: "6100 Shop Operations & Utilities" },
  { code: "6500", label: "6500 General & Admin Expense" },
] as const;

function blankLine(expected: string): DraftLine {
  return {
    item_category: "stock",
    item_id: "",
    description: "",
    qty_ordered: "10",
    unit: "ea",
    unit_cost: "0.00",
    expense_account: "6320",
    cost_center: "",
    work_order_id: "",
    vendor_promise_date: expected,
  };
}

/** The order a handoff of missing parts asks for, or nothing when it names none. */
export function shortageStart(raw: string): PurchaseOrderStart | null {
  try {
    const parsed = JSON.parse(raw) as Array<{
      part_id?: string;
      description?: string;
      shortfall?: string;
      unit?: string;
      required_date?: string;
    }>;
    if (!Array.isArray(parsed) || parsed.length === 0) return null;
    return {
      lines: parsed.map((part) => ({
        item_id: String(part.part_id ?? ""),
        description: String(part.description ?? part.part_id ?? ""),
        qty: Math.max(1, parseDecimal(String(part.shortfall ?? "1"))),
        unit: String(part.unit ?? "ea").toLowerCase(),
        needed_by: part.required_date,
      })),
    };
  } catch {
    return null;
  }
}

function startingDraft(start: PurchaseOrderStart, canApprovePo: boolean): Draft {
  const expected = start.lines.map((line) => line.needed_by).filter(validDate).sort()[0] ?? todayIsoDate(7);
  return {
    id: `PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`,
    vendorId: "",
    plantId: start.plant ?? "",
    status: canApprovePo ? "issued" : "draft",
    expected,
    lines: start.lines.length
      ? start.lines.map((line) => ({
          ...blankLine(line.needed_by || expected),
          item_id: line.item_id,
          description: line.description ?? line.item_id,
          qty_ordered: String(line.qty),
          unit: line.unit || "ea",
          unit_cost: line.unit_cost ?? "0.00",
        }))
      : [blankLine(expected)],
  };
}

/** Fills each line's name, unit and cost from the catalog, and the supplier the parts are usually bought from. */
function fromCatalog(draft: Draft, items: ItemRecord[], plant: string): Draft {
  let vendorId = draft.vendorId;
  const lines = draft.lines.map((line) => {
    const item = items.find((it) => it.id === line.item_id || (it.sku && it.sku === line.item_id));
    if (!item) return line;
    const mrp = item.plant_mrp ?? {};
    vendorId ||= mrp[plant]?.preferred_vendor_id?.trim()
      || Object.values(mrp).map((settings) => settings.preferred_vendor_id?.trim()).find(Boolean)
      || "";
    return {
      ...line,
      description: !line.description || line.description === line.item_id ? item.name : line.description,
      unit: item.base_unit || line.unit,
      unit_cost: parseDecimal(line.unit_cost) <= 0 && parseDecimal(item.standard_unit_cost_6dp) > 0
        ? item.standard_unit_cost_6dp
        : line.unit_cost,
    };
  });
  return { ...draft, vendorId, lines };
}

export function NewPurchaseOrder({ start, onClose }: { start: PurchaseOrderStart; onClose: () => void }) {
  const {
    activeTenant,
    activeCompany,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const client = useQueryClient();
  const { canApprovePo } = usePurchasingRights();
  const sapTerms = useSapTerms();
  const hasRecords = isLiveServerConnected || inBrowserSample;
  const { suppliers, supplierName } = useSuppliers(true);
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
  const workOrdersQuery = useQuery({
    ...masterRecords<WorkOrderRecord>(activeTenant, "work-orders"),
    enabled: liveAuthenticated,
    retry: false,
  });
  const itemsQuery = useQuery({
    ...shelfQueries(activeTenant, activeCompany, authUser?.email).items,
    gcTime: inBrowserSample ? Infinity : undefined,
    enabled: liveAuthenticated,
    retry: false,
  });

  const plants = useMemo(
    () => plantList(plantsQuery.data, hasRecords, activeCompany),
    [plantsQuery.data, hasRecords, activeCompany],
  );
  const defaultPlantId = plants[0]?.plant_id ?? `${activeCompany}-01`;
  const items = useMemo(
    () => catalogItems(itemsQuery.data, hasRecords, activeCompany),
    [itemsQuery.data, hasRecords, activeCompany],
  );
  const openWorkOrders = useMemo(
    () => openWorkOrderList(workOrdersQuery.data, hasRecords, activeCompany, defaultPlantId),
    [workOrdersQuery.data, hasRecords, activeCompany, defaultPlantId],
  );
  const itemsReady = !hasRecords || itemsQuery.isSuccess || itemsQuery.isError;
  const plantsReady = !hasRecords || plantsQuery.isSuccess || plantsQuery.isError;

  const [opened, setOpened] = useState(start);
  const [draft, setDraft] = useState(() => startingDraft(start, canApprovePo));
  const [matching, setMatching] = useState(start.lines.length > 0);
  const [submitting, setSubmitting] = useState(false);
  if (opened !== start) {
    setOpened(start);
    setDraft(startingDraft(start, canApprovePo));
    setMatching(start.lines.length > 0);
  }

  useEffect(() => {
    if (!matching || !itemsReady) return;
    setMatching(false);
    setDraft((current) => fromCatalog(current, items, current.plantId || defaultPlantId));
  }, [matching, itemsReady, items, defaultPlantId]);

  useEffect(() => {
    if (matching) return;
    setDraft((current) => {
      const vendorId = current.vendorId || suppliers[0]?.id || "";
      const plantId = current.plantId || (plantsReady ? defaultPlantId : "");
      return vendorId === current.vendorId && plantId === current.plantId ? current : { ...current, vendorId, plantId };
    });
  }, [matching, suppliers, defaultPlantId, plantsReady]);

  const currency = suppliers.find((v) => v.id === draft.vendorId)?.currency?.trim().toUpperCase()
    || currencyOf(companiesQuery.data, activeCompany);
  const total = draft.lines.reduce(
    (sum, line) => sum + Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_cost)),
    0,
  );
  const change = (patch: Partial<Draft>) => setDraft((current) => ({ ...current, ...patch }));
  const changeLine = (index: number, patch: (line: DraftLine) => Partial<DraftLine>) =>
    setDraft((current) => ({
      ...current,
      lines: current.lines.map((line, i) => (i === index ? { ...line, ...patch(line) } : line)),
    }));

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    const vendorId = draft.vendorId.trim();
    if (!vendorId) {
      pushToast({ tone: "error", title: "Please choose or enter a supplier" });
      return;
    }
    const builtLines: PoLineRecord[] = draft.lines
      .filter((l) => l.item_id.trim().length > 0 || l.description.trim().length > 0)
      .map((l, idx) => {
        const itemId =
          l.item_id.trim() ||
          `${l.item_category === "service" ? "SVC" : "NS"}-${String(idx + 1).padStart(2, "0")}`;
        const qty = Math.max(0, parseDecimal(l.qty_ordered));
        const unitCost = Math.max(0, parseDecimal(l.unit_cost));
        const isExpense = l.item_category === "non_stock" || l.item_category === "service";
        return {
          line_no: (idx + 1) * 10,
          item_id: itemId,
          description: l.description.trim() || itemId,
          qty_ordered: qty > 0 ? String(qty) : "1",
          qty_received: "0",
          unit: (l.unit || "ea").toLowerCase(),
          unit_cost: unitCost.toFixed(2),
          require_mtr_cert: false,
          item_category: l.item_category,
          ...(isExpense && l.expense_account.trim() ? { expense_account: l.expense_account.trim() } : {}),
          ...(isExpense && l.cost_center.trim() ? { cost_center: l.cost_center.trim() } : {}),
          ...(isExpense && l.work_order_id.trim() ? { work_order_id: l.work_order_id.trim() } : {}),
          ...(draft.expected.trim() ? { required_date: draft.expected.trim() } : {}),
          ...(l.vendor_promise_date.trim() ? { vendor_promise_date: l.vendor_promise_date.trim() } : {}),
        };
      });

    if (builtLines.length === 0) {
      pushToast({ tone: "error", title: "Add at least one line item to the purchase order" });
      return;
    }

    const poId = draft.id.trim() || `PO-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`;
    const status: "draft" | "issued" = canApprovePo ? draft.status : "draft";
    const payload: Record<string, unknown> = {
      id: poId,
      company: activeCompany,
      plant_id: draft.plantId.trim() || start.plant || defaultPlantId,
      vendor_id: vendorId,
      order_date: todayIsoDate(),
      expected_date: draft.expected.trim() || undefined,
      required_date: draft.expected.trim() || undefined,
      currency,
      is_subcontract: false,
      status,
      lines: builtLines,
    };

    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.createProcurePurchaseOrder(activeTenant, payload);
        await refreshSupply(client, activeTenant);
      } else {
        changePreviewOrders(client, activeTenant, (orders) => [payload as unknown as PurchaseOrderRecord, ...orders]);
      }
      pushToast({
        tone: "ok",
        title: status === "draft" ? `Created Draft Purchase Order ${poId}` : `Issued Purchase Order ${poId}`,
        detail: `${countOf(builtLines.length, "line")} for ${supplierName(vendorId)} (${formatStatusLabel(status)}).`,
      });
      onClose();
    } catch (err) {
      reportApiError("Create Purchase Order", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={onClose}
      title="New Purchase Order"
      subtitle="Create a purchase order for stock parts, direct-expense shop supplies, or outside services."
      variant="drawer"
      width="xl"
      testId="new-po-modal"
      footer={
        <div style={{ display: "flex", width: "100%", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
          <div style={{ fontSize: "var(--text-sm)", fontWeight: 650 }}>
            Order Total:{" "}
            <span className="money">{formatMoney(total, currency)}</span>
            <span className="mono" style={{ marginLeft: 6, fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
              ({currency})
            </span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Cancel
            </button>
            <button
              type="submit"
              form="new-po-form"
              className="btn btn-primary"
              data-testid="submit-new-po-btn"
              disabled={submitting}
            >
              <ShoppingCart size={13} />
              <span>
                {submitting
                  ? "Creating…"
                  : canApprovePo && draft.status === "issued"
                    ? "Issue Purchase Order"
                    : "Create Draft PO"}
              </span>
            </button>
          </div>
        </div>
      }
    >
      <form id="new-po-form" onSubmit={(e) => void submit(e)} style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        <div className="form-grid">
          <div className="field">
            <label htmlFor="po-id-input">PO Number</label>
            <input
              id="po-id-input"
              className="input mono"
              required
              value={draft.id}
              onChange={(e) => change({ id: e.target.value })}
            />
          </div>
          <div className="field">
            <label htmlFor="po-vendor-select">Supplier</label>
            {suppliers.length > 0 ? (
              <select
                id="po-vendor-select"
                className="select"
                required
                value={draft.vendorId}
                onChange={(e) => change({ vendorId: e.target.value })}
              >
                <option value="">Choose supplier…</option>
                {suppliers.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.name} ({v.code || v.id})
                  </option>
                ))}
              </select>
            ) : (
              <input
                id="po-vendor-select"
                className="input mono"
                required
                placeholder="e.g. VEND-SUPPLIER-01"
                value={draft.vendorId}
                onChange={(e) => change({ vendorId: e.target.value })}
              />
            )}
          </div>
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label htmlFor="po-plant-select">Location / Plant</label>
            {plants.length > 0 ? (
              <select
                id="po-plant-select"
                className="select"
                style={{ width: "100%" }}
                value={draft.plantId}
                onChange={(e) => change({ plantId: e.target.value })}
              >
                {plants.map((p) => (
                  <option key={p.plant_id} value={p.plant_id}>
                    {p.name && p.name !== p.plant_id ? `${p.plant_id} — ${p.name}` : p.plant_id}
                  </option>
                ))}
              </select>
            ) : (
              <input
                id="po-plant-select"
                className="input mono"
                value={draft.plantId}
                onChange={(e) => change({ plantId: e.target.value })}
              />
            )}
          </div>
          <div className="field">
            <label htmlFor="po-expected-date">Expected Delivery Date</label>
            <input
              id="po-expected-date"
              type="date"
              className="input mono"
              value={draft.expected}
              onChange={(e) => change({ expected: e.target.value })}
            />
          </div>
          <div className="field">
            <label htmlFor="po-initial-status">Order Status</label>
            {canApprovePo ? (
              <select
                id="po-initial-status"
                className="select"
                data-testid="new-po-status-select"
                value={draft.status}
                onChange={(e) => change({ status: e.target.value === "draft" ? "draft" : "issued" })}
              >
                <option value="draft">Draft (Requires Buyer Approval)</option>
                <option value="issued">Issued (Approved Immediately)</option>
              </select>
            ) : (
              <input
                id="po-initial-status"
                className="input"
                data-testid="new-po-status-readonly"
                value="Draft (Planner Submission)"
                readOnly
              />
            )}
          </div>
        </div>

        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 4 }}>
          <strong style={{ fontSize: "var(--text-sm)" }}>Line Items ({draft.lines.length})</strong>
          <button
            type="button"
            className="btn"
            data-testid="po-add-line-btn"
            onClick={() => change({ lines: [...draft.lines, blankLine(draft.expected)] })}
          >
            <Plus size={12} />
            <span>Add Line</span>
          </button>
        </div>

        <div style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          {draft.lines.map((line, idx) => {
            const isExpense = line.item_category === "non_stock" || line.item_category === "service";
            return (
              <div
                key={idx}
                style={{
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "var(--radius-md)",
                  padding: 10,
                  background: "var(--bg-panel)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
                  <span className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", fontWeight: 650 }}>
                    LINE {(idx + 1) * 10}
                  </span>
                  {draft.lines.length > 1 && (
                    <button
                      type="button"
                      className="btn btn-ghost"
                      style={{ padding: "2px 6px", fontSize: "var(--text-xs)" }}
                      onClick={() => change({ lines: draft.lines.filter((_, i) => i !== idx) })}
                    >
                      <Trash2 size={12} />
                      <span>Remove</span>
                    </button>
                  )}
                </div>
                <div className="form-grid">
                  <div className="field">
                    <label>Line Category</label>
                    <select
                      className="select"
                      aria-label={`Line ${idx + 1} category`}
                      value={line.item_category}
                      onChange={(e) => {
                        const category = e.target.value as LineCategory;
                        changeLine(idx, (l) => ({
                          item_category: category,
                          expense_account:
                            category === "service"
                              ? l.expense_account || "5200"
                              : category === "non_stock"
                                ? l.expense_account || "6320"
                                : l.expense_account,
                        }));
                      }}
                    >
                      <option value="stock">Stock (Inventory)</option>
                      <option value="non_stock">Non-Stock (Expense)</option>
                      <option value="service">Service</option>
                    </select>
                  </div>
                  <div className="field">
                    <label>Part / Item Code</label>
                    <input
                      className="input mono"
                      list="po-part-options"
                      placeholder={isExpense ? "e.g. SHOP-GLOVES" : "Choose or enter part ID"}
                      value={line.item_id}
                      onChange={(e) => {
                        const val = e.target.value;
                        const matched = items.find((it) => it.id === val || it.sku === val);
                        changeLine(idx, (l) => ({
                          item_id: val,
                          ...(matched
                            ? {
                                description: matched.name,
                                unit: matched.base_unit || l.unit,
                                unit_cost:
                                  parseDecimal(matched.standard_unit_cost_6dp) > 0
                                    ? matched.standard_unit_cost_6dp
                                    : l.unit_cost,
                              }
                            : {}),
                        }));
                      }}
                    />
                  </div>
                  <div className="field">
                    <label>Description</label>
                    <input
                      className="input"
                      placeholder="Part or supply description"
                      value={line.description}
                      onChange={(e) => changeLine(idx, () => ({ description: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label>Quantity</label>
                    <input
                      className="input mono num"
                      required
                      value={line.qty_ordered}
                      onChange={(e) => changeLine(idx, () => ({ qty_ordered: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label>Unit</label>
                    <select
                      className="select mono"
                      value={line.unit}
                      onChange={(e) => changeLine(idx, () => ({ unit: e.target.value }))}
                    >
                      {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
                    </select>
                  </div>
                  <div className="field">
                    <label>Unit Cost ({currency})</label>
                    <input
                      className="input mono num"
                      required
                      value={line.unit_cost}
                      onChange={(e) => changeLine(idx, () => ({ unit_cost: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label>Supplier Promise Date</label>
                    <input
                      type="date"
                      className="input mono"
                      value={line.vendor_promise_date}
                      onChange={(e) => changeLine(idx, () => ({ vendor_promise_date: e.target.value }))}
                    />
                  </div>
                  {isExpense && (
                    <>
                      <div className="field">
                        <label>Expense Account</label>
                        <input
                          className="input mono"
                          list="po-expense-account-options"
                          placeholder="6320"
                          value={line.expense_account}
                          onChange={(e) => changeLine(idx, () => ({ expense_account: e.target.value }))}
                        />
                      </div>
                      <div className="field">
                        <label>Cost Center</label>
                        <input
                          className="input mono"
                          data-testid={`po-line-cost-center-${idx}`}
                          placeholder="e.g. SHOP-CNC"
                          value={line.cost_center}
                          onChange={(e) => changeLine(idx, () => ({ cost_center: e.target.value }))}
                        />
                      </div>
                      <div className="field">
                        <label>
                          Work Order / Job{sapTerms ? " (Account F)" : ""}
                        </label>
                        {openWorkOrders.length > 0 ? (
                          <select
                            className="select mono"
                            data-testid={`po-line-work-order-${idx}`}
                            value={line.work_order_id}
                            onChange={(e) => changeLine(idx, () => ({ work_order_id: e.target.value }))}
                          >
                            <option value="">None (overhead / cost center)</option>
                            {openWorkOrders.map((wo) => (
                              <option key={wo.id} value={wo.id}>
                                {wo.id} · {wo.item_id}
                              </option>
                            ))}
                          </select>
                        ) : (
                          <input
                            className="input mono"
                            data-testid={`po-line-work-order-${idx}`}
                            placeholder="Optional WO #"
                            value={line.work_order_id}
                            onChange={(e) => changeLine(idx, () => ({ work_order_id: e.target.value }))}
                          />
                        )}
                      </div>
                    </>
                  )}
                </div>
              </div>
            );
          })}
        </div>
        <datalist id="po-part-options">
          {items.map((it) => (
            <option key={it.id} value={it.id}>
              {it.name}
            </option>
          ))}
        </datalist>
        <datalist id="po-expense-account-options">
          {EXPENSE_ACCOUNT_PRESETS.map((acct) => (
            <option key={acct.code} value={acct.code}>
              {acct.label}
            </option>
          ))}
        </datalist>
      </form>
    </DrawerModal>
  );
}
