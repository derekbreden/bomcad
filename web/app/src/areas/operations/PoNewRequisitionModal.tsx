import React, { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ChevronDown, ClipboardCheck, Package, ReceiptText } from "lucide-react";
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
type PrMode = "stock" | "non_stock";
type PrUrgency = "routine" | "urgent" | "line_down";

export interface CoaAccountOption {
  code: string;
  name: string;
  accountType: string;
  role: string;
  parentCode?: string;
  isHeader?: boolean;
}

const PREVIEW_EXPENSE_ACCOUNTS: CoaAccountOption[] = [
  { code: "6200", name: "Tooling & Consumables", accountType: "expense", role: "supplies" },
  { code: "6100", name: "Shop Operations & Utilities", accountType: "expense", role: "operating" },
  { code: "6300", name: "Equipment Maintenance & MRO", accountType: "expense", role: "maintenance" },
  { code: "6500", name: "General & Admin Expense", accountType: "expense", role: "admin" },
];

function parseActiveCoaAccounts(
  rawAccounts: Array<Record<string, unknown>> | undefined,
): CoaAccountOption[] {
  if (!Array.isArray(rawAccounts) || rawAccounts.length === 0) return [];
  const active: CoaAccountOption[] = [];
  for (const raw of rawAccounts) {
    if (!raw || typeof raw !== "object") continue;
    if (raw.is_active === false || raw.active === false) continue;
    const code = String(raw.code ?? "").trim();
    if (!code) continue;
    const name = String(raw.name ?? code).trim();
    const accountType = String(raw.account_type ?? raw.kind ?? "").trim().toLowerCase();
    const role = String(raw.role ?? "").trim().toLowerCase();
    const parentCode = String(raw.parent_code ?? raw.parentCode ?? "").trim() || undefined;
    const isHeader =
      raw.is_header === true ||
      raw.is_group === true ||
      raw.is_summary === true ||
      raw.isHeader === true ||
      raw.isGroup === true;
    active.push({ code, name, accountType, role, parentCode, isHeader });
  }
  return active;
}

function extractCoaExpenseOptions(
  rawAccounts: Array<Record<string, unknown>> | undefined,
): CoaAccountOption[] {
  const active = parseActiveCoaAccounts(rawAccounts);
  if (active.length === 0) return [];
  const expenseLike = active.filter(
    (a) =>
      a.accountType === "expense" ||
      a.accountType === "cogs" ||
      a.role.includes("expense") ||
      a.role.includes("supplies") ||
      a.role.includes("tooling") ||
      a.role.includes("cogs") ||
      a.code.startsWith("5") ||
      a.code.startsWith("6"),
  );
  const pool = expenseLike.length > 0 ? expenseLike : active;
  return pool.sort((a, b) => a.code.localeCompare(b.code, undefined, { numeric: true }));
}

const EXCLUDED_DEFAULT_EXPENSE_RE =
  /direct\s*labor|labor\s*applied|overhead\s*applied|absorption/i;

const SUMMARY_EXPENSE_NAME_RE =
  /^(?:(?:total\s+|farm\s+|shop\s+overhead\s*(?:&|and)\s*)?operating(?:\s*(?:&|and)\s*financial)?\s+expenses?|(?:total\s+)?expenses?)$/i;

const NON_MRO_ROLE_RE = /payroll|depreciation|variance|fx_|interest|cogs|cost_absorption/i;

function isExcludedDefaultExpenseAccount(opt: CoaAccountOption): boolean {
  if (opt.code.trim() === "5200") return true;
  return EXCLUDED_DEFAULT_EXPENSE_RE.test(`${opt.role} ${opt.name}`);
}

function isSummaryExpenseAccount(opt: CoaAccountOption, parentCodes: Set<string>): boolean {
  const code = opt.code.trim();
  if (opt.isHeader) return true;
  if (parentCodes.has(code)) return true;
  if (/000$/.test(code)) return true;
  return SUMMARY_EXPENSE_NAME_RE.test(opt.name.trim());
}

function pickPreferredExpenseAccount(pool: CoaAccountOption[]): CoaAccountOption | undefined {
  const isExpenseOrUntyped = (opt: CoaAccountOption) =>
    opt.accountType === "expense" || opt.accountType === "";
  const isNonMro = (opt: CoaAccountOption) =>
    opt.accountType === "cogs" || NON_MRO_ROLE_RE.test(opt.role);

  const suppliesOrMro = pool.find((opt) => {
    if (!isExpenseOrUntyped(opt) || isNonMro(opt)) return false;
    const hay = `${opt.role} ${opt.name}`.toLowerCase();
    return (
      hay.includes("supplies") ||
      hay.includes("tooling") ||
      hay.includes("consumable") ||
      hay.includes("mro") ||
      hay.includes("office")
    );
  });
  if (suppliesOrMro) return suppliesOrMro;

  const maintenanceOrShop = pool.find((opt) => {
    if (!isExpenseOrUntyped(opt) || isNonMro(opt)) return false;
    const hay = `${opt.role} ${opt.name}`.toLowerCase();
    return (
      hay.includes("maintenance") ||
      hay.includes("repair") ||
      hay.includes("purchasing") ||
      hay.includes("shop")
    );
  });
  if (maintenanceOrShop) return maintenanceOrShop;

  const operatingSixSeries = pool.find(
    (opt) =>
      opt.accountType === "expense" &&
      !isNonMro(opt) &&
      /^6\d+$/.test(opt.code.trim()),
  );
  if (operatingSixSeries) return operatingSixSeries;

  const operatingExpense = pool.find(
    (opt) =>
      opt.accountType === "expense" &&
      (opt.role.includes("operating") ||
        opt.role.includes("expense") ||
        opt.role.includes("admin") ||
        opt.code.trim().startsWith("6")),
  );
  if (operatingExpense) return operatingExpense;

  return pool.find((opt) => opt.accountType === "expense");
}

function selectDefaultExpenseAccount(options: CoaAccountOption[]): string {
  if (options.length === 0) return "";
  const eligible = options.filter((opt) => !isExcludedDefaultExpenseAccount(opt));
  if (eligible.length === 0) return "";

  const parentCodes = new Set(
    options
      .map((opt) => opt.parentCode?.trim())
      .filter((code): code is string => Boolean(code)),
  );
  const leafEligible = eligible.filter((opt) => !isSummaryExpenseAccount(opt, parentCodes));
  if (leafEligible.length > 0) {
    const leafMatch = pickPreferredExpenseAccount(leafEligible);
    if (leafMatch) return leafMatch.code;
  }

  return pickPreferredExpenseAccount(eligible)?.code ?? "";
}

const COMPACT_FIELD_STYLE: React.CSSProperties = { gap: 2, minWidth: 0 };
const FULL_WIDTH_FIELD_STYLE: React.CSSProperties = {
  ...COMPACT_FIELD_STYLE,
  gridColumn: "1 / -1",
};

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

const URGENCY_OPTIONS: Array<{ value: PrUrgency; label: string }> = [
  { value: "routine", label: "Routine" },
  { value: "urgent", label: "Urgent" },
  { value: "line_down", label: "Line Down" },
];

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
  initialMode?: PrMode;
  isLiveServerConnected: boolean;
  itemsList: ItemRecord[];
  vendorsList: VendorRecord[];
  plantsList: PlantRecord[];
  openWorkOrders: WorkOrderRecord[];
  coaAccounts?: Array<Record<string, unknown>>;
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
  initialMode = "stock",
  isLiveServerConnected,
  itemsList,
  vendorsList,
  plantsList,
  openWorkOrders,
  coaAccounts,
  onCreatedPreview,
  onInvalidate,
  pushToast,
  reportApiError,
}: PoNewRequisitionModalProps) {
  const caps = useCapabilities();
  const [prMode, setPrMode] = useState<PrMode>(initialMode);
  const canCreateReq =
    !isLiveServerConnected ||
    caps.can_create_requisition ||
    caps.can_edit_planning_params ||
    caps.can_manage_procurement ||
    caps.is_admin ||
    (prMode === "non_stock" && caps.can_edit_engineering_master);

  const accountsQuery = useQuery({
    queryKey: ["master-accounts", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listAccounts(activeTenant, activeCompany),
    enabled: open && isLiveServerConnected && Boolean(activeTenant) && !coaAccounts,
    retry: false,
  });

  const allCoaAccountOptions = useMemo<CoaAccountOption[]>(() => {
    const parsed = parseActiveCoaAccounts(coaAccounts ?? accountsQuery.data?.accounts);
    if (parsed.length > 0) return parsed;
    return isLiveServerConnected ? [] : PREVIEW_EXPENSE_ACCOUNTS;
  }, [coaAccounts, accountsQuery.data, isLiveServerConnected]);

  const expenseAccountOptions = useMemo<CoaAccountOption[]>(() => {
    const raw = coaAccounts ?? accountsQuery.data?.accounts;
    const derived = extractCoaExpenseOptions(raw);
    if (derived.length > 0) return derived;
    return isLiveServerConnected ? [] : PREVIEW_EXPENSE_ACCOUNTS;
  }, [coaAccounts, accountsQuery.data, isLiveServerConnected]);

  const defaultExpenseAccount = useMemo(
    () => selectDefaultExpenseAccount(expenseAccountOptions),
    [expenseAccountOptions],
  );
  const sortedPlantsList = useMemo(
    () =>
      [...plantsList].sort((a, b) =>
        String(a.plant_id ?? "").localeCompare(String(b.plant_id ?? ""), undefined, {
          numeric: true,
          sensitivity: "base",
        }),
      ),
    [plantsList],
  );
  const resolvedDefaultPlantId = useMemo(() => {
    if (defaultPlantId && sortedPlantsList.some((p) => p.plant_id === defaultPlantId)) {
      return defaultPlantId;
    }
    return sortedPlantsList[0]?.plant_id ?? defaultPlantId;
  }, [defaultPlantId, sortedPlantsList]);
  const expenseAccountTouchedRef = useRef(false);

  const [reqId, setReqId] = useState("");
  const [category, setCategory] = useState<ReqCategory>("stock");
  const [itemId, setItemId] = useState("");
  const [description, setDescription] = useState("");
  const [qty, setQty] = useState("10");
  const [unit, setUnit] = useState("ea");
  const [estimatedUnitCost, setEstimatedUnitCost] = useState("");
  const [currency, setCurrency] = useState(() => (defaultCurrency || "USD").toUpperCase());
  const [neededDate, setNeededDate] = useState(() => addDaysIso(todayIsoDate(), 7));
  const [plantId, setPlantId] = useState(resolvedDefaultPlantId);
  const [preferredVendorId, setPreferredVendorId] = useState("");
  const [expenseAccount, setExpenseAccount] = useState(() => defaultExpenseAccount);
  const [costCenter, setCostCenter] = useState("");
  const [workOrderId, setWorkOrderId] = useState("");
  const [urgency, setUrgency] = useState<PrUrgency>("routine");
  const [justification, setJustification] = useState("");
  const [useOneTimeVendor, setUseOneTimeVendor] = useState(false);
  const [otvVendorName, setOtvVendorName] = useState("");
  const [otvEmail, setOtvEmail] = useState("");
  const [otvTaxId, setOtvTaxId] = useState("");
  const [otvJustification, setOtvJustification] = useState("");
  const [submitting, setSubmitting] = useState(false);

  useEffect(() => {
    if (!open) return;
    expenseAccountTouchedRef.current = false;
    setPrMode(initialMode);
    setReqId(`PR-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`);
    setCategory(initialMode === "non_stock" ? "non_stock" : "stock");
    setItemId("");
    setDescription("");
    setQty(initialMode === "non_stock" ? "1" : "10");
    setUnit("ea");
    setEstimatedUnitCost("");
    setCurrency((defaultCurrency || "USD").toUpperCase());
    setNeededDate(addDaysIso(todayIsoDate(), 7));
    setPlantId(resolvedDefaultPlantId);
    setPreferredVendorId("");
    setExpenseAccount(defaultExpenseAccount);
    setCostCenter("");
    setWorkOrderId("");
    setUrgency("routine");
    setJustification("");
    setUseOneTimeVendor(false);
    setOtvVendorName("");
    setOtvEmail("");
    setOtvTaxId("");
    setOtvJustification("");
    // eslint-disable-next-line react-hooks/exhaustive-deps
  }, [open, initialMode, resolvedDefaultPlantId, defaultCurrency]);

  useEffect(() => {
    if (!open || expenseAccountTouchedRef.current) return;
    if (defaultExpenseAccount && expenseAccount !== defaultExpenseAccount) {
      setExpenseAccount(defaultExpenseAccount);
    }
  }, [open, defaultExpenseAccount, expenseAccount]);

  const isNonStockMode = prMode === "non_stock";
  const isExpense = isNonStockMode || category === "non_stock" || category === "service";

  const selectedExpenseAccountOption = useMemo(() => {
    const code = expenseAccount.trim();
    if (!code) return null;
    const lower = code.toLowerCase();
    return (
      expenseAccountOptions.find((opt) => opt.code.toLowerCase() === lower) ??
      allCoaAccountOptions.find((opt) => opt.code.toLowerCase() === lower) ??
      null
    );
  }, [expenseAccount, expenseAccountOptions, allCoaAccountOptions]);

  const contentRef = useRef<HTMLDivElement | null>(null);
  const [hasMoreBelow, setHasMoreBelow] = useState(false);

  const updateScrollCue = useCallback(() => {
    const scrollEl = contentRef.current?.closest(".modal-body") as HTMLElement | null;
    if (!scrollEl) {
      setHasMoreBelow(false);
      return;
    }
    const remaining = scrollEl.scrollHeight - scrollEl.scrollTop - scrollEl.clientHeight;
    setHasMoreBelow(remaining > 6);
  }, []);

  useEffect(() => {
    if (!open) {
      setHasMoreBelow(false);
      return;
    }
    const contentEl = contentRef.current;
    const scrollEl = contentEl?.closest(".modal-body") as HTMLElement | null;
    updateScrollCue();
    if (!scrollEl) return;

    scrollEl.addEventListener("scroll", updateScrollCue, { passive: true });
    window.addEventListener("resize", updateScrollCue);
    let observer: ResizeObserver | undefined;
    if (typeof ResizeObserver !== "undefined") {
      observer = new ResizeObserver(updateScrollCue);
      observer.observe(scrollEl);
      if (contentEl) observer.observe(contentEl);
    }
    return () => {
      scrollEl.removeEventListener("scroll", updateScrollCue);
      window.removeEventListener("resize", updateScrollCue);
      observer?.disconnect();
    };
  }, [open, prMode, useOneTimeVendor, selectedExpenseAccountOption, updateScrollCue]);

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    const qtyNum = parseDecimal(qty);
    if (qtyNum <= 0) {
      pushToast({ tone: "error", title: "Quantity must be greater than zero" });
      return;
    }

    const cleanedCost = estimatedUnitCost.trim().replace(/[$,\s]/g, "");
    const costNum = cleanedCost.length > 0 ? Number(cleanedCost) : Number.NaN;
    const hasValidCost = Number.isFinite(costNum) && costNum >= 0;
    const resolvedCurrency = (currency.trim() || defaultCurrency || "USD").toUpperCase();

    if (isNonStockMode) {
      if (!description.trim()) {
        pushToast({ tone: "error", title: "Enter a description for this non-stock requisition" });
        return;
      }
      if (!Number.isFinite(costNum) || costNum <= 0) {
        pushToast({ tone: "error", title: "Estimated unit cost must be greater than zero for non-stock requisitions" });
        return;
      }
      if (!expenseAccount.trim()) {
        pushToast({ tone: "error", title: "Enter an active Chart of Accounts expense code" });
        return;
      }
      if (useOneTimeVendor && !otvVendorName.trim()) {
        pushToast({ tone: "error", title: "Enter the one-time vendor name" });
        return;
      }

      const combinedJustification = justification.trim() || otvJustification.trim();
      const nonStockPayload: Record<string, unknown> = {
        company: activeCompany,
        plant_id: plantId.trim() || defaultPlantId,
        description: description.trim(),
        quantity: String(qtyNum),
        unit: (unit || "ea").toUpperCase(),
        estimated_unit_cost: cleanedCost,
        needed_by_date: neededDate || addDaysIso(todayIsoDate(), 7),
        expense_account: expenseAccount.trim(),
        currency: resolvedCurrency,
        urgency,
        ...(costCenter.trim() ? { cost_center: costCenter.trim() } : {}),
        ...(workOrderId.trim() ? { work_order_id: workOrderId.trim() } : {}),
        ...(combinedJustification ? { justification: combinedJustification } : {}),
        ...(useOneTimeVendor
          ? {
              one_time_vendor: {
                vendor_name: otvVendorName.trim(),
                ...(otvEmail.trim() ? { email: otvEmail.trim() } : {}),
                ...(otvTaxId.trim() ? { tax_id: otvTaxId.trim() } : {}),
                ...(otvJustification.trim() ? { notes: otvJustification.trim() } : {}),
              },
            }
          : preferredVendorId.trim()
            ? { preferred_vendor_id: preferredVendorId.trim() }
            : {}),
      };

      setSubmitting(true);
      try {
        if (isLiveServerConnected) {
          const res = await bomcadApi.createNonStockRequisition(activeTenant, nonStockPayload);
          await onInvalidate();
          const createdPr =
            res.requisition && typeof res.requisition === "object"
              ? (res.requisition as Record<string, unknown>)
              : null;
          const createdOtv =
            res.one_time_vendor_request && typeof res.one_time_vendor_request === "object"
              ? (res.one_time_vendor_request as Record<string, unknown>)
              : null;
          const createdId = String(createdPr?.id ?? "PR-NS");
          const otvId = createdOtv?.id ? String(createdOtv.id) : "";
          pushToast({
            tone: "ok",
            title: `Created Non-Stock Requisition ${createdId}`,
            detail: otvId
              ? `${qtyNum} ${unit} · Acct ${expenseAccount.trim()} · Pending one-time vendor ${otvId}.`
              : `${qtyNum} ${unit} · Acct ${expenseAccount.trim()}${workOrderId ? ` · Job ${workOrderId}` : ""}.`,
          });
        } else {
          const previewId = `PR-NS-${String(Date.now()).slice(-4)}`;
          onCreatedPreview({
            id: previewId,
            company: activeCompany,
            plant_id: plantId.trim() || defaultPlantId,
            item_id: "NON-STOCK",
            qty: String(qtyNum),
            unit: (unit || "ea").toLowerCase(),
            needed_date: neededDate || addDaysIso(todayIsoDate(), 7),
            status: "open",
            item_category: "non_stock",
            description: description.trim(),
            expense_account: expenseAccount.trim(),
            cost_center: costCenter.trim() || undefined,
            work_order_id: workOrderId.trim() || undefined,
            estimated_unit_cost: cleanedCost,
            currency: resolvedCurrency,
            preferred_vendor_id: useOneTimeVendor ? undefined : preferredVendorId.trim() || undefined,
          });
          pushToast({
            tone: "ok",
            title: `Created Non-Stock Requisition ${previewId}`,
            detail: `${qtyNum} ${unit} · ${description.trim()}.`,
          });
        }
        onClose();
      } catch (err) {
        reportApiError("Create Non-Stock Requisition", err);
      } finally {
        setSubmitting(false);
      }
      return;
    }

    const resolvedItemId = itemId.trim();
    if (!resolvedItemId) {
      pushToast({ tone: "error", title: "Enter a part code for stock requisitions" });
      return;
    }

    const finalId = reqId.trim() || `PR-${new Date().getFullYear()}-${String(Date.now()).slice(-4)}`;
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
      title={isNonStockMode ? "Non-Stock / Direct-Expense Requisition" : "New Purchase Requisition"}
      subtitle={
        isNonStockMode
          ? "Direct-expense tooling, supplies, or services with CoA validation."
          : "Request catalog inventory parts for buyer purchase order conversion."
      }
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
            title={!canCreateReq ? "Requires requisition, planning, engineering, or procurement capability" : undefined}
          >
            <ClipboardCheck size={13} />
            <span>
              {submitting
                ? "Creating…"
                : isNonStockMode
                  ? "Submit Non-Stock Requisition"
                  : "Create Requisition"}
            </span>
          </button>
        </div>
      }
    >
      <div ref={contentRef} style={{ margin: "-4px 0" }}>
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <div
            className="segmented"
            role="group"
            aria-label="Requisition type"
            style={{ width: "100%" }}
          >
            <button
              type="button"
              className={!isNonStockMode ? "active" : ""}
              data-testid="pr-mode-stock-btn"
              style={{ flex: 1, justifyContent: "center" }}
              onClick={() => {
                setPrMode("stock");
                setCategory("stock");
                setUseOneTimeVendor(false);
              }}
            >
              <Package size={12} />
              <span>Stock Item PR</span>
            </button>
            <button
              type="button"
              className={isNonStockMode ? "active" : ""}
              data-testid="pr-mode-non-stock-btn"
              style={{ flex: 1, justifyContent: "center" }}
              onClick={() => {
                setPrMode("non_stock");
                setCategory("non_stock");
              }}
            >
              <ReceiptText size={12} />
              <span>Non-Stock / Direct Expense</span>
            </button>
          </div>

          <form
            id="new-requisition-form"
            onSubmit={(e) => void handleSubmit(e)}
            className="form-grid"
            style={{ rowGap: 7, columnGap: 10 }}
          >
            {!isNonStockMode && (
              <>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-id">Requisition #</label>
                  <input
                    id="new-req-id"
                    className="input mono"
                    required
                    value={reqId}
                    onChange={(e) => setReqId(e.target.value)}
                  />
                </div>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-item">Part ID</label>
                  <input
                    id="new-req-item"
                    className="input mono"
                    list="req-part-options"
                    required
                    placeholder="Choose or enter part ID"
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
              </>
            )}

            <div className="field" style={FULL_WIDTH_FIELD_STYLE}>
              <label htmlFor="new-req-desc">Description</label>
              <input
                id="new-req-desc"
                className="input"
                data-testid="new-req-description"
                required={isNonStockMode}
                placeholder={
                  isNonStockMode
                    ? "e.g. Custom carbide end mills or outside heat treat for Job WO-102"
                    : "Part description"
                }
                value={description}
                onChange={(e) => setDescription(e.target.value)}
              />
            </div>

            <div className="field" style={COMPACT_FIELD_STYLE}>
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
            <div className="field" style={COMPACT_FIELD_STYLE}>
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
            <div className="field" style={COMPACT_FIELD_STYLE}>
              <label htmlFor="new-req-unit-cost">
                {isNonStockMode ? "Estimated Unit Cost (required)" : "Estimated Unit Cost"}
              </label>
              <input
                id="new-req-unit-cost"
                className="input mono num"
                data-testid="new-req-unit-cost"
                required={isNonStockMode}
                placeholder={isNonStockMode ? "e.g. 85.00" : "e.g. 24.50"}
                value={estimatedUnitCost}
                onChange={(e) => setEstimatedUnitCost(e.target.value)}
              />
            </div>
            <div className="field" style={COMPACT_FIELD_STYLE}>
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
            <div className="field" style={COMPACT_FIELD_STYLE}>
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
            <div className="field" style={COMPACT_FIELD_STYLE}>
              <label htmlFor="new-req-plant">Location / Plant</label>
              {sortedPlantsList.length > 0 ? (
                <select
                  id="new-req-plant"
                  className="select"
                  style={{ width: "100%" }}
                  value={plantId}
                  onChange={(e) => setPlantId(e.target.value)}
                >
                  {sortedPlantsList.map((p) => (
                    <option key={p.plant_id} value={p.plant_id}>
                      {p.name && p.name !== p.plant_id ? `${p.plant_id} — ${p.name}` : p.plant_id}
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

            {isNonStockMode && (
              <>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-expense">Expense Account (CoA)</label>
                  <input
                    id="new-req-expense"
                    className="input mono"
                    data-testid="new-req-expense-account"
                    list="req-expense-account-options"
                    required
                    value={expenseAccount}
                    onChange={(e) => {
                      expenseAccountTouchedRef.current = true;
                      setExpenseAccount(e.target.value);
                    }}
                    placeholder={defaultExpenseAccount || "Select expense account"}
                  />
                  {selectedExpenseAccountOption && (
                    <span
                      data-testid="new-req-expense-account-name"
                      style={{
                        fontSize: "var(--text-xs)",
                        color: "var(--text-secondary)",
                        lineHeight: 1.25,
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                      title={`${selectedExpenseAccountOption.code} — ${selectedExpenseAccountOption.name}`}
                    >
                      {selectedExpenseAccountOption.code} — {selectedExpenseAccountOption.name}
                    </span>
                  )}
                </div>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-cc">Cost Center (optional)</label>
                  <input
                    id="new-req-cc"
                    className="input mono"
                    data-testid="new-req-cost-center"
                    value={costCenter}
                    onChange={(e) => setCostCenter(e.target.value)}
                    placeholder="e.g. SHOP-CNC"
                  />
                </div>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-wo">Work Order / Job (optional)</label>
                  {openWorkOrders.length > 0 ? (
                    <select
                      id="new-req-wo"
                      className="select mono"
                      data-testid="new-req-work-order"
                      value={workOrderId}
                      onChange={(e) => setWorkOrderId(e.target.value)}
                    >
                      <option value="">None — direct expense</option>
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
                      placeholder="e.g. WO-8821"
                      value={workOrderId}
                      onChange={(e) => setWorkOrderId(e.target.value)}
                    />
                  )}
                </div>
                <div className="field" style={COMPACT_FIELD_STYLE}>
                  <label htmlFor="new-req-urgency">Urgency</label>
                  <select
                    id="new-req-urgency"
                    className="select"
                    data-testid="new-req-urgency"
                    value={urgency}
                    onChange={(e) => setUrgency(e.target.value as PrUrgency)}
                  >
                    {URGENCY_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field" style={FULL_WIDTH_FIELD_STYLE}>
                  <label htmlFor="new-req-justification">Business Justification (optional)</label>
                  <input
                    id="new-req-justification"
                    className="input"
                    data-testid="new-req-justification"
                    placeholder="e.g. Replacement tooling needed to hold bore tolerance on Job WO-102"
                    value={justification}
                    onChange={(e) => setJustification(e.target.value)}
                  />
                </div>
              </>
            )}

            <div className="field" style={FULL_WIDTH_FIELD_STYLE}>
              <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8 }}>
                <label htmlFor="new-req-vendor">
                  {useOneTimeVendor ? "One-Time Vendor Request" : "Preferred Supplier (optional)"}
                </label>
                {isNonStockMode && (
                  <label
                    style={{
                      display: "inline-flex",
                      alignItems: "center",
                      gap: 6,
                      fontSize: "var(--text-xs)",
                      fontWeight: 500,
                      cursor: "pointer",
                    }}
                  >
                    <input
                      type="checkbox"
                      checked={useOneTimeVendor}
                      onChange={(e) => setUseOneTimeVendor(e.target.checked)}
                      data-testid="new-req-otv-toggle"
                    />
                    <span>Request One-Time Vendor</span>
                  </label>
                )}
              </div>

              {!useOneTimeVendor ? (
                vendorsList.length > 0 ? (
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
                    <option value="">— Optional: select supplier —</option>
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
                )
              ) : (
                <div
                  data-testid="new-req-otv-fields"
                  style={{
                    display: "grid",
                    gridTemplateColumns: "1fr 1fr",
                    gap: 8,
                    padding: 10,
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    background: "var(--bg-panel)",
                    marginTop: 2,
                  }}
                >
                  <div className="field" style={FULL_WIDTH_FIELD_STYLE}>
                    <label htmlFor="otv-vendor-name">Vendor Legal Name</label>
                    <input
                      id="otv-vendor-name"
                      className="input"
                      required
                      placeholder="e.g. Specialty Carbide Grinding LLC"
                      value={otvVendorName}
                      onChange={(e) => setOtvVendorName(e.target.value)}
                      data-testid="new-req-otv-vendor-name"
                    />
                  </div>
                  <div className="field" style={COMPACT_FIELD_STYLE}>
                    <label htmlFor="otv-email">Vendor Email</label>
                    <input
                      id="otv-email"
                      type="email"
                      className="input"
                      placeholder="orders@vendor.com"
                      value={otvEmail}
                      onChange={(e) => setOtvEmail(e.target.value)}
                      data-testid="new-req-otv-email"
                    />
                  </div>
                  <div className="field" style={COMPACT_FIELD_STYLE}>
                    <label htmlFor="otv-tax-id">Tax ID / EIN</label>
                    <input
                      id="otv-tax-id"
                      className="input mono"
                      placeholder="e.g. 47-1234567"
                      value={otvTaxId}
                      onChange={(e) => setOtvTaxId(e.target.value)}
                      data-testid="new-req-otv-tax-id"
                    />
                  </div>
                  <div className="field" style={FULL_WIDTH_FIELD_STYLE}>
                    <label htmlFor="otv-justification">One-Time Vendor Justification</label>
                    <input
                      id="otv-justification"
                      className="input"
                      placeholder="Sole local source for emergency grind turnaround"
                      value={otvJustification}
                      onChange={(e) => setOtvJustification(e.target.value)}
                      data-testid="new-req-otv-justification"
                    />
                  </div>
                </div>
              )}
            </div>
            <datalist id="req-expense-account-options" data-testid="new-req-expense-datalist">
              {expenseAccountOptions.map((acct) => (
                <option key={acct.code} value={acct.code}>
                  {acct.code} — {acct.name}
                </option>
              ))}
            </datalist>
            <datalist id="req-part-options">
              {itemsList.map((it) => (
                <option key={it.id} value={it.id}>
                  {it.name}
                </option>
              ))}
            </datalist>
          </form>
        </div>
        {hasMoreBelow && (
          <div
            data-testid="new-req-scroll-cue"
            aria-hidden="true"
            style={{
              position: "sticky",
              bottom: 0,
              height: 0,
              overflow: "visible",
              pointerEvents: "none",
              zIndex: 2,
            }}
          >
            <div
              style={{
                position: "absolute",
                left: 0,
                right: 0,
                bottom: 0,
                padding: "16px 0 4px",
                background: "linear-gradient(to bottom, transparent, var(--bg-elevated) 72%)",
                display: "flex",
                justifyContent: "center",
                alignItems: "flex-end",
              }}
            >
              <span
                style={{
                  display: "inline-flex",
                  alignItems: "center",
                  gap: 3,
                  fontSize: "11px",
                  fontWeight: 500,
                  color: "var(--ink-secondary)",
                  background: "var(--bg-elevated)",
                  border: "1px solid var(--line-subtle)",
                  borderRadius: 999,
                  padding: "1px 8px",
                  boxShadow: "var(--shadow-btn)",
                }}
              >
                <ChevronDown size={11} />
                <span>More fields below</span>
              </span>
            </div>
          </div>
        )}
      </div>
    </DrawerModal>
  );
}
