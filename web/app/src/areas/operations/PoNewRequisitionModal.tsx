import React, { useEffect, useState } from "react";
import { ClipboardCheck } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { parseDecimal, todayIsoDate } from "../../lib/format";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  ItemRecord,
  PlantRecord,
  PurchaseRequisitionRecord,
  VendorRecord,
  WorkOrderRecord,
} from "../../types/domain";

export type ReqCategory = "stock" | "non_stock" | "service";

export interface ExtendedRequisitionRecord extends PurchaseRequisitionRecord {
  item_category?: ReqCategory | string;
  description?: string;
  expense_account?: string;
  cost_center?: string;
  work_order_id?: string;
  estimated_unit_cost?: string;
  currency?: string;
}

const UNIT_OPTIONS = ["ea", "in", "ft", "mm", "lb", "kg", "hr", "set", "pack", "gal", "l"] as const;

function addDaysIso(isoDate: string, days: number): string {
  const base = isoDate && /^\d{4}-\d{2}-\d{2}$/.test(isoDate) ? new Date(`${isoDate}T00:00:00Z`) : new Date();
  base.setUTCDate(base.getUTCDate() + days);
  return base.toISOString().slice(0, 10);
}

export interface PoNewRequisitionModalProps {
  open: boolean;
  onClose: () => void;
  activeTenant: string;
  activeCompany: string;
  defaultPlantId: string;
  defaultCurrency?: string;
  isLiveServerConnected: boolean;
  itemsList: ItemRecord[];
  vendorsList: VendorRecord[];
  plantsList: PlantRecord[];
  openWorkOrders: WorkOrderRecord[];
  onCreatedPreview: (req: ExtendedRequisitionRecord) => void;
  onInvalidate: () => Promise<void>;
  pushToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
  reportApiError: (actionLabel: string, err: unknown) => void;
}

export function PoNewRequisitionModal({
  open,
  onClose,
  activeTenant,
  activeCompany,
  defaultPlantId,
  defaultCurrency = "USD",
  isLiveServerConnected,
  itemsList,
  vendorsList,
  plantsList,
  openWorkOrders,
  onCreatedPreview,
  onInvalidate,
  pushToast,
  reportApiError,
}: PoNewRequisitionModalProps) {
  const caps = useCapabilities();
  const canCreateReq =
    !isLiveServerConnected ||
    caps.can_create_requisition ||
    caps.can_edit_planning_params ||
    caps.can_manage_procurement;
  const [reqId, setReqId] = useState("");
  const [category, setCategory] = useState<ReqCategory>("stock");
  const [itemId, setItemId] = useState("");
  const [description, setDescription] = useState("");
  const [qty, setQty] = useState("10");
  const [unit, setUnit] = useState("ea");
  const [estimatedUnitCost, setEstimatedUnitCost] = useState("");
  const [currency, setCurrency] = useState(() => (defaultCurrency || "USD").toUpperCase());
  const [neededDate, setNeededDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [plantId, setPlantId] = useState(defaultPlantId);
  const [preferredVendorId, setPreferredVendorId] = useState("");
  const [expenseAccount, setExpenseAccount] = useState("6320");
  const [costCenter, setCostCenter] = useState("");
  const [workOrderId, setWorkOrderId] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    setReqId(`PR-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`);
    setCategory("stock");
    setItemId("");
    setDescription("");
    setQty("10");
    setUnit("ea");
    setEstimatedUnitCost("");
    setCurrency((defaultCurrency || "USD").toUpperCase());
    setNeededDate(addDaysIso(todayIsoDate(), 7));
    setPlantId(defaultPlantId);
    setPreferredVendorId(vendorsList[0]?.id ?? "");
    setExpenseAccount("6320");
    setCostCenter("");
    setWorkOrderId("");
  }, [open, defaultPlantId, defaultCurrency, vendorsList]);

  const isExpense = category === "non_stock" || category === "service";

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const qtyNum = parseDecimal(qty);
    if (qtyNum <= 0) {
      pushToast({ tone: "error", title: "Quantity must be greater than zero" });
      return;
    }
    const resolvedItemId =
      itemId.trim() ||
      (category === "service"
        ? `SVC-${String(Date.now()).slice(-4)}`
        : category === "non_stock"
          ? `NS-${String(Date.now()).slice(-4)}`
          : "");
    if (!resolvedItemId) {
      pushToast({ tone: "error", title: "Enter a part code for stock requisitions" });
      return;
    }
    if (isExpense && !description.trim() && !itemId.trim()) {
      pushToast({ tone: "error", title: "Enter a description for this non-stock or service request" });
      return;
    }

    const finalId = reqId.trim() || `PR-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`;
    const cleanedCost = estimatedUnitCost.trim().replace(/[$,\s]/g, "");
    const hasValidCost = cleanedCost.length > 0 && !Number.isNaN(Number(cleanedCost)) && Number(cleanedCost) >= 0;
    const resolvedCurrency = (currency.trim() || defaultCurrency || "USD").toUpperCase();
    const payload: Record<string, unknown> = {
      id: finalId,
      company: activeCompany,
      plant_id: plantId.trim() || defaultPlantId,
      item_id: resolvedItemId,
      qty: String(qtyNum),
      unit: (unit || "ea").toLowerCase(),
      needed_date: neededDate || addDaysIso(todayIsoDate(), 7),
      status: "open",
      item_category: category,
      currency: resolvedCurrency,
      ...(hasValidCost ? { estimated_unit_cost: cleanedCost } : {}),
      ...(preferredVendorId.trim() ? { preferred_vendor_id: preferredVendorId.trim() } : {}),
      ...(description.trim() ? { description: description.trim() } : {}),
      ...(isExpense && expenseAccount.trim() ? { expense_account: expenseAccount.trim() } : {}),
      ...(costCenter.trim() ? { cost_center: costCenter.trim() } : {}),
      ...(workOrderId.trim() ? { work_order_id: workOrderId.trim() } : {}),
    };

    setSubmitting(true);
    try {
      if (isLiveServerConnected) {
        await bomcadApi.createMaster(activeTenant, "requisitions", payload);
        await onInvalidate();
      } else {
        onCreatedPreview(payload as unknown as ExtendedRequisitionRecord);
      }
      pushToast({
        tone: "ok",
        title: `Created Purchase Requisition ${finalId}`,
        detail: `${qtyNum} ${unit} · ${description.trim() || resolvedItemId}${workOrderId ? ` · Job ${workOrderId}` : ""}.`,
      });
      onClose();
    } catch (err) {
      reportApiError("Create Purchase Requisition", err);
    } finally {
      setSubmitting(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="New Purchase Requisition"
      subtitle="Request stock parts, non-stock supplies (Item Cat N), or outside services ready to convert into a PO."
      variant="modal"
      width="md"
      testId="new-requisition-modal"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="new-requisition-form"
            className="btn btn-primary"
            data-testid="submit-new-requisition-btn"
            disabled={submitting || !canCreateReq}
            title={!canCreateReq ? "Requires requisition or procurement capability" : undefined}
          >
            <ClipboardCheck size={13} />
            <span>{submitting ? "Creating…" : "Create Requisition"}</span>
          </button>
        </div>
      }
    >
      <form id="new-requisition-form" onSubmit={(e) => void handleSubmit(e)} className="form-grid">
        <div className="field">
          <label htmlFor="new-req-id">Requisition #</label>
          <input
            id="new-req-id"
            className="input mono"
            required
            value={reqId}
            onChange={(e) => setReqId(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-category">Category</label>
          <select
            id="new-req-category"
            className="select"
            data-testid="new-req-category"
            value={category}
            onChange={(e) => {
              const next = e.target.value as ReqCategory;
              setCategory(next);
              if (next === "service") setExpenseAccount("5200");
              else if (next === "non_stock") setExpenseAccount("6320");
            }}
          >
            <option value="stock">Stock (Inventory)</option>
            <option value="non_stock">Non-Stock (Item Cat N)</option>
            <option value="service">Service / Outside Process</option>
          </select>
        </div>
        <div className="field">
          <label htmlFor="new-req-item">{isExpense ? "Item / Catalog Code (optional)" : "Part ID"}</label>
          <input
            id="new-req-item"
            className="input mono"
            list="inv-part-options"
            required={!isExpense}
            placeholder={isExpense ? "e.g. TOOL-CARBIDE-01" : "Choose or enter part ID"}
            value={itemId}
            onChange={(e) => {
              const val = e.target.value;
              setItemId(val);
              const matched = itemsList.find((it) => it.id === val || it.sku === val);
              if (matched) {
                setDescription(matched.name);
                setUnit(matched.base_unit || "ea");
                if (parseDecimal(matched.standard_unit_cost_6dp) > 0) {
                  setEstimatedUnitCost(matched.standard_unit_cost_6dp);
                }
              }
            }}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-desc">Description</label>
          <input
            id="new-req-desc"
            className="input"
            data-testid="new-req-description"
            required={isExpense}
            placeholder={isExpense ? "e.g. Custom carbide end mills for Job WO-102" : "Part description"}
            value={description}
            onChange={(e) => setDescription(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-qty">Quantity</label>
          <input
            id="new-req-qty"
            className="input mono num"
            data-testid="new-req-qty"
            required
            value={qty}
            onChange={(e) => setQty(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-unit">Unit</label>
          <select
            id="new-req-unit"
            className="select mono"
            value={unit}
            onChange={(e) => setUnit(e.target.value)}
          >
            {UNIT_OPTIONS.map((u) => (
              <option key={u} value={u}>
                {u}
              </option>
            ))}
          </select>
        </div>
        <div className="field">
          <label htmlFor="new-req-unit-cost">Estimated Unit Cost</label>
          <input
            id="new-req-unit-cost"
            className="input mono num"
            data-testid="new-req-unit-cost"
            placeholder={isExpense ? "e.g. 85.00 (carried onto PO)" : "e.g. 24.50"}
            value={estimatedUnitCost}
            onChange={(e) => setEstimatedUnitCost(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-currency">Currency</label>
          <input
            id="new-req-currency"
            className="input mono"
            data-testid="new-req-currency"
            maxLength={3}
            placeholder={defaultCurrency || "USD"}
            value={currency}
            onChange={(e) => setCurrency(e.target.value.toUpperCase())}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-needed">Needed By</label>
          <input
            id="new-req-needed"
            type="date"
            className="input mono"
            data-testid="new-req-needed-date"
            required
            value={neededDate}
            onChange={(e) => setNeededDate(e.target.value)}
          />
        </div>
        <div className="field">
          <label htmlFor="new-req-plant">Location / Plant</label>
          {plantsList.length > 0 ? (
            <select
              id="new-req-plant"
              className="select mono"
              value={plantId}
              onChange={(e) => setPlantId(e.target.value)}
            >
              {plantsList.map((p) => (
                <option key={p.plant_id} value={p.plant_id}>
                  {p.name} ({p.plant_id})
                </option>
              ))}
            </select>
          ) : (
            <input
              id="new-req-plant"
              className="input mono"
              value={plantId}
              onChange={(e) => setPlantId(e.target.value)}
            />
          )}
        </div>
        <div className="field" style={{ gridColumn: "1 / -1" }}>
          <label htmlFor="new-req-vendor">Preferred Supplier (optional)</label>
          {vendorsList.length > 0 ? (
            <select
              id="new-req-vendor"
              className="select"
              value={preferredVendorId}
              onChange={(e) => {
                const vid = e.target.value;
                setPreferredVendorId(vid);
                const vend = vendorsList.find((v) => v.id === vid);
                if (vend?.currency?.trim()) {
                  setCurrency(vend.currency.trim().toUpperCase());
                }
              }}
            >
              <option value="">Any approved supplier…</option>
              {vendorsList.map((v) => (
                <option key={v.id} value={v.id}>
                  {v.name} ({v.code || v.id})
                </option>
              ))}
            </select>
          ) : (
            <input
              id="new-req-vendor"
              className="input mono"
              placeholder="Optional vendor ID"
              value={preferredVendorId}
              onChange={(e) => {
                const vid = e.target.value;
                setPreferredVendorId(vid);
                const vend = vendorsList.find((v) => v.id === vid);
                if (vend?.currency?.trim()) {
                  setCurrency(vend.currency.trim().toUpperCase());
                }
              }}
            />
          )}
        </div>

        {isExpense && (
          <>
            <div className="field">
              <label htmlFor="new-req-expense">Expense Account</label>
              <input
                id="new-req-expense"
                className="input mono"
                data-testid="new-req-expense-account"
                list="po-expense-account-options"
                value={expenseAccount}
                onChange={(e) => setExpenseAccount(e.target.value)}
                placeholder="6320"
              />
            </div>
            <div className="field">
              <label htmlFor="new-req-cc">Cost Center</label>
              <input
                id="new-req-cc"
                className="input mono"
                data-testid="new-req-cost-center"
                value={costCenter}
                onChange={(e) => setCostCenter(e.target.value)}
                placeholder="e.g. SHOP-CNC"
              />
            </div>
            <div className="field" style={{ gridColumn: "1 / -1" }}>
              <label htmlFor="new-req-wo">Work Order / Job (Account F — optional)</label>
              {openWorkOrders.length > 0 ? (
                <select
                  id="new-req-wo"
                  className="select mono"
                  data-testid="new-req-work-order"
                  value={workOrderId}
                  onChange={(e) => setWorkOrderId(e.target.value)}
                >
                  <option value="">None (overhead / cost center)</option>
                  {openWorkOrders.map((wo) => (
                    <option key={wo.id} value={wo.id}>
                      {wo.id} · {wo.item_id} (Due {wo.due_date})
                    </option>
                  ))}
                </select>
              ) : (
                <input
                  id="new-req-wo"
                  className="input mono"
                  data-testid="new-req-work-order"
                  placeholder="Optional Work Order ID (e.g. WO-8821)"
                  value={workOrderId}
                  onChange={(e) => setWorkOrderId(e.target.value)}
                />
              )}
            </div>
          </>
        )}
      </form>
    </DrawerModal>
  );
}
