import React, { useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { Plus, ShoppingCart, Trash2 } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { RecordLink } from "../../../components/RecordLink";
import { inBrowserSample } from "../../../lib/browserSample";
import { formatStatusLabel } from "../../../lib/enumLabels";
import { countOf, formatMoney, parseDecimal } from "../../../lib/format";
import { unitOptions } from "../../../lib/stockUnits";
import { useAppState } from "../../../state/AppStateContext";
import type {
  CompanyRecord,
  ItemRecord,
  PlantRecord,
  PurchaseOrderRecord,
  WorkOrderRecord,
} from "../../../types/domain";
import { shelfQueries } from "../shelfData";
import {
  blankLine,
  findSupplier,
  sharedSupplier,
  shownPrice,
  startingDraft,
  supplierLabel,
  validFxRate,
  validPrice,
  validQuantity,
  type DraftLine,
  type LineCategory,
  type OrderDraft,
  type PurchaseOrderStart,
} from "./orderDraft";
import { usePlaceOrder, usePurchasingRights } from "./purchaseOrders";
import {
  activeRecords,
  catalogItems,
  currencyOf,
  masterRecords,
  openWorkOrderList,
  plantList,
  useSapTerms,
  useSuppliers,
} from "./supplyRecords";

const EXPENSE_ACCOUNT_PRESETS = [
  { code: "6320", label: "6320 Shop Supplies" },
  { code: "6200", label: "6200 Tooling & Consumables" },
  { code: "5200", label: "5200 Outside Processing" },
  { code: "6100", label: "6100 Shop Operations & Utilities" },
  { code: "6500", label: "6500 General & Admin Expense" },
] as const;

/** Fills each line's name, unit and cost from the catalog, and the supplier when every part is
 * usually bought from the same one. */
function fromCatalog(draft: OrderDraft, items: ItemRecord[], plant: string): OrderDraft {
  const lines = draft.lines.map((line) => {
    const item = items.find((it) => it.id === line.item_id || (it.sku && it.sku === line.item_id));
    if (!item) return { ...line, unit: line.unit || "ea" };
    return {
      ...line,
      description: !line.description || line.description === line.item_id ? item.name : line.description,
      unit: line.unit || item.base_unit || "ea",
      unit_cost: line.unit_cost || shownPrice(item.standard_unit_cost_6dp),
    };
  });
  const supplierId = draft.supplierId
    || (draft.supplier ? "" : sharedSupplier(draft.lines.map((line) => line.item_id), items, plant) ?? "");
  return { ...draft, supplierId, supplier: draft.supplier || supplierId, lines };
}

/** The one purchase order form. Whatever screen opens it says what it already knows in `start`;
 * `onClose` receives the order when one was placed. */
export function NewPurchaseOrder({
  start,
  onClose,
}: {
  start: PurchaseOrderStart;
  onClose: (placed?: PurchaseOrderRecord) => void;
}) {
  const {
    activeTenant,
    activeCompany,
    authUser,
    isLiveServerConnected,
    liveAuthenticated,
    pushToast,
    reportApiError,
  } = useAppState();
  const { canApprovePo } = usePurchasingRights();
  const sapTerms = useSapTerms();
  const place = usePlaceOrder();
  const hasRecords = isLiveServerConnected || inBrowserSample;
  const { suppliers: everySupplier, loading: suppliersLoading } = useSuppliers(true);
  const suppliers = useMemo(
    () => everySupplier.filter((supplier) => !supplier.company || supplier.company === activeCompany),
    [everySupplier, activeCompany],
  );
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
  const [asked, setAsked] = useState(false);
  const [typed, setTyped] = useState(false);
  const [subcontractEdited, setSubcontractEdited] = useState(Boolean(start.isSubcontract));
  const [submitting, setSubmitting] = useState(false);
  const supplierField = useRef<HTMLInputElement>(null);
  if (opened !== start) {
    setOpened(start);
    setDraft(startingDraft(start, canApprovePo));
    setMatching(start.lines.length > 0);
    setAsked(false);
    setTyped(false);
    setSubcontractEdited(Boolean(start.isSubcontract));
  }

  useEffect(() => {
    if (!matching || !itemsReady) return;
    setMatching(false);
    setDraft((current) => fromCatalog(current, items, current.plantId || defaultPlantId));
  }, [matching, itemsReady, items, defaultPlantId]);

  useEffect(() => {
    if (matching || !plantsReady) return;
    setDraft((current) => (current.plantId ? current : { ...current, plantId: defaultPlantId }));
  }, [matching, plantsReady, defaultPlantId]);

  useEffect(() => {
    const chosen = !typed && everySupplier.find((supplier) => supplier.id === draft.supplierId);
    if (chosen && supplierLabel(chosen) !== draft.supplier) {
      setDraft((current) => ({ ...current, supplier: supplierLabel(chosen) }));
    }
  }, [typed, everySupplier, draft.supplierId, draft.supplier]);

  useEffect(() => {
    if (matching || asked) return;
    setAsked(true);
    if (!draft.supplier) supplierField.current?.focus();
  }, [matching, asked, draft.supplier]);

  const known = draft.supplierId
    ? everySupplier.find((supplier) => supplier.id === draft.supplierId)
    : findSupplier(suppliers, draft.supplier);
  const functionalCurrency = currencyOf(companiesQuery.data, activeCompany);
  const currency = known?.currency?.trim().toUpperCase() || functionalCurrency;
  const isForeignCurrency = currency !== functionalCurrency;
  const total = draft.lines.reduce(
    (sum, line) => sum + Math.max(0, parseDecimal(line.qty_ordered)) * Math.max(0, parseDecimal(line.unit_cost)),
    0,
  );
  const convertedTotal = isForeignCurrency && validFxRate(draft.fxRate) ? total * parseDecimal(draft.fxRate) : null;
  const jobs = useMemo(() => activeRecords(workOrdersQuery.data), [workOrdersQuery.data]);
  const forOrders = [...new Set(draft.lines.map((line) => line.work_order_id.trim()).filter(Boolean))]
    .map((id) => ({ id, sale: jobs.find((job) => job.id === id)?.sales_order_id }));
  const change = (patch: Partial<OrderDraft>) => setDraft((current) => ({ ...current, ...patch }));
  const changeLine = (index: number, patch: (line: DraftLine) => Partial<DraftLine>) =>
    setDraft((current) => ({
      ...current,
      lines: current.lines.map((line, i) => (i === index ? { ...line, ...patch(line) } : line)),
    }));

  const submit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!draft.supplier.trim()) {
      pushToast({ tone: "error", title: "Please choose or enter a supplier" });
      return;
    }
    const written = (line: DraftLine) => line.item_id.trim().length > 0 || line.description.trim().length > 0;
    if (!draft.lines.some(written)) {
      pushToast({ tone: "error", title: "Add at least one line item to the purchase order" });
      return;
    }
    const unclear = draft.lines.findIndex(
      (line) => written(line) && !(validQuantity(line.qty_ordered) && validPrice(line.unit_cost)),
    );
    if (unclear >= 0) {
      pushToast({ tone: "error", title: `Check the quantity and unit cost on line ${(unclear + 1) * 10}` });
      return;
    }
    if (isForeignCurrency && draft.fxRate.trim() && !validFxRate(draft.fxRate)) {
      pushToast({ tone: "error", title: `Enter a positive exchange rate from ${currency} to ${functionalCurrency}` });
      return;
    }
    setSubmitting(true);
    try {
      const placed = await place({ ...draft, status: canApprovePo ? draft.status : "draft" }, everySupplier);
      const status = placed.status ?? draft.status;
      pushToast({
        tone: "ok",
        title: status === "draft" ? `Created Draft Purchase Order ${placed.id}` : `Issued Purchase Order ${placed.id}`,
        detail: `${countOf(placed.lines.length, "line")} for ${known ? supplierLabel(known) : draft.supplier.trim()} (${formatStatusLabel(status)}).`,
      });
      onClose(placed);
    } catch (err) {
      reportApiError("Create Purchase Order", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open
      onClose={() => onClose()}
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
              ({currency}{convertedTotal !== null ? ` · ≈ ${formatMoney(convertedTotal, functionalCurrency)} ${functionalCurrency}` : ""})
            </span>
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={() => onClose()}>
              Cancel
            </button>
            <button
              type="submit"
              form="new-po-form"
              className="btn btn-primary"
              data-testid="submit-new-po-btn"
              disabled={submitting || suppliersLoading}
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
              placeholder="Automatic"
              value={draft.id}
              onChange={(e) => change({ id: e.target.value })}
            />
          </div>
          <div className="field">
            <label htmlFor="po-supplier">Supplier</label>
            <input
              ref={supplierField}
              id="po-supplier"
              className="input"
              list="po-supplier-options"
              autoComplete="off"
              required
              value={draft.supplier}
              onChange={(e) => {
                setTyped(true);
                const matched = findSupplier(suppliers, e.target.value);
                change({
                  supplier: e.target.value,
                  supplierId: matched?.id ?? "",
                  ...(!subcontractEdited && matched ? { isSubcontract: Boolean(matched.is_subcontractor) } : {}),
                });
              }}
            />
          </div>
          {forOrders.length > 0 && (
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="po-for">For</label>
              <output id="po-for">
                {forOrders.map(({ id, sale }, index) => (
                  <span key={id}>
                    {index > 0 && " · "}
                    Work order <RecordLink kind="work_order" id={id} onOpen={() => onClose()} />
                    {sale && <> for sales order <RecordLink kind="sales_order" id={sale} onOpen={() => onClose()} /></>}
                  </span>
                ))}
              </output>
            </div>
          )}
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
            <label htmlFor="po-needed-by">Needed By</label>
            <input
              id="po-needed-by"
              type="date"
              className="input mono"
              value={draft.neededBy}
              onChange={(e) => change({ neededBy: e.target.value })}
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
          {isForeignCurrency && (
            <div className="field">
              <label htmlFor="po-fx-rate">
                Exchange Rate (1 {currency} in {functionalCurrency})
              </label>
              <input
                id="po-fx-rate"
                className="input mono num"
                data-testid="po-fx-rate-input"
                inputMode="decimal"
                placeholder="1.0000"
                value={draft.fxRate}
                onChange={(e) => change({ fxRate: e.target.value })}
              />
            </div>
          )}
          <div className="field" style={{ gridColumn: "1 / -1" }}>
            <label
              htmlFor="po-subcontract-toggle"
              style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer", fontWeight: 500 }}
            >
              <input
                id="po-subcontract-toggle"
                type="checkbox"
                data-testid="po-subcontract-toggle"
                checked={draft.isSubcontract}
                onChange={(e) => {
                  setSubcontractEdited(true);
                  change({ isSubcontract: e.target.checked });
                }}
              />
              <span>Subcontract{sapTerms ? " (Item Category L)" : ""}</span>
            </label>
          </div>
        </div>

        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", marginTop: 4 }}>
          <strong style={{ fontSize: "var(--text-sm)" }}>Line Items ({draft.lines.length})</strong>
          <button
            type="button"
            className="btn"
            data-testid="po-add-line-btn"
            onClick={() => change({ lines: [...draft.lines, blankLine()] })}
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
                    <label htmlFor={`po-line-${idx}-category`}>Line Category</label>
                    <select
                      id={`po-line-${idx}-category`}
                      className="select"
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
                    <label htmlFor={`po-line-${idx}-item`}>Part / Item Code</label>
                    <input
                      id={`po-line-${idx}-item`}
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
                                unit_cost: shownPrice(matched.standard_unit_cost_6dp) || l.unit_cost,
                              }
                            : {}),
                        }));
                      }}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`po-line-${idx}-description`}>Description</label>
                    <input
                      id={`po-line-${idx}-description`}
                      className="input"
                      placeholder="Part or supply description"
                      value={line.description}
                      onChange={(e) => changeLine(idx, () => ({ description: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`po-line-${idx}-qty`}>Quantity</label>
                    <input
                      id={`po-line-${idx}-qty`}
                      className="input mono num"
                      inputMode="decimal"
                      required
                      value={line.qty_ordered}
                      onChange={(e) => changeLine(idx, () => ({ qty_ordered: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`po-line-${idx}-unit`}>Unit</label>
                    <select
                      id={`po-line-${idx}-unit`}
                      className="select mono"
                      value={line.unit}
                      onChange={(e) => changeLine(idx, () => ({ unit: e.target.value }))}
                    >
                      {unitOptions.map(u => <option key={u.value} value={u.value}>{u.label}</option>)}
                    </select>
                  </div>
                  <div className="field">
                    <label htmlFor={`po-line-${idx}-cost`}>Unit Cost ({currency})</label>
                    <input
                      id={`po-line-${idx}-cost`}
                      className="input mono num"
                      inputMode="decimal"
                      required
                      value={line.unit_cost}
                      onChange={(e) => changeLine(idx, () => ({ unit_cost: e.target.value }))}
                    />
                  </div>
                  <div className="field">
                    <label htmlFor={`po-line-${idx}-promised`}>Supplier Promise Date</label>
                    <input
                      id={`po-line-${idx}-promised`}
                      type="date"
                      className="input mono"
                      value={line.vendor_promise_date}
                      onChange={(e) => changeLine(idx, () => ({ vendor_promise_date: e.target.value }))}
                    />
                  </div>
                  {isExpense && (
                    <>
                      <div className="field">
                        <label htmlFor={`po-line-${idx}-account`}>Expense Account</label>
                        <input
                          id={`po-line-${idx}-account`}
                          className="input mono"
                          list="po-expense-account-options"
                          placeholder="6320"
                          value={line.expense_account}
                          onChange={(e) => changeLine(idx, () => ({ expense_account: e.target.value }))}
                        />
                      </div>
                      <div className="field">
                        <label htmlFor={`po-line-${idx}-cost-center`}>Cost Center</label>
                        <input
                          id={`po-line-${idx}-cost-center`}
                          className="input mono"
                          data-testid={`po-line-cost-center-${idx}`}
                          placeholder="e.g. SHOP-CNC"
                          value={line.cost_center}
                          onChange={(e) => changeLine(idx, () => ({ cost_center: e.target.value }))}
                        />
                      </div>
                      <div className="field">
                        <label htmlFor={`po-line-${idx}-work-order`}>
                          Work Order / Job{sapTerms ? " (Account F)" : ""}
                        </label>
                        {openWorkOrders.length > 0 ? (
                          <select
                            id={`po-line-${idx}-work-order`}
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
                            id={`po-line-${idx}-work-order`}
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
        <datalist id="po-supplier-options">
          {suppliers.map((supplier) => (
            <option key={supplier.id} value={supplierLabel(supplier)} />
          ))}
        </datalist>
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
