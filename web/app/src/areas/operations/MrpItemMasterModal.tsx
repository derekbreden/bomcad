import React, { useEffect, useState } from "react";
import { Building2, Plus, Save, Trash2 } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { useShowSapCodes } from "../../lib/preferences";
import { useCapabilities } from "../../state/AppStateContext";
import type {
  ItemKind,
  ItemRecord,
  MrpLotSizing,
  MrpType,
  PlantRecord,
  PlanningStrategy,
  SpecialProcurement,
  VendorRecord,
} from "../../types/domain";

type Mm02Tab = "basic" | "mrp1" | "mrp2" | "mrp34" | "purchasing";

interface PlantMrpDraft {
  mrp_type: MrpType;
  mrp_controller: string;
  lot_sizing: MrpLotSizing;
  fixed_lot_size: string;
  min_lot_size: string;
  max_lot_size: string;
  max_stock_level: string;
  rounding_value: string;
  reorder_point: string;
  procurement_type: string;
  in_house_production_days: string;
  planned_delivery_days: string;
  gr_processing_days: string;
  safety_stock: string;
  safety_time_days: string;
  planning_time_fence_days: string;
  special_procurement: SpecialProcurement;
  source_plant: string;
  planning_calendar: string;
  planning_strategy: PlanningStrategy;
  consumption_mode: string;
  fwd_consumption_days: string;
  bwd_consumption_days: string;
  availability_check: string;
  individual_collective: string;
  bom_selection_method: string;
  discontinuation_date: string;
  followup_item_id: string;
  assembly_scrap_pct: string;
  approved_substitutes: string;
  purchasing_group: string;
  preferred_vendor_id: string;
  require_mtr_cert: boolean;
  material_status: string;
  preservedPir?: unknown[];
}

const UNIT_OPTIONS = [
  { value: "ea", label: "ea (Each)" },
  { value: "in", label: "in (Inch)" },
  { value: "ft", label: "ft (Foot)" },
  { value: "mm", label: "mm (Millimetre)" },
  { value: "lb", label: "lb (Pound)" },
  { value: "kg", label: "kg (Kilogram)" },
  { value: "hr", label: "hr (Hour)" },
  { value: "set", label: "set (Set)" },
  { value: "pack", label: "pack (Pack)" },
  { value: "gal", label: "gal (Gallon)" },
  { value: "l", label: "l (Litre)" },
] as const;

const ITEM_KIND_OPTIONS: Array<{ value: ItemKind; label: string }> = [
  { value: "manufactured", label: "Manufactured" },
  { value: "purchased", label: "Purchased" },
  { value: "raw_bar_stock", label: "Raw Bar Stock" },
  { value: "service", label: "Service" },
  { value: "non_inventory", label: "Non-Inventory" },
  { value: "phantom", label: "Phantom Assembly" },
];

const MATERIAL_STATUS_OPTIONS = [
  { value: "", label: "Active (No Block)" },
  { value: "01", label: "01 — Blocked for Procurement / WH" },
  { value: "02", label: "02 — Blocked for BOM / Routing" },
  { value: "04", label: "04 — Blocked for All Uses" },
  { value: "obsolete", label: "Obsolete / Discontinued" },
] as const;

function cleanDecOrOmit(val: string): string | undefined {
  const cleaned = val.trim().replace(/[$,\s]/g, "");
  if (!cleaned || Number.isNaN(Number(cleaned))) return undefined;
  return cleaned;
}

function cleanDecDefault(val: string, fallback: string): string {
  return cleanDecOrOmit(val) ?? fallback;
}

function cleanIntDefault(val: string, fallback: number): number {
  const parsed = Number.parseInt(val.trim(), 10);
  return Number.isFinite(parsed) && parsed >= 0 ? parsed : fallback;
}

function cleanOptStr(val: string): string | undefined {
  const t = val.trim();
  return t.length > 0 ? t : undefined;
}

function createDefaultPlantMrp(kind: ItemKind = "manufactured"): PlantMrpDraft {
  const isBuy = kind === "purchased" || kind === "raw_bar_stock";
  return {
    mrp_type: "PD",
    mrp_controller: "001",
    lot_sizing: "EX",
    fixed_lot_size: "",
    min_lot_size: "",
    max_lot_size: "",
    max_stock_level: "",
    rounding_value: "",
    reorder_point: "",
    procurement_type: isBuy ? "F" : "E",
    in_house_production_days: isBuy ? "0" : "5",
    planned_delivery_days: isBuy ? "7" : "0",
    gr_processing_days: "1",
    safety_stock: "0",
    safety_time_days: "0",
    planning_time_fence_days: "0",
    special_procurement: kind === "phantom" ? "phantom50" : "none",
    source_plant: "",
    planning_calendar: "",
    planning_strategy: "10",
    consumption_mode: "backward_forward",
    fwd_consumption_days: "30",
    bwd_consumption_days: "30",
    availability_check: "02",
    individual_collective: "",
    bom_selection_method: "",
    discontinuation_date: "",
    followup_item_id: "",
    assembly_scrap_pct: "0",
    approved_substitutes: "",
    purchasing_group: "",
    preferred_vendor_id: "",
    require_mtr_cert: kind === "raw_bar_stock",
    material_status: "",
  };
}

function hydratePlantMrp(
  raw: Record<string, unknown> | undefined,
  kind: ItemKind,
  itemFallback?: Record<string, unknown>,
): PlantMrpDraft {
  const def = createDefaultPlantMrp(kind);
  if (!raw) return def;
  const rawMrpType = String(raw.mrp_type ?? def.mrp_type).toUpperCase();
  const mrpType: MrpType = rawMrpType === "VB" || rawMrpType === "ND" ? rawMrpType : "PD";
  const rawLot = String(raw.lot_sizing ?? def.lot_sizing).toUpperCase();
  const lotSizing: MrpLotSizing =
    rawLot === "FX" || rawLot === "HB" || rawLot === "MB" || rawLot === "WB" || rawLot === "PK"
      ? rawLot
      : "EX";
  const rawStrat = String(raw.planning_strategy ?? raw.strategy_group ?? def.planning_strategy);
  const planningStrategy: PlanningStrategy =
    rawStrat === "20" || rawStrat === "40" ? rawStrat : "10";
  const rawSpec = String(raw.special_procurement ?? raw.sobsl ?? def.special_procurement)
    .trim()
    .toLowerCase();
  const specialProc: SpecialProcurement =
    rawSpec === "subcontract30" || rawSpec === "30"
      ? "subcontract30"
      : rawSpec === "sto_transfer40" || rawSpec === "40"
        ? "sto_transfer40"
        : rawSpec === "phantom50" || rawSpec === "50"
          ? "phantom50"
          : "none";

  const isStoTransfer = specialProc === "sto_transfer40";
  const isSubcontract = specialProc === "subcontract30";
  const rawProc =
    typeof raw.procurement_type === "string" && raw.procurement_type.trim().length > 0
      ? raw.procurement_type.trim().toUpperCase()
      : "";
  const fallbackProc =
    typeof itemFallback?.procurement_type === "string" && itemFallback.procurement_type.trim().length > 0
      ? itemFallback.procurement_type.trim().toUpperCase()
      : "";
  const procType = rawProc || (isStoTransfer || isSubcontract ? "F" : fallbackProc || def.procurement_type);
  const leadStr = raw.lead_time_days !== undefined && raw.lead_time_days !== null ? String(raw.lead_time_days) : "";
  const inHouseDays =
    raw.in_house_production_days !== undefined && raw.in_house_production_days !== null
      ? String(raw.in_house_production_days)
      : isStoTransfer
        ? "0"
        : procType === "E" && leadStr
          ? leadStr
          : procType === "F"
            ? "0"
            : leadStr || def.in_house_production_days;
  const plannedDelivDays =
    raw.planned_delivery_days !== undefined && raw.planned_delivery_days !== null
      ? String(raw.planned_delivery_days)
      : isStoTransfer
        ? leadStr || def.planned_delivery_days
        : procType === "F" && leadStr
          ? leadStr
          : procType === "E"
            ? "0"
            : leadStr || def.planned_delivery_days;

  return {
    mrp_type: mrpType,
    mrp_controller: String(raw.mrp_controller ?? def.mrp_controller),
    lot_sizing: lotSizing,
    fixed_lot_size: raw.fixed_lot_size !== undefined && raw.fixed_lot_size !== null ? String(raw.fixed_lot_size) : "",
    min_lot_size: raw.min_lot_size !== undefined && raw.min_lot_size !== null ? String(raw.min_lot_size) : "",
    max_lot_size: raw.max_lot_size !== undefined && raw.max_lot_size !== null ? String(raw.max_lot_size) : "",
    max_stock_level:
      raw.max_stock_level !== undefined && raw.max_stock_level !== null ? String(raw.max_stock_level) : "",
    rounding_value: raw.rounding_value !== undefined && raw.rounding_value !== null ? String(raw.rounding_value) : "",
    reorder_point: raw.reorder_point !== undefined && raw.reorder_point !== null ? String(raw.reorder_point) : "",
    procurement_type: procType || def.procurement_type,
    in_house_production_days: inHouseDays,
    planned_delivery_days: plannedDelivDays,
    gr_processing_days: String(raw.gr_processing_days ?? def.gr_processing_days),
    safety_stock: String(raw.safety_stock ?? def.safety_stock),
    safety_time_days: String(raw.safety_time_days ?? def.safety_time_days),
    planning_time_fence_days: String(raw.planning_time_fence_days ?? def.planning_time_fence_days),
    special_procurement: specialProc,
    source_plant: String(raw.source_plant ?? ""),
    planning_calendar: String(raw.planning_calendar ?? ""),
    planning_strategy: planningStrategy,
    consumption_mode: String(raw.consumption_mode ?? def.consumption_mode),
    fwd_consumption_days: String(raw.fwd_consumption_days ?? def.fwd_consumption_days),
    bwd_consumption_days: String(raw.bwd_consumption_days ?? def.bwd_consumption_days),
    availability_check: String(raw.availability_check ?? def.availability_check),
    individual_collective: String(raw.individual_collective ?? ""),
    bom_selection_method: String(raw.bom_selection_method ?? ""),
    discontinuation_date: String(raw.discontinuation_date ?? ""),
    followup_item_id: String(raw.followup_item_id ?? raw.follow_up_material ?? ""),
    assembly_scrap_pct: String(raw.assembly_scrap_pct ?? raw.scrap_pct ?? "0"),
    approved_substitutes: Array.isArray(raw.approved_substitutes)
      ? (raw.approved_substitutes as unknown[]).map(String).join(", ")
      : "",
    purchasing_group: String(raw.purchasing_group ?? itemFallback?.purchasing_group ?? ""),
    preferred_vendor_id: String(raw.preferred_vendor_id ?? ""),
    require_mtr_cert: Boolean(raw.require_mtr_cert),
    material_status: String(raw.material_status ?? ""),
    preservedPir: Array.isArray(raw.pir_price_breaks) ? (raw.pir_price_breaks as unknown[]) : undefined,
  };
}

export interface MrpItemMasterModalProps {
  open: boolean;
  mode: "create" | "edit";
  existingRow?: { id: string; code: string; name: string; version: number; rawData?: Record<string, unknown> } | null;
  activeCompany: string;
  defaultPlant: string;
  plantsList: PlantRecord[];
  vendorsList: VendorRecord[];
  catalogItems: ItemRecord[];
  onClose: () => void;
  onSubmitPayload: (payload: Record<string, unknown>, mode: "create" | "edit") => Promise<void>;
  pushToast: (toast: { tone: "ok" | "warn" | "error" | "info"; title: string; detail?: string }) => void;
}

export function MrpItemMasterModal({
  open,
  mode,
  existingRow,
  activeCompany,
  defaultPlant,
  plantsList,
  vendorsList,
  catalogItems,
  onClose,
  onSubmitPayload,
  pushToast,
}: MrpItemMasterModalProps) {
  const [showSapCodes] = useShowSapCodes();
  const caps = useCapabilities();
  const canEditEngineering = caps.can_edit_engineering_master || caps.is_admin;
  const canEditFinance = caps.can_manage_finance_master || caps.is_admin;
  const canSaveMaterial = canEditEngineering || caps.can_edit_planning_params;
  const lockEngineeringFields = !canEditEngineering;
  const lockFinanceFields = !canEditFinance;
  const isPlannerOnly = !canEditEngineering && caps.can_edit_planning_params;
  // The raw record reaches every view's fields, so it is offered only to whoever may change them all.
  const canEditRawRecord = canEditEngineering && canEditFinance && caps.can_edit_planning_params;

  const [activeTab, setActiveTab] = useState<Mm02Tab>(() =>
    mode === "edit" && isPlannerOnly ? "mrp1" : "basic",
  );
  const [jsonMode, setJsonMode] = useState(false);
  const [jsonText, setJsonText] = useState("");
  const [saving, setSaving] = useState(false);

  // Basic fields
  const [partId, setPartId] = useState("");
  const [sku, setSku] = useState("");
  const [name, setName] = useState("");
  const [description, setDescription] = useState("");
  const [kind, setKind] = useState<ItemKind>("manufactured");
  const [baseUnit, setBaseUnit] = useState("ea");
  const [revision, setRevision] = useState("A");
  const [standardCost, setStandardCost] = useState("0.000000");
  const [sellPrice, setSellPrice] = useState("0.00");
  const [materialStatus, setMaterialStatus] = useState("");
  const [valuationMethod, setValuationMethod] = useState("");
  const [minShelfLife, setMinShelfLife] = useState("");
  const [totalShelfLife, setTotalShelfLife] = useState("");
  const [inventoryAcct, setInventoryAcct] = useState("");
  const [cogsAcct, setCogsAcct] = useState("");
  const [revenueAcct, setRevenueAcct] = useState("");

  // Multi-Plant MRP state
  const [plantMrpById, setPlantMrpById] = useState<Record<string, PlantMrpDraft>>({});
  const [activePlantId, setActivePlantId] = useState(defaultPlant);
  const [addingPlantOpen, setAddingPlantOpen] = useState(false);
  const [newPlantInput, setNewPlantInput] = useState("");

  useEffect(() => {
    if (!open) return;
    setActiveTab(mode === "edit" && isPlannerOnly ? "mrp1" : "basic");
    setJsonMode(false);
    setAddingPlantOpen(false);
    setNewPlantInput("");

    if (mode === "edit" && existingRow) {
      const raw = existingRow.rawData ?? {
        id: existingRow.id,
        sku: existingRow.code,
        name: existingRow.name,
        company: activeCompany,
      };
      const k = String(raw.kind ?? "manufactured") as ItemKind;
      setPartId(String(raw.id ?? existingRow.id));
      setSku(String(raw.sku ?? existingRow.code ?? existingRow.id));
      setName(String(raw.name ?? existingRow.name));
      setDescription(String(raw.description ?? ""));
      setKind(k);
      setBaseUnit(String(raw.base_unit ?? "ea").toLowerCase());
      setRevision(String(raw.revision ?? "A"));
      setStandardCost(String(raw.standard_unit_cost_6dp ?? "0.000000"));
      setSellPrice(String(raw.default_sell_price ?? "0.00"));
      setMaterialStatus(String(raw.material_status ?? ""));
      setValuationMethod(String(raw.valuation_method ?? ""));
      setMinShelfLife(
        raw.min_remaining_shelf_life_days !== undefined && raw.min_remaining_shelf_life_days !== null
          ? String(raw.min_remaining_shelf_life_days)
          : "",
      );
      setTotalShelfLife(
        raw.total_shelf_life_days !== undefined && raw.total_shelf_life_days !== null
          ? String(raw.total_shelf_life_days)
          : "",
      );
      setInventoryAcct(String(raw.inventory_account ?? ""));
      setCogsAcct(String(raw.cogs_account ?? ""));
      setRevenueAcct(String(raw.revenue_account ?? ""));

      const rawPlantMap =
        raw.plant_mrp && typeof raw.plant_mrp === "object"
          ? (raw.plant_mrp as Record<string, Record<string, unknown>>)
          : {};
      const keys = Object.keys(rawPlantMap);
      const nextMap: Record<string, PlantMrpDraft> = {};
      if (keys.length > 0) {
        for (const pk of keys) {
          nextMap[pk] = hydratePlantMrp(rawPlantMap[pk], k, raw);
        }
        setPlantMrpById(nextMap);
        setActivePlantId(keys[0]);
      } else {
        const fallbackPlant = defaultPlant || "P100";
        nextMap[fallbackPlant] = hydratePlantMrp(undefined, k, raw);
        setPlantMrpById(nextMap);
        setActivePlantId(fallbackPlant);
      }
      setJsonText(JSON.stringify(raw, null, 2));
    } else {
      const fallbackPlant = defaultPlant || "P100";
      setPartId("");
      setSku("");
      setName("");
      setDescription("");
      setKind("manufactured");
      setBaseUnit("ea");
      setRevision("A");
      setStandardCost("0.000000");
      setSellPrice("0.00");
      setMaterialStatus("");
      setValuationMethod("");
      setMinShelfLife("");
      setTotalShelfLife("");
      setInventoryAcct("");
      setCogsAcct("");
      setRevenueAcct("");
      setPlantMrpById({ [fallbackPlant]: createDefaultPlantMrp("manufactured") });
      setActivePlantId(fallbackPlant);
      setJsonText("{}");
    }
  }, [open, mode, existingRow, activeCompany, defaultPlant, isPlannerOnly]);

  const plantKeys = Object.keys(plantMrpById);
  const currentPlantKey = plantKeys.includes(activePlantId) ? activePlantId : (plantKeys[0] ?? defaultPlant);
  const currentPlantDraft: PlantMrpDraft =
    plantMrpById[currentPlantKey] ?? createDefaultPlantMrp(kind);

  const updateCurrentPlant = (patch: Partial<PlantMrpDraft>) => {
    setPlantMrpById((prev) => ({
      ...prev,
      [currentPlantKey]: {
        ...(prev[currentPlantKey] ?? createDefaultPlantMrp(kind)),
        ...patch,
      },
    }));
  };

  const buildPayload = (): Record<string, unknown> => {
    const existingBase = mode === "edit" && existingRow?.rawData ? { ...existingRow.rawData } : {};
    const finalId =
      mode === "edit"
        ? String(existingRow?.id ?? partId.trim())
        : (partId.trim() || sku.trim() || `PRT-${String(Date.now()).slice(-4)}`).toUpperCase();
    const finalSku = (sku.trim() || finalId).toUpperCase();

    const serializedPlantMrp: Record<string, Record<string, unknown>> = {};
    const existingPlantMap =
      existingBase.plant_mrp && typeof existingBase.plant_mrp === "object"
        ? (existingBase.plant_mrp as Record<string, Record<string, unknown>>)
        : {};

    let firstPurchasingGroup: string | undefined;
    let firstProcurementType: string | undefined;

    for (const [pk, draft] of Object.entries(plantMrpById)) {
      const prevRaw = existingPlantMap[pk] ?? {};
      const inHouse = cleanIntDefault(draft.in_house_production_days, 0);
      const plannedDeliv = cleanIntDefault(draft.planned_delivery_days, 0);
      const isStoTransfer = draft.special_procurement === "sto_transfer40";
      const leadTimeDays = isStoTransfer
        ? plannedDeliv
        : draft.procurement_type === "E"
          ? inHouse
          : draft.procurement_type === "F"
            ? plannedDeliv
            : Math.max(inHouse, plannedDeliv);

      const subs = draft.approved_substitutes
        .split(",")
        .map((s) => s.trim())
        .filter((s) => s.length > 0);

      if (!firstPurchasingGroup && cleanOptStr(draft.purchasing_group)) {
        firstPurchasingGroup = cleanOptStr(draft.purchasing_group);
      }
      if (!firstProcurementType && cleanOptStr(draft.procurement_type)) {
        firstProcurementType = cleanOptStr(draft.procurement_type);
      }

      const plantPayload: Record<string, unknown> = {
        ...prevRaw,
        mrp_type: draft.mrp_type,
        mrp_controller: draft.mrp_controller.trim() || "001",
        planning_strategy: draft.planning_strategy,
        lot_sizing: draft.lot_sizing,
        safety_stock: cleanDecDefault(draft.safety_stock, "0"),
        safety_time_days: cleanIntDefault(draft.safety_time_days, 0),
        gr_processing_days: cleanIntDefault(draft.gr_processing_days, 0),
        planning_time_fence_days: cleanIntDefault(draft.planning_time_fence_days, 0),
        lead_time_days: leadTimeDays,
        in_house_production_days: inHouse,
        planned_delivery_days: plannedDeliv,
        assembly_scrap_pct: cleanDecDefault(draft.assembly_scrap_pct, "0"),
        special_procurement: draft.special_procurement,
        approved_substitutes: subs,
        consumption_mode: draft.consumption_mode || "backward_forward",
        fwd_consumption_days: cleanIntDefault(draft.fwd_consumption_days, 30),
        bwd_consumption_days: cleanIntDefault(draft.bwd_consumption_days, 30),
        availability_check: draft.availability_check || "02",
        require_mtr_cert: draft.require_mtr_cert,
        ...(draft.preservedPir ? { pir_price_breaks: draft.preservedPir } : {}),
      };

      const optDecFields: Array<[string, string]> = [
        ["fixed_lot_size", draft.fixed_lot_size],
        ["min_lot_size", draft.min_lot_size],
        ["max_lot_size", draft.max_lot_size],
        ["max_stock_level", draft.max_stock_level],
        ["reorder_point", draft.reorder_point],
        ["rounding_value", draft.rounding_value],
      ];
      for (const [k, rawV] of optDecFields) {
        const cleaned = cleanDecOrOmit(rawV);
        if (cleaned !== undefined) plantPayload[k] = cleaned;
        else delete plantPayload[k];
      }

      const optStrFields: Array<[string, string]> = [
        ["source_plant", draft.source_plant],
        ["planning_calendar", draft.planning_calendar],
        ["discontinuation_date", draft.discontinuation_date],
        ["followup_item_id", draft.followup_item_id],
        ["preferred_vendor_id", draft.preferred_vendor_id],
        ["purchasing_group", draft.purchasing_group],
        ["procurement_type", draft.procurement_type],
        ["material_status", draft.material_status],
        ["individual_collective", draft.individual_collective],
        ["bom_selection_method", draft.bom_selection_method],
      ];
      for (const [k, rawV] of optStrFields) {
        const cleaned = cleanOptStr(rawV);
        if (cleaned !== undefined) plantPayload[k] = cleaned;
        else delete plantPayload[k];
      }

      serializedPlantMrp[pk] = plantPayload;
    }

    const preserveEngineering = mode === "edit" && lockEngineeringFields;
    const preserveFinance = mode === "edit" && lockFinanceFields;

    const payload: Record<string, unknown> = {
      ...existingBase,
      id: finalId,
      company: String(existingBase.company ?? activeCompany),
      sku: preserveEngineering ? String(existingBase.sku ?? finalSku) : finalSku,
      name: preserveEngineering ? String(existingBase.name ?? name.trim()) : name.trim(),
      description: preserveEngineering ? String(existingBase.description ?? description.trim()) : description.trim(),
      kind: preserveEngineering ? ((existingBase.kind as ItemKind | undefined) ?? kind) : kind,
      base_unit: preserveEngineering ? String(existingBase.base_unit ?? baseUnit.toLowerCase()) : baseUnit.toLowerCase(),
      ...(preserveFinance
        ? {}
        : {
            standard_unit_cost_6dp: cleanDecDefault(standardCost, "0.000000"),
            default_sell_price: cleanDecDefault(sellPrice, "0.00"),
          }),
      plant_mrp: serializedPlantMrp,
    };

    const optTopStr: Array<[string, string | undefined]> = [
      ...(preserveEngineering ? [] : ([["revision", cleanOptStr(revision)]] as Array<[string, string | undefined]>)),
      ["material_status", cleanOptStr(materialStatus)],
      ["purchasing_group", firstPurchasingGroup],
      ["procurement_type", firstProcurementType],
      ...(preserveFinance
        ? []
        : ([
            ["valuation_method", cleanOptStr(valuationMethod)],
            ["inventory_account", cleanOptStr(inventoryAcct)],
            ["cogs_account", cleanOptStr(cogsAcct)],
            ["revenue_account", cleanOptStr(revenueAcct)],
          ] as Array<[string, string | undefined]>)),
    ];
    for (const [k, v] of optTopStr) {
      if (v !== undefined) payload[k] = v;
      else delete payload[k];
    }

    if (minShelfLife.trim()) payload.min_remaining_shelf_life_days = cleanIntDefault(minShelfLife, 0);
    else delete payload.min_remaining_shelf_life_days;
    if (totalShelfLife.trim()) payload.total_shelf_life_days = cleanIntDefault(totalShelfLife, 0);
    else delete payload.total_shelf_life_days;

    return payload;
  };

  const handleAddPlant = () => {
    const candidate = newPlantInput.trim().toUpperCase();
    if (!candidate) return;
    if (plantMrpById[candidate]) {
      setActivePlantId(candidate);
      setAddingPlantOpen(false);
      setNewPlantInput("");
      return;
    }
    setPlantMrpById((prev) => ({
      ...prev,
      [candidate]: createDefaultPlantMrp(kind),
    }));
    setActivePlantId(candidate);
    setAddingPlantOpen(false);
    setNewPlantInput("");
  };

  const handleSubmit = async (e: React.FormEvent) => {
    e.preventDefault();
    let payload: Record<string, unknown>;
    if (jsonMode) {
      try {
        const parsed = JSON.parse(jsonText) as unknown;
        if (!parsed || typeof parsed !== "object" || Array.isArray(parsed)) {
          pushToast({ tone: "error", title: "JSON payload must be an object" });
          return;
        }
        payload = parsed as Record<string, unknown>;
      } catch (err) {
        pushToast({
          tone: "error",
          title: "Invalid JSON payload",
          detail: err instanceof Error ? err.message : String(err),
        });
        return;
      }
    } else {
      if (!name.trim()) {
        pushToast({ tone: "error", title: "Material name is required" });
        setActiveTab("basic");
        return;
      }
      payload = buildPayload();
    }

    setSaving(true);
    try {
      await onSubmitPayload(payload, mode);
    } finally {
      setSaving(false);
    }
  };

  const unusedPlants = plantsList.filter((p) => !plantMrpById[p.plant_id]);

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title={
        mode === "edit" && existingRow
          ? `${showSapCodes ? "Material Master (MM02)" : "Material Master"} · ${existingRow.id}`
          : showSapCodes
            ? "New Material Master (MM01)"
            : "New Material"
      }
      subtitle={
        mode === "edit" && existingRow
          ? [existingRow.name, `Company ${activeCompany}`].filter(Boolean).join(" · ")
          : `Company ${activeCompany}`
      }
      variant="drawer"
      width="xl"
      testId="mm02-item-modal"
      footer={
        <div style={{ display: "flex", gap: 8, justifyContent: "flex-end" }}>
          <button type="button" className="btn" onClick={onClose}>
            Cancel
          </button>
          <button
            type="submit"
            form="mm02-item-form"
            className="btn btn-primary"
            data-testid="mm02-save-btn"
            disabled={saving || !canSaveMaterial}
            title={!canSaveMaterial ? "Requires engineering or planning master capability" : undefined}
          >
            <Save size={13} />
            <span>{saving ? "Saving…" : mode === "edit" ? "Save Material Master" : "Create Material"}</span>
          </button>
        </div>
      }
    >
      <form
        id="mm02-item-form"
        onSubmit={(e) => void handleSubmit(e)}
        style={{ display: "flex", flexDirection: "column", gap: 14 }}
      >
        {/* Top Mode & Tab Strip */}
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
          {!jsonMode ? (
            <div className="subtabs" role="tablist" aria-label="Material master sections" style={{ margin: 0 }}>
              {(
                [
                  ["basic", "Basic"],
                  ["mrp1", "MRP 1"],
                  ["mrp2", "MRP 2"],
                  ["mrp34", "MRP 3 / 4"],
                  ["purchasing", "Purchasing"],
                ] as Array<[Mm02Tab, string]>
              ).map(([tabKey, label]) => (
                <button
                  key={tabKey}
                  type="button"
                  role="tab"
                  aria-selected={activeTab === tabKey}
                  className={`subtab${activeTab === tabKey ? " active" : ""}`}
                  data-testid={`mm02-tab-${tabKey}`}
                  onClick={() => setActiveTab(tabKey)}
                >
                  <span>{label}</span>
                </button>
              ))}
            </div>
          ) : (
            <span className="badge badge-neutral">Full record</span>
          )}

          {canEditRawRecord && (
          <div className="segmented" role="group" aria-label="Editor view">
            <button
              type="button"
              className={!jsonMode ? "active" : ""}
              onClick={() => setJsonMode(false)}
            >
              Fields
            </button>
            <button
              type="button"
              className={jsonMode ? "active" : ""}
              onClick={() => {
                setJsonText(JSON.stringify(buildPayload(), null, 2));
                setJsonMode(true);
              }}
            >
              Full record
            </button>
          </div>
          )}
        </div>

        {jsonMode ? (
          <div className="field">
            <label htmlFor="mm02-raw-json">Material record</label>
            <textarea
              id="mm02-raw-json"
              className="textarea mono"
              rows={20}
              value={jsonText}
              onChange={(e) => setJsonText(e.target.value)}
              style={{ fontSize: "var(--text-xs)", lineHeight: 1.5 }}
            />
          </div>
        ) : (
          <>
            {/* Multi-Plant Tab Bar for MRP 1 / MRP 2 / MRP 3-4 / Purchasing */}
            {activeTab !== "basic" && (
              <div
                data-testid="mm02-plant-bar"
                style={{
                  display: "flex",
                  alignItems: "center",
                  justifyContent: "space-between",
                  gap: 8,
                  flexWrap: "wrap",
                  padding: "8px 10px",
                  borderRadius: "var(--radius-md)",
                  border: "1px solid var(--border-hairline)",
                  background: "var(--bg-panel)",
                }}
              >
                <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
                  <span style={{ display: "inline-flex", alignItems: "center", gap: 4, fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-secondary)" }}>
                    <Building2 size={12} />
                    <span>Plant View:</span>
                  </span>
                  {plantKeys.map((pk) => (
                    <div key={pk} style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
                      <button
                        type="button"
                        className={`btn ${currentPlantKey === pk ? "btn-primary" : ""}`}
                        data-testid={`mm02-plant-tab-${pk}`}
                        style={{ padding: "3px 9px", fontSize: "var(--text-xs)" }}
                        onClick={() => setActivePlantId(pk)}
                      >
                        <span className="mono">{pk}</span>
                      </button>
                      {plantKeys.length > 1 && (
                        <button
                          type="button"
                          className="btn btn-icon btn-ghost"
                          style={{ padding: 2 }}
                          title={`Remove plant ${pk} settings`}
                          aria-label={`Remove plant ${pk}`}
                          onClick={() => {
                            setPlantMrpById((prev) => {
                              const next = { ...prev };
                              delete next[pk];
                              return next;
                            });
                            if (activePlantId === pk) {
                              const nextKey = plantKeys.find((k) => k !== pk) ?? defaultPlant;
                              setActivePlantId(nextKey);
                            }
                          }}
                        >
                          <Trash2 size={11} />
                        </button>
                      )}
                    </div>
                  ))}
                </div>

                {addingPlantOpen ? (
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
                    <input
                      className="input mono"
                      style={{ width: 130 }}
                      list="mm02-available-plants"
                      placeholder="e.g. US01-02"
                      data-testid="mm02-new-plant-input"
                      value={newPlantInput}
                      onChange={(e) => setNewPlantInput(e.target.value)}
                    />
                    <datalist id="mm02-available-plants">
                      {unusedPlants.map((p) => (
                        <option key={p.plant_id} value={p.plant_id}>
                          {p.name}
                        </option>
                      ))}
                    </datalist>
                    <button
                      type="button"
                      className="btn btn-primary"
                      data-testid="mm02-confirm-add-plant-btn"
                      onClick={handleAddPlant}
                    >
                      Add
                    </button>
                    <button type="button" className="btn" onClick={() => setAddingPlantOpen(false)}>
                      Cancel
                    </button>
                  </div>
                ) : (
                  <button
                    type="button"
                    className="btn"
                    data-testid="mm02-add-plant-btn"
                    onClick={() => {
                      setNewPlantInput(unusedPlants[0]?.plant_id ?? "");
                      setAddingPlantOpen(true);
                    }}
                  >
                    <Plus size={12} />
                    <span>Add Plant</span>
                  </button>
                )}
              </div>
            )}

            {/* TAB 1: BASIC */}
            {activeTab === "basic" && (
              <div className="form-grid" data-testid="mm02-panel-basic">
                {(lockEngineeringFields || lockFinanceFields) && (
                  <div
                    data-testid="mm02-field-lock-notice"
                    style={{
                      gridColumn: "1 / -1",
                      fontSize: "var(--text-xs)",
                      color: "var(--text-secondary)",
                      padding: "6px 10px",
                      borderRadius: "var(--radius-sm)",
                      background: "var(--bg-panel)",
                      border: "1px solid var(--border-hairline)",
                    }}
                  >
                    {lockEngineeringFields && lockFinanceFields
                      ? "Engineering master and costing/GL fields are read-only for your role. Update MRP 1–4 and purchasing planning parameters in the tabs above."
                      : lockEngineeringFields
                        ? "Engineering master fields are read-only for your role."
                        : "Costing and GL valuation fields are read-only for your role."}
                  </div>
                )}
                <div className="field">
                  <label htmlFor="mm02-part-id">Part ID</label>
                  <input
                    id="mm02-part-id"
                    className="input mono"
                    disabled={mode === "edit" || lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    placeholder="e.g. PRT-MNT-401"
                    value={partId}
                    onChange={(e) => {
                      setPartId(e.target.value);
                      if (!sku) setSku(e.target.value);
                    }}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-sku">SKU / Material Number</label>
                  <input
                    id="mm02-sku"
                    className="input mono"
                    data-testid="mm02-sku-input"
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    placeholder="e.g. PRT-MNT-401"
                    value={sku}
                    onChange={(e) => setSku(e.target.value)}
                  />
                </div>
                <div className="field" style={{ gridColumn: "1 / -1" }}>
                  <label htmlFor="mm02-name">Material Name</label>
                  <input
                    id="mm02-name"
                    className="input"
                    data-testid="mm02-name-input"
                    required
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    placeholder="e.g. Pump Housing Manifold"
                    value={name}
                    onChange={(e) => setName(e.target.value)}
                  />
                </div>
                <div className="field" style={{ gridColumn: "1 / -1" }}>
                  <label htmlFor="mm02-desc">Description</label>
                  <input
                    id="mm02-desc"
                    className="input"
                    data-testid="mm02-description-input"
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    placeholder="Detailed specification, alloy, or finish notes"
                    value={description}
                    onChange={(e) => setDescription(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-kind">Item Kind</label>
                  <select
                    id="mm02-kind"
                    className="select"
                    data-testid="mm02-kind-select"
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    value={kind}
                    onChange={(e) => setKind(e.target.value as ItemKind)}
                  >
                    {ITEM_KIND_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-unit">Base Unit</label>
                  <select
                    id="mm02-unit"
                    className="select mono"
                    data-testid="mm02-unit-select"
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    value={baseUnit}
                    onChange={(e) => setBaseUnit(e.target.value)}
                  >
                    {UNIT_OPTIONS.map((u) => (
                      <option key={u.value} value={u.value}>
                        {u.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-rev">Revision</label>
                  <input
                    id="mm02-rev"
                    className="input mono"
                    data-testid="mm02-revision-input"
                    disabled={lockEngineeringFields}
                    title={lockEngineeringFields ? "Engineering or Admin permission required" : undefined}
                    value={revision}
                    onChange={(e) => setRevision(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-status" title={showSapCodes ? "SAP field: MMSTA" : undefined}>
                    Material Status{showSapCodes ? " (MMSTA)" : ""}
                  </label>
                  <select
                    id="mm02-status"
                    className="select"
                    data-testid="mm02-material-status-select"
                    value={materialStatus}
                    onChange={(e) => setMaterialStatus(e.target.value)}
                  >
                    {MATERIAL_STATUS_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-std-cost">Standard Cost (6-dp)</label>
                  <input
                    id="mm02-std-cost"
                    className="input mono num"
                    data-testid="mm02-standard-cost-input"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    value={standardCost}
                    onChange={(e) => setStandardCost(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-sell-price">Default Sell Price</label>
                  <input
                    id="mm02-sell-price"
                    className="input mono num"
                    data-testid="mm02-sell-price-input"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    value={sellPrice}
                    onChange={(e) => setSellPrice(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-val-method">Valuation Method</label>
                  <select
                    id="mm02-val-method"
                    className="select"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    value={valuationMethod}
                    onChange={(e) => setValuationMethod(e.target.value)}
                  >
                    <option value="">Company Default</option>
                    <option value="fifo">FIFO</option>
                    <option value="moving_average">Moving Average</option>
                    <option value="standard">Standard Cost</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-min-shelf">Min Rem. Shelf Life (days)</label>
                  <input
                    id="mm02-min-shelf"
                    type="number"
                    min={0}
                    className="input mono num"
                    placeholder="Optional"
                    value={minShelfLife}
                    onChange={(e) => setMinShelfLife(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-tot-shelf">Total Shelf Life (days)</label>
                  <input
                    id="mm02-tot-shelf"
                    type="number"
                    min={0}
                    className="input mono num"
                    placeholder="Optional"
                    value={totalShelfLife}
                    onChange={(e) => setTotalShelfLife(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-inv-acct">Inventory GL Account</label>
                  <input
                    id="mm02-inv-acct"
                    className="input mono"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    placeholder="e.g. 1300"
                    value={inventoryAcct}
                    onChange={(e) => setInventoryAcct(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-cogs-acct">COGS GL Account</label>
                  <input
                    id="mm02-cogs-acct"
                    className="input mono"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    placeholder="e.g. 5000"
                    value={cogsAcct}
                    onChange={(e) => setCogsAcct(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-rev-acct">Revenue GL Account</label>
                  <input
                    id="mm02-rev-acct"
                    className="input mono"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    placeholder="e.g. 4000"
                    value={revenueAcct}
                    onChange={(e) => setRevenueAcct(e.target.value)}
                  />
                </div>
              </div>
            )}

            {/* TAB 2: MRP 1 */}
            {activeTab === "mrp1" && (
              <div className="form-grid" data-testid="mm02-panel-mrp1">
                <div className="field">
                  <label htmlFor="mm02-mrp-type" title={showSapCodes ? "SAP field: DISMM" : undefined}>
                    MRP Type{showSapCodes ? " (DISMM)" : ""}
                  </label>
                  <select
                    id="mm02-mrp-type"
                    className="select"
                    data-testid="mm02-mrp-type"
                    value={currentPlantDraft.mrp_type}
                    onChange={(e) => updateCurrentPlant({ mrp_type: e.target.value as MrpType })}
                  >
                    <option value="PD">PD — Standard MRP</option>
                    <option value="VB">VB — Manual Reorder Point</option>
                    <option value="ND">ND — No MRP Planning</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-mrp-controller" title={showSapCodes ? "SAP field: DISPO" : undefined}>
                    MRP Controller{showSapCodes ? " (DISPO)" : ""}
                  </label>
                  <input
                    id="mm02-mrp-controller"
                    className="input mono"
                    data-testid="mm02-mrp-controller"
                    placeholder="001"
                    value={currentPlantDraft.mrp_controller}
                    onChange={(e) => updateCurrentPlant({ mrp_controller: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-lot-sizing" title={showSapCodes ? "SAP field: DISLS" : undefined}>
                    Lot Sizing{showSapCodes ? " (DISLS)" : ""}
                  </label>
                  <select
                    id="mm02-lot-sizing"
                    className="select"
                    data-testid="mm02-lot-sizing"
                    value={currentPlantDraft.lot_sizing}
                    onChange={(e) => updateCurrentPlant({ lot_sizing: e.target.value as MrpLotSizing })}
                  >
                    <option value="EX">EX — Lot-for-Lot Exact</option>
                    <option value="FX">FX — Fixed Lot Size</option>
                    <option value="MB">MB — Monthly Lot Size</option>
                    <option value="WB">WB — Weekly Lot Size</option>
                    <option value="HB">HB — Replenish to Max Stock</option>
                    <option value="PK">PK — Pack / Period Lot</option>
                  </select>
                </div>
                {(currentPlantDraft.lot_sizing === "FX" || currentPlantDraft.fixed_lot_size.trim() !== "") && (
                <div className="field">
                  <label htmlFor="mm02-fixed-lot" title={showSapCodes ? "SAP field: BSTFE" : undefined}>
                    Fixed Lot Size{showSapCodes ? " (BSTFE)" : ""}
                  </label>
                  <input
                    id="mm02-fixed-lot"
                    className="input mono num"
                    data-testid="mm02-fixed-lot-size"
                    value={currentPlantDraft.fixed_lot_size}
                    onChange={(e) => updateCurrentPlant({ fixed_lot_size: e.target.value })}
                  />
                </div>
                )}
                <div className="field">
                  <label htmlFor="mm02-min-lot" title={showSapCodes ? "SAP field: BSTMI" : undefined}>
                    Minimum Lot Size{showSapCodes ? " (BSTMI)" : ""}
                  </label>
                  <input
                    id="mm02-min-lot"
                    className="input mono num"
                    data-testid="mm02-min-lot-size"
                    placeholder="Optional"
                    value={currentPlantDraft.min_lot_size}
                    onChange={(e) => updateCurrentPlant({ min_lot_size: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-max-lot" title={showSapCodes ? "SAP field: BSTMA" : undefined}>
                    Maximum Lot Size{showSapCodes ? " (BSTMA)" : ""}
                  </label>
                  <input
                    id="mm02-max-lot"
                    className="input mono num"
                    data-testid="mm02-max-lot-size"
                    placeholder="Optional"
                    value={currentPlantDraft.max_lot_size}
                    onChange={(e) => updateCurrentPlant({ max_lot_size: e.target.value })}
                  />
                </div>
                {(currentPlantDraft.lot_sizing === "HB" || currentPlantDraft.max_stock_level.trim() !== "") && (
                <div className="field">
                  <label htmlFor="mm02-max-stock" title={showSapCodes ? "SAP field: MABST" : undefined}>
                    Max Stock Level{showSapCodes ? " (MABST)" : ""}
                  </label>
                  <input
                    id="mm02-max-stock"
                    className="input mono num"
                    data-testid="mm02-max-stock-level"
                    value={currentPlantDraft.max_stock_level}
                    onChange={(e) => updateCurrentPlant({ max_stock_level: e.target.value })}
                  />
                </div>
                )}
                <div className="field">
                  <label htmlFor="mm02-rounding" title={showSapCodes ? "SAP field: BSTRF" : undefined}>
                    Rounding Value{showSapCodes ? " (BSTRF)" : ""}
                  </label>
                  <input
                    id="mm02-rounding"
                    className="input mono num"
                    data-testid="mm02-rounding-value"
                    placeholder="Optional"
                    value={currentPlantDraft.rounding_value}
                    onChange={(e) => updateCurrentPlant({ rounding_value: e.target.value })}
                  />
                </div>
                {(currentPlantDraft.mrp_type === "VB" || currentPlantDraft.reorder_point.trim() !== "") && (
                <div className="field">
                  <label htmlFor="mm02-rop" title={showSapCodes ? "SAP field: MINBE" : undefined}>
                    Reorder Point{showSapCodes ? " (MINBE)" : ""}
                  </label>
                  <input
                    id="mm02-rop"
                    className="input mono num"
                    data-testid="mm02-reorder-point"
                    value={currentPlantDraft.reorder_point}
                    onChange={(e) => updateCurrentPlant({ reorder_point: e.target.value })}
                  />
                </div>
                )}
              </div>
            )}

            {/* TAB 3: MRP 2 */}
            {activeTab === "mrp2" && (
              <div className="form-grid" data-testid="mm02-panel-mrp2">
                <div className="field">
                  <label htmlFor="mm02-proc-type" title={showSapCodes ? "SAP field: BESKZ" : undefined}>
                    Procurement Type{showSapCodes ? " (BESKZ)" : ""}
                  </label>
                  <select
                    id="mm02-proc-type"
                    className="select"
                    data-testid="mm02-procurement-type"
                    value={currentPlantDraft.procurement_type}
                    onChange={(e) => updateCurrentPlant({ procurement_type: e.target.value })}
                  >
                    <option value="E">E — In-House Production</option>
                    <option value="F">F — External Procurement</option>
                    <option value="X">X — Both In-House &amp; External</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-spec-proc" title={showSapCodes ? "SAP field: SOBSL" : undefined}>
                    Special Procurement{showSapCodes ? " (SOBSL)" : ""}
                  </label>
                  <select
                    id="mm02-spec-proc"
                    className="select"
                    data-testid="mm02-special-procurement"
                    value={currentPlantDraft.special_procurement}
                    onChange={(e) =>
                      updateCurrentPlant({ special_procurement: e.target.value as SpecialProcurement })
                    }
                  >
                    <option value="none">None (Standard)</option>
                    <option value="subcontract30">30 — Subcontracting</option>
                    <option value="sto_transfer40">40 — Stock Transfer from Plant</option>
                    <option value="phantom50">50 — Phantom Assembly</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-inhouse-days" title={showSapCodes ? "SAP field: DZEIT" : undefined}>
                    In-House Production Days{showSapCodes ? " (DZEIT)" : ""}
                  </label>
                  <input
                    id="mm02-inhouse-days"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-in-house-production-days"
                    value={currentPlantDraft.in_house_production_days}
                    onChange={(e) => updateCurrentPlant({ in_house_production_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-deliv-days" title={showSapCodes ? "SAP field: PLIFZ" : undefined}>
                    Planned Delivery Days{showSapCodes ? " (PLIFZ)" : ""}
                  </label>
                  <input
                    id="mm02-deliv-days"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-planned-delivery-days"
                    value={currentPlantDraft.planned_delivery_days}
                    onChange={(e) => updateCurrentPlant({ planned_delivery_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-gr-days" title={showSapCodes ? "SAP field: WEBAZ" : undefined}>
                    GR Processing Days{showSapCodes ? " (WEBAZ)" : ""}
                  </label>
                  <input
                    id="mm02-gr-days"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-gr-processing-days"
                    value={currentPlantDraft.gr_processing_days}
                    onChange={(e) => updateCurrentPlant({ gr_processing_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-safety-stock" title={showSapCodes ? "SAP field: EISBE" : undefined}>
                    Safety Stock{showSapCodes ? " (EISBE)" : ""}
                  </label>
                  <input
                    id="mm02-safety-stock"
                    className="input mono num"
                    data-testid="mm02-safety-stock"
                    value={currentPlantDraft.safety_stock}
                    onChange={(e) => updateCurrentPlant({ safety_stock: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-safety-time" title={showSapCodes ? "SAP field: SHZET" : undefined}>
                    Safety Time Days{showSapCodes ? " (SHZET)" : ""}
                  </label>
                  <input
                    id="mm02-safety-time"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-safety-time-days"
                    value={currentPlantDraft.safety_time_days}
                    onChange={(e) => updateCurrentPlant({ safety_time_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-fence" title={showSapCodes ? "SAP field: FXHOR" : undefined}>
                    Planning Time Fence Days{showSapCodes ? " (FXHOR)" : ""}
                  </label>
                  <input
                    id="mm02-fence"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-planning-time-fence"
                    value={currentPlantDraft.planning_time_fence_days}
                    onChange={(e) => updateCurrentPlant({ planning_time_fence_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-source-plant">
                    Source Plant{showSapCodes ? " (for Transfer 40)" : " (for Stock Transfer)"}
                  </label>
                  <input
                    id="mm02-source-plant"
                    className="input mono"
                    placeholder="Optional supplying plant"
                    value={currentPlantDraft.source_plant}
                    onChange={(e) => updateCurrentPlant({ source_plant: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-calendar">Planning Calendar</label>
                  <input
                    id="mm02-calendar"
                    className="input mono"
                    placeholder="STD, 6DAY, or 7DAY"
                    value={currentPlantDraft.planning_calendar}
                    onChange={(e) => updateCurrentPlant({ planning_calendar: e.target.value })}
                  />
                </div>
              </div>
            )}

            {/* TAB 4: MRP 3 / 4 */}
            {activeTab === "mrp34" && (
              <div className="form-grid" data-testid="mm02-panel-mrp34">
                <div className="field">
                  <label htmlFor="mm02-strategy" title={showSapCodes ? "SAP field: STRGR" : undefined}>
                    Strategy Group{showSapCodes ? " (STRGR)" : ""}
                  </label>
                  <select
                    id="mm02-strategy"
                    className="select"
                    data-testid="mm02-strategy-group"
                    value={currentPlantDraft.planning_strategy}
                    onChange={(e) =>
                      updateCurrentPlant({ planning_strategy: e.target.value as PlanningStrategy })
                    }
                  >
                    <option value="10">10 — Make-to-Stock</option>
                    <option value="20">20 — Make-to-Order</option>
                    <option value="40">40 — Planning with Final Assembly</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-cons-mode">Consumption Mode</label>
                  <select
                    id="mm02-cons-mode"
                    className="select"
                    data-testid="mm02-consumption-mode"
                    value={currentPlantDraft.consumption_mode}
                    onChange={(e) => updateCurrentPlant({ consumption_mode: e.target.value })}
                  >
                    <option value="backward_forward">Backward then Forward</option>
                    <option value="backward">Backward Only</option>
                    <option value="forward">Forward Only</option>
                    <option value="none">No Forecast Consumption</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-bwd-days">Backward Consumption Days</label>
                  <input
                    id="mm02-bwd-days"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-bwd-consumption-days"
                    value={currentPlantDraft.bwd_consumption_days}
                    onChange={(e) => updateCurrentPlant({ bwd_consumption_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-fwd-days">Forward Consumption Days</label>
                  <input
                    id="mm02-fwd-days"
                    type="number"
                    min={0}
                    className="input mono num"
                    data-testid="mm02-fwd-consumption-days"
                    value={currentPlantDraft.fwd_consumption_days}
                    onChange={(e) => updateCurrentPlant({ fwd_consumption_days: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-avail-check" title={showSapCodes ? "SAP field: MTVFP" : undefined}>
                    Availability Check{showSapCodes ? " (MTVFP)" : ""}
                  </label>
                  <select
                    id="mm02-avail-check"
                    className="select"
                    data-testid="mm02-availability-check"
                    value={currentPlantDraft.availability_check}
                    onChange={(e) => updateCurrentPlant({ availability_check: e.target.value })}
                  >
                    <option value="02">02 — Individual Requirements (ATP)</option>
                    <option value="01">01 — Daily Requirements</option>
                    <option value="KP">KP — No Availability Check</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-ind-coll" title={showSapCodes ? "SAP field: SBDKZ" : undefined}>
                    Individual / Collective{showSapCodes ? " (SBDKZ)" : ""}
                  </label>
                  <select
                    id="mm02-ind-coll"
                    className="select"
                    data-testid="mm02-individual-collective"
                    value={currentPlantDraft.individual_collective}
                    onChange={(e) => updateCurrentPlant({ individual_collective: e.target.value })}
                  >
                    <option value="">Individual &amp; Collective</option>
                    <option value="1">1 — Individual Requirements Only</option>
                    <option value="2">2 — Collective Requirements Only</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-bom-selection" title={showSapCodes ? "SAP field: ALTSL" : undefined}>
                    BOM Selection Method{showSapCodes ? " (ALTSL)" : ""}
                  </label>
                  <select
                    id="mm02-bom-selection"
                    className="select"
                    data-testid="mm02-bom-selection-method"
                    value={currentPlantDraft.bom_selection_method}
                    onChange={(e) => updateCurrentPlant({ bom_selection_method: e.target.value })}
                  >
                    <option value="">Default</option>
                    <option value="1">1 — Selection by Order Quantity</option>
                    <option value="2">2 — Selection by Explosion Date</option>
                    <option value="3">3 — Selection by Production Version</option>
                  </select>
                </div>
                <div className="field">
                  <label htmlFor="mm02-disc-date" title={showSapCodes ? "SAP field: AUSDT" : undefined}>
                    Discontinuation Date{showSapCodes ? " (AUSDT)" : ""}
                  </label>
                  <input
                    id="mm02-disc-date"
                    type="date"
                    className="input mono"
                    data-testid="mm02-discontinuation-date"
                    value={currentPlantDraft.discontinuation_date}
                    onChange={(e) => updateCurrentPlant({ discontinuation_date: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-followup" title={showSapCodes ? "SAP field: NFMAT" : undefined}>
                    Follow-Up Material{showSapCodes ? " (NFMAT)" : ""}
                  </label>
                  <input
                    id="mm02-followup"
                    className="input mono"
                    list="mm02-catalog-parts"
                    data-testid="mm02-follow-up-material"
                    placeholder="Replacement Part ID"
                    value={currentPlantDraft.followup_item_id}
                    onChange={(e) => updateCurrentPlant({ followup_item_id: e.target.value })}
                  />
                  <datalist id="mm02-catalog-parts">
                    {catalogItems.map((it) => (
                      <option key={it.id} value={it.id}>
                        {it.name}
                      </option>
                    ))}
                  </datalist>
                </div>
                <div className="field">
                  <label htmlFor="mm02-scrap" title={showSapCodes ? "SAP field: AUSSS" : undefined}>
                    Assembly Scrap %{showSapCodes ? " (AUSSS)" : ""}
                  </label>
                  <input
                    id="mm02-scrap"
                    className="input mono num"
                    data-testid="mm02-scrap-pct"
                    value={currentPlantDraft.assembly_scrap_pct}
                    onChange={(e) => updateCurrentPlant({ assembly_scrap_pct: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-subs">Approved Substitutes (CSV)</label>
                  <input
                    id="mm02-subs"
                    className="input mono"
                    placeholder="e.g. PRT-ALT-01, PRT-ALT-02"
                    value={currentPlantDraft.approved_substitutes}
                    onChange={(e) => updateCurrentPlant({ approved_substitutes: e.target.value })}
                  />
                </div>
              </div>
            )}

            {/* TAB 5: PURCHASING */}
            {activeTab === "purchasing" && (
              <div className="form-grid" data-testid="mm02-panel-purchasing">
                <div className="field">
                  <label htmlFor="mm02-purch-group" title={showSapCodes ? "SAP field: EKGRP" : undefined}>
                    Purchasing Group{showSapCodes ? " (EKGRP)" : ""}
                  </label>
                  <input
                    id="mm02-purch-group"
                    className="input mono"
                    data-testid="mm02-purchasing-group"
                    placeholder="e.g. P01"
                    value={currentPlantDraft.purchasing_group}
                    onChange={(e) => updateCurrentPlant({ purchasing_group: e.target.value })}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-pref-vendor">Preferred Vendor</label>
                  {vendorsList.length > 0 ? (
                    <select
                      id="mm02-pref-vendor"
                      className="select"
                      data-testid="mm02-preferred-vendor"
                      value={currentPlantDraft.preferred_vendor_id}
                      onChange={(e) => updateCurrentPlant({ preferred_vendor_id: e.target.value })}
                    >
                      <option value="">None selected</option>
                      {vendorsList.map((v) => (
                        <option key={v.id} value={v.id}>
                          {v.name} ({v.code || v.id})
                        </option>
                      ))}
                    </select>
                  ) : (
                    <input
                      id="mm02-pref-vendor"
                      className="input mono"
                      data-testid="mm02-preferred-vendor"
                      placeholder="Vendor ID"
                      value={currentPlantDraft.preferred_vendor_id}
                      onChange={(e) => updateCurrentPlant({ preferred_vendor_id: e.target.value })}
                    />
                  )}
                </div>
                <div className="field">
                  <label htmlFor="mm02-purch-cost">Standard Cost (6-dp)</label>
                  <input
                    id="mm02-purch-cost"
                    className="input mono num"
                    data-testid="mm02-purchasing-standard-cost"
                    disabled={lockFinanceFields}
                    title={lockFinanceFields ? "Finance or Admin permission required" : undefined}
                    value={standardCost}
                    onChange={(e) => setStandardCost(e.target.value)}
                  />
                </div>
                <div className="field">
                  <label htmlFor="mm02-plant-status" title={showSapCodes ? "SAP field: MMSTA" : undefined}>
                    Plant Material Status{showSapCodes ? " (MMSTA)" : ""}
                  </label>
                  <select
                    id="mm02-plant-status"
                    className="select"
                    data-testid="mm02-plant-material-status"
                    value={currentPlantDraft.material_status}
                    onChange={(e) => updateCurrentPlant({ material_status: e.target.value })}
                  >
                    {MATERIAL_STATUS_OPTIONS.map((opt) => (
                      <option key={opt.value} value={opt.value}>
                        {opt.label}
                      </option>
                    ))}
                  </select>
                </div>
                <div className="field" style={{ gridColumn: "1 / -1" }}>
                  <label
                    htmlFor="mm02-mtr-cert"
                    style={{ display: "inline-flex", alignItems: "center", gap: 8, cursor: "pointer" }}
                  >
                    <input
                      id="mm02-mtr-cert"
                      type="checkbox"
                      data-testid="mm02-require-mtr-cert"
                      checked={currentPlantDraft.require_mtr_cert}
                      onChange={(e) => updateCurrentPlant({ require_mtr_cert: e.target.checked })}
                    />
                    <span>
                      <strong>Require Mill Test Report (MTR) Certificate</strong> on goods receipt for this material
                    </span>
                  </label>
                </div>
              </div>
            )}
          </>
        )}
      </form>
    </DrawerModal>
  );
}
