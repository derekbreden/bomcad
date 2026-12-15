import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, GitBranch, Layers, Pencil, Plus, ShoppingCart, Sparkles, Trash2 } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { formatEnumLabel } from "../../lib/enumLabels";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomLineRecord,
  BomRecord,
  ItemRecord,
  ItemWhereUsedParentEntry,
  PlantRecord,
  PurchaseOrderRecord,
  VendorRecord,
} from "../../types/domain";

interface BomExplosionLine {
  id: string;
  name: string;
  level: number;
  makeOrBuy: "Make" | "Buy";
  unit: string;
  qtyPerAssembly: number;
  scrapPct: number;
  requiredQty: number;
  availableStock: number;
  onOrderQty: number;
  shortageQty: number;
  moqRoundedOrderQty: number;
  unitCost: number;
  extendedCost: number;
  rollupExtendedCost?: number;
  includedInRollup?: boolean;
  material: string;
  parentBomId?: string;
}

function isDraftRevisionLabel(rev: string): boolean {
  const upper = rev.trim().toUpperCase();
  return (
    !upper ||
    ["0", "00", "DRAFT", "WIP", "PRELIM", "PRELIMINARY"].includes(upper) ||
    /^(DRAFT|WIP)[-_]|[-_](DRAFT|WIP)$/.test(upper)
  );
}

const VALID_RUST_UNITS = new Set([
  "ea", "pair", "set", "pack", "roll",
  "mm", "cm", "m", "km", "in", "ft",
  "mg", "g", "kg", "lb", "oz",
  "mm3", "cm3", "ml", "l", "m3", "gal",
  "mm2", "cm2", "m2", "ft2",
  "sec", "min", "hr", "day", "amp", "volt", "watt", "kw",
]);

function normalizeRustUnit(raw: string | undefined): string {
  const lower = (raw ?? "ea").trim().toLowerCase();
  return VALID_RUST_UNITS.has(lower) ? lower : "ea";
}

function addDaysIso(days: number): string {
  const d = new Date();
  d.setDate(d.getDate() + days);
  const y = d.getFullYear();
  const m = String(d.getMonth() + 1).padStart(2, "0");
  const day = String(d.getDate()).padStart(2, "0");
  return `${y}-${m}-${day}`;
}

export function MaterialsBomView() {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    selectedPartId: ctxSelectedPartId,
    setSelectedPartId,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const [showSapCodes] = useShowSapCodes();

  const canEditBom = !isLiveServerConnected || caps.can_edit_engineering_master;
  const canCreatePo =
    !isLiveServerConnected || caps.can_create_draft_po || caps.can_manage_procurement;
  const canIssuePoDirectly =
    !isLiveServerConnected || caps.can_approve_po || caps.can_manage_procurement;
  const canRunAnalyzer =
    !isLiveServerConnected ||
    caps.can_write_draft ||
    caps.can_edit_planning_params ||
    caps.can_edit_engineering_master;

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const [buildQty, setBuildQty] = useState(15);
  const [datuv, setDatuv] = useState<string>(() => todayIsoDate());
  const [selectedBomId, setSelectedBomId] = useState<string>("");
  const [bomSelectionTouched, setBomSelectionTouched] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [poModalOpen, setPoModalOpen] = useState(false);
  const [poVendorId, setPoVendorId] = useState("");
  const [poExpectedDate, setPoExpectedDate] = useState(() => addDaysIso(14));
  const [poSaveAsDraft, setPoSaveAsDraft] = useState(!canIssuePoDirectly);
  const [creatingPo, setCreatingPo] = useState(false);
  const [runningAnalyzer, setRunningAnalyzer] = useState(false);
  const [analyzerResult, setAnalyzerResult] = useState<{
    shortagesAnalyzed: number;
    stagedCount: number;
  } | null>(null);

  // Inline Edit BOM Drawer state
  const [editBomOpen, setEditBomOpen] = useState(false);
  const [editBomParentId, setEditBomParentId] = useState("");
  const [editBomPlantId, setEditBomPlantId] = useState("");
  const [editBomRevision, setEditBomRevision] = useState("A");
  const [editBomBaseQty, setEditBomBaseQty] = useState("1");
  const [editBomLines, setEditBomLines] = useState<
    Array<{
      component_item_id: string;
      qty_per: string;
      unit: string;
      component_scrap_pct: string;
      operation_seq: string;
    }>
  >([]);
  const [savingBom, setSavingBom] = useState(false);

  // Where Used (CS15) reverse-BOM impact drawer
  const [whereUsedOpen, setWhereUsedOpen] = useState(false);
  const [whereUsedPartId, setWhereUsedPartId] = useState("");

  const bomsQuery = useQuery({
    queryKey: ["master", activeTenant, "boms"],
    queryFn: () => bomcadApi.listMaster<BomRecord>(activeTenant, "boms", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("BOM master query", bomsQuery.error, liveAuthenticated);

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("Items master query", itemsQuery.error, liveAuthenticated);

  const stockQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });

  const cadOverlayQuery = useQuery({
    queryKey: ["cad-materials-overlay", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getCadMaterialsOverlay(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const posQuery = useQuery({
    queryKey: ["master", activeTenant, "purchase-orders"],
    queryFn: () =>
      bomcadApi.listMaster<PurchaseOrderRecord>(activeTenant, "purchase-orders", {
        include_archived: false,
      }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const vendorsQuery = useQuery({
    queryKey: ["master", activeTenant, "vendors"],
    queryFn: () => bomcadApi.listMaster<VendorRecord>(activeTenant, "vendors", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const plantsQuery = useQuery({
    queryKey: ["master", activeTenant, "plants"],
    queryFn: () => bomcadApi.listMaster<PlantRecord>(activeTenant, "plants", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, whereUsedPartId.trim(), activeCompany],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, whereUsedPartId.trim(), activeCompany),
    enabled: liveAuthenticated && whereUsedOpen && whereUsedPartId.trim().length > 0,
    retry: false,
  });

  const liveBomEntries = useMemo(() => (bomsQuery.data?.items ?? []).filter((b) => !b.archived), [bomsQuery.data]);
  const liveBoms = useMemo<BomRecord[]>(() => liveBomEntries.map((b) => b.data), [liveBomEntries]);
  const liveItems = useMemo<ItemRecord[]>(() => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data), [itemsQuery.data]);
  const liveVendors = useMemo<VendorRecord[]>(() => (vendorsQuery.data?.items ?? []).filter((v) => !v.archived).map((v) => v.data), [vendorsQuery.data]);
  const tenantPlants = useMemo(() => {
    const byId = new Map<string, { id: string; name: string }>();
    for (const entry of plantsQuery.data?.items ?? []) {
      if (entry.archived) continue;
      const rec = entry.data as Partial<PlantRecord> & { id?: string };
      const id = String(rec?.plant_id ?? rec?.id ?? entry.id ?? "").trim();
      if (id && !byId.has(id)) byId.set(id, { id, name: String(rec?.name ?? "").trim() });
    }
    return Array.from(byId.values()).sort((a, b) => a.id.localeCompare(b.id));
  }, [plantsQuery.data]);
  const defaultPlantId = tenantPlants[0]?.id ?? `${activeCompany}-01`;

  useEffect(() => {
    setAnalyzerResult(null);
    setBomSelectionTouched(false);
  }, [activeTenant]);

  useNavHintListener(() => {
    if (consumeNavHint("bomcad.materials.tab") === "where-used") setWhereUsedOpen(true);
  });

  const itemById = useMemo(() => {
    const map = new Map<string, ItemRecord>();
    for (const it of liveItems) {
      map.set(it.id, it);
      if (it.sku && !map.has(it.sku)) map.set(it.sku, it);
    }
    return map;
  }, [liveItems]);

  const bomByParent = useMemo(() => {
    const effDate = datuv || todayIsoDate();
    const rank = (b: BomRecord) => {
      const partRev = String((itemById.get(b.parent_item_id) as { revision?: string | null } | undefined)?.revision ?? "").trim().toLowerCase();
      const revHit = Boolean(partRev) && (b.revision ?? "").trim().toLowerCase() === partRev;
      const to = (b.valid_to ?? "").trim();
      return revHit ? (!to ? 4 : 3) : !to ? 2.5 : to >= effDate ? 2 : 1;
    };
    const map = new Map<string, BomRecord>();
    for (const b of liveBoms) {
      const cur = map.get(b.parent_item_id);
      if (!cur || rank(b) > rank(cur) || (rank(b) === rank(cur) && (b.revision ?? "").trim().localeCompare((cur.revision ?? "").trim(), undefined, { numeric: true, sensitivity: "base" }) >= 0)) {
        map.set(b.parent_item_id, b);
      }
    }
    return map;
  }, [liveBoms, itemById, datuv]);

  const preferredBom = useMemo(
    () => (ctxSelectedPartId ? bomByParent.get(ctxSelectedPartId) : undefined) ?? (liveBoms[0] ? bomByParent.get(liveBoms[0].parent_item_id) : undefined) ?? liveBoms[0] ?? null,
    [bomByParent, ctxSelectedPartId, liveBoms],
  );

  useEffect(() => {
    if (!preferredBom) { if (selectedBomId !== "") setSelectedBomId(""); return; }
    if (!liveBoms.some((b) => b.id === selectedBomId) || (!bomSelectionTouched && selectedBomId !== preferredBom.id)) {
      setSelectedBomId(preferredBom.id);
    }
  }, [bomSelectionTouched, liveBoms, preferredBom, selectedBomId]);

  useEffect(() => {
    if (liveVendors.length > 0 && !poVendorId) setPoVendorId(liveVendors[0].id);
  }, [liveVendors, poVendorId]);

  // Combine GET /ledger/stock and GET /cad/materials-stock-overlay stock counts
  const freeStockByPart = useMemo(() => {
    const map = new Map<string, number>();
    const raw = stockQuery.data;
    if (raw && Array.isArray(raw.positions)) {
      for (const pos of raw.positions as Array<Record<string, unknown>>) {
        const partId = String(pos.part_id ?? "").trim();
        if (!partId) continue;
        // Only count unrestricted / nettable stock toward free build coverage
        const bucketRaw = pos.bucket;
        const bucketStr =
          typeof bucketRaw === "string"
            ? bucketRaw.toLowerCase()
            : bucketRaw && typeof bucketRaw === "object"
              ? String((bucketRaw as Record<string, unknown>).kind ?? "unrestricted").toLowerCase()
              : "unrestricted";
        if (bucketStr !== "unrestricted") continue;
        const onHand = parseDecimal(String(pos.on_hand ?? "0"));
        const reserved = parseDecimal(String(pos.reserved ?? "0"));
        const avail =
          pos.available !== undefined ? parseDecimal(String(pos.available)) : Math.max(0, onHand - reserved);
        map.set(partId, (map.get(partId) ?? 0) + Math.max(0, avail));
      }
    }
    const overlay = cadOverlayQuery.data;
    if (overlay && Array.isArray(overlay.parts)) {
      for (const p of overlay.parts as Array<Record<string, unknown>>) {
        const partId = String(p.part_id ?? p.item_id ?? p.id ?? "").trim();
        if (!partId || map.has(partId)) continue;
        const avail = parseDecimal(
          String(p.available ?? p.free_stock ?? p.on_hand ?? "0"),
        );
        map.set(partId, Math.max(0, avail));
      }
    }
    return map;
  }, [cadOverlayQuery.data, stockQuery.data]);

  // Open PO incoming quantities per item
  const onOrderByPart = useMemo(() => {
    const map = new Map<string, number>();
    for (const entry of posQuery.data?.items ?? []) {
      if (entry.archived) continue;
      const po = entry.data;
      if (po.status === "closed" || po.status === "cancelled" || po.status === "received") continue;
      for (const line of po.lines ?? []) {
        const ordered = parseDecimal(line.qty_ordered);
        const received = parseDecimal(line.qty_received ?? "0");
        const open = Math.max(0, ordered - received);
        if (open > 0) {
          map.set(line.item_id, (map.get(line.item_id) ?? 0) + open);
        }
      }
    }
    return map;
  }, [posQuery.data]);

  const activeBomEntry = useMemo(
    () => liveBomEntries.find((b) => b.data.id === (selectedBomId || preferredBom?.id)) ?? liveBomEntries[0] ?? null,
    [liveBomEntries, preferredBom?.id, selectedBomId],
  );
  const activeBom = activeBomEntry?.data ?? null;

  const isActiveBomReleased = useMemo(() => {
    if (!activeBom) return false;
    const rev = (activeBom.revision ?? "").trim();
    if (isDraftRevisionLabel(rev)) return false;
    const parentItem = itemById.get(activeBom.parent_item_id) as
      | (ItemRecord & { revision?: string | null })
      | undefined;
    const parentRev = typeof parentItem?.revision === "string" ? parentItem.revision.trim() : "";
    if (parentRev && parentRev.toLowerCase() === rev.toLowerCase()) {
      return true;
    }
    const today = todayIsoDate();
    return Boolean(activeBom.valid_to) || Boolean(activeBom.valid_from && activeBom.valid_from <= today);
  }, [activeBom, itemById]);

  const { lines, inactiveDatuvCount } = useMemo<{
    lines: BomExplosionLine[];
    inactiveDatuvCount: number;
  }>(() => {
    if (!isLiveServerConnected) {
      const qtyPer = [1, 1, 1, 2];
      return {
        inactiveDatuvCount: 0,
        lines: DEMO_ENGINEERING_PARTS.map((p, idx) => {
          const per = qtyPer[idx] ?? 1;
          const req = per * buildQty;
          const avail = Math.max(0, p.stockOnHand - p.stockReserved);
          const shortage = Math.max(0, req - avail);
          const unitCost = parseDecimal(p.unitCost);
          return {
            id: p.id,
            name: `${p.name} (Rev ${p.revision})`,
            level: 1,
            makeOrBuy: p.category === "Purchased" ? "Buy" : "Make",
            unit: "ea",
            qtyPerAssembly: per,
            scrapPct: 0,
            requiredQty: req,
            availableStock: avail,
            onOrderQty: p.stockOnOrder,
            shortageQty: shortage,
            moqRoundedOrderQty: shortage,
            unitCost,
            extendedCost: unitCost * req,
            material: p.material,
          };
        }),
      };
    }

    // Live Mode Path A: Multi-level explosion from active MasterStore BomRecord (filtered by DATUV)
    if (activeBom && activeBom.lines.length > 0) {
      const aggregated = new Map<string, BomExplosionLine>();
      const baseQty = Math.max(0.0001, parseDecimal(activeBom.base_qty) || 1);
      const effDate = datuv || todayIsoDate();
      let inactiveCount = 0;

      const isLineEffectiveOn = (line: BomRecord["lines"][number]): boolean => {
        const ext = line as BomRecord["lines"][number] & {
          effective_from?: string | null;
          effective_to?: string | null;
        };
        const from = String(ext.effective_from ?? line.valid_from ?? "").trim();
        const to = String(ext.effective_to ?? line.valid_to ?? "").trim();
        if (from && from > effDate) return false;
        if (to && to < effDate) return false;
        return true;
      };

      const explode = (
        bom: BomRecord,
        multiplier: number,
        level: number,
        visited: Set<string>,
        ancestorHasCost: boolean,
      ) => {
        const bBase = Math.max(0.0001, parseDecimal(bom.base_qty) || 1);
        for (const line of bom.lines) {
          if (line.is_by_product) continue;
          if (!isLineEffectiveOn(line)) {
            inactiveCount += 1;
            continue;
          }
          const rawQtyPer = parseDecimal(line.qty_per) / bBase;
          if (rawQtyPer <= 0) continue;
          const scrapPct = parseDecimal(line.component_scrap_pct ?? "0");
          const effectivePer = line.fixed_qty
            ? rawQtyPer
            : rawQtyPer * (1 + scrapPct / 100) * multiplier;
          const compId = line.component_item_id;
          const subBom = bomByParent.get(compId);
          const canRecurse = Boolean(subBom && !visited.has(compId) && level < 6);

          if (line.is_phantom && canRecurse && subBom) {
            const nextVisited = new Set(visited);
            nextVisited.add(compId);
            explode(subBom, effectivePer, level + 1, nextVisited, ancestorHasCost);
            continue;
          }

          const item = itemById.get(compId);
          const unitCost = parseDecimal(item?.standard_unit_cost_6dp ?? "0");
          const reqExact = line.fixed_qty ? rawQtyPer : effectivePer * buildQty;
          const reqRounded = Math.ceil(reqExact * 1000) / 1000;
          const avail = freeStockByPart.get(compId) ?? 0;
          const onOrder = onOrderByPart.get(compId) ?? 0;

          const existing = aggregated.get(compId);
          const totalReq = (existing?.requiredQty ?? 0) + reqRounded;
          const totalPer = (existing?.qtyPerAssembly ?? 0) + (line.fixed_qty ? rawQtyPer : effectivePer);
          const shortage = Math.max(0, Math.ceil((totalReq - avail) * 1000) / 1000);

          // Apply MOQ / rounding_value if configured in plant_mrp
          const firstPlantMrp = item?.plant_mrp ? Object.values(item.plant_mrp)[0] : undefined;
          const minLot = parseDecimal(firstPlantMrp?.min_lot_size ?? "0");
          const roundVal = parseDecimal(firstPlantMrp?.rounding_value ?? "0");
          let orderQty = shortage;
          if (orderQty > 0 && minLot > 0) orderQty = Math.max(orderQty, minLot);
          if (orderQty > 0 && roundVal > 0) orderQty = Math.ceil(orderQty / roundVal) * roundVal;

          const isBuy =
            item?.kind === "purchased" || item?.kind === "raw_bar_stock" || item?.kind === "service";
          const occurrenceContributesCost = !ancestorHasCost && (!canRecurse || unitCost > 0);
          const rollupExtendedCost =
            (existing?.rollupExtendedCost ?? 0) + (occurrenceContributesCost ? unitCost * reqRounded : 0);
          const includedInRollup = (existing?.includedInRollup ?? false) || occurrenceContributesCost;

          aggregated.set(compId, {
            id: compId,
            name: item ? item.name : compId,
            level: existing ? Math.min(existing.level, level) : level,
            makeOrBuy: isBuy ? "Buy" : "Make",
            unit: normalizeRustUnit(line.unit || item?.base_unit),
            qtyPerAssembly: Math.round(totalPer * 1000) / 1000,
            scrapPct,
            requiredQty: Math.round(totalReq * 1000) / 1000,
            availableStock: Math.round(avail * 1000) / 1000,
            onOrderQty: Math.round(onOrder * 1000) / 1000,
            shortageQty: Math.round(shortage * 1000) / 1000,
            moqRoundedOrderQty: Math.round(orderQty * 1000) / 1000,
            unitCost,
            extendedCost: unitCost * totalReq,
            rollupExtendedCost,
            includedInRollup,
            material: item?.description || (item?.kind ? formatEnumLabel(item.kind) : "Component"),
            parentBomId: bom.id,
          });

          if (canRecurse && subBom) {
            const nextVisited = new Set(visited);
            nextVisited.add(compId);
            explode(subBom, effectivePer, level + 1, nextVisited, ancestorHasCost || unitCost > 0);
          }
        }
      };

      const visited = new Set<string>([activeBom.parent_item_id]);
      explode(activeBom, 1 / (baseQty / baseQty), 1, visited, false);
      return { lines: Array.from(aggregated.values()), inactiveDatuvCount: inactiveCount };
    }

    // Live Mode Path B: CAD Materials Stock Overlay parts if returned
    const overlayParts = Array.isArray(cadOverlayQuery.data?.parts)
      ? (cadOverlayQuery.data.parts as Array<Record<string, unknown>>)
      : [];
    if (overlayParts.length > 0) {
      return {
        inactiveDatuvCount: 0,
        lines: overlayParts.map((p, idx) => {
          const id = String(p.part_id ?? p.item_id ?? p.id ?? `PART-${idx + 1}`);
          const item = itemById.get(id);
          const per = Math.max(1, parseDecimal(String(p.qty_per ?? "1")));
          const req = per * buildQty;
          const avail =
            freeStockByPart.get(id) ??
            parseDecimal(String(p.available ?? p.free_stock ?? p.on_hand ?? "0"));
          const onOrder = onOrderByPart.get(id) ?? 0;
          const shortage = Math.max(0, req - avail);
          const unitCost = parseDecimal(
            String(p.unit_cost ?? item?.standard_unit_cost_6dp ?? "0"),
          );
          return {
            id,
            name: String(p.name ?? item?.name ?? id),
            level: 1,
            makeOrBuy: item?.kind === "purchased" || item?.kind === "raw_bar_stock" ? "Buy" : "Make",
            unit: normalizeRustUnit(item?.base_unit),
            qtyPerAssembly: per,
            scrapPct: 0,
            requiredQty: req,
            availableStock: avail,
            onOrderQty: onOrder,
            shortageQty: shortage,
            moqRoundedOrderQty: shortage,
            unitCost,
            extendedCost: unitCost * req,
            material: String(p.material ?? item?.description ?? (item?.kind ? formatEnumLabel(item.kind) : "CAD Part")),
          };
        }),
      };
    }

    // Live Mode Path C: Flat catalog preview from live Master Data items
    return {
      inactiveDatuvCount: 0,
      lines: liveItems.map((it) => {
        const per = 1;
        const req = per * buildQty;
        const avail = freeStockByPart.get(it.id) ?? 0;
        const onOrder = onOrderByPart.get(it.id) ?? 0;
        const shortage = Math.max(0, req - avail);
        const unitCost = parseDecimal(it.standard_unit_cost_6dp);
        const isBuy = it.kind === "purchased" || it.kind === "raw_bar_stock" || it.kind === "service";
        return {
          id: it.id,
          name: it.name,
          level: 1,
          makeOrBuy: isBuy ? "Buy" : "Make",
          unit: normalizeRustUnit(it.base_unit),
          qtyPerAssembly: per,
          scrapPct: 0,
          requiredQty: req,
          availableStock: avail,
          onOrderQty: onOrder,
          shortageQty: shortage,
          moqRoundedOrderQty: shortage,
          unitCost,
          extendedCost: unitCost * req,
          material: it.description || formatEnumLabel(it.kind),
        };
      }),
    };
  }, [
    activeBom,
    bomByParent,
    buildQty,
    cadOverlayQuery.data,
    datuv,
    freeStockByPart,
    isLiveServerConnected,
    itemById,
    liveItems,
    onOrderByPart,
  ]);

  const totalCost = lines.reduce((sum, l) => sum + (l.rollupExtendedCost ?? l.extendedCost), 0);
  const hasNestedRollupLines = lines.some((l) => l.includedInRollup === false);
  const shortageLines = lines.filter((l) => l.shortageQty > 0);
  const buyShortageLines = shortageLines.filter((l) => l.makeOrBuy === "Buy");
  const makeShortageLines = shortageLines.filter((l) => l.makeOrBuy === "Make");
  const buyShortageValue = buyShortageLines.reduce((acc, l) => acc + l.shortageQty * l.unitCost, 0);
  const { limitingCoverage, limitingPartId } = useMemo(() => {
    if (lines.length === 0) return { limitingCoverage: 0, limitingPartId: null as string | null };
    let minCov = Number.POSITIVE_INFINITY;
    let limId: string | null = null;
    for (const l of lines) {
      if (l.qtyPerAssembly <= 0) continue;
      const cov = Math.floor(l.availableStock / l.qtyPerAssembly);
      if (cov < minCov) {
        minCov = cov;
        limId = l.id;
      }
    }
    return {
      limitingCoverage: Number.isFinite(minCov) ? minCov : 0,
      limitingPartId: limId,
    };
  }, [lines]);

  const handleRunShortageAnalyzer = async () => {
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview shortage scan: ${shortageLines.length} lines short`,
        detail: "Connect to your Bomcad workspace to stage purchase proposals for approval.",
      });
      return;
    }
    if (!liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to analyze material shortages and stage proposals for review.",
      });
      return;
    }
    setRunningAnalyzer(true);
    try {
      const res = await bomcadApi.runShortageAnalyzer(activeTenant, {
        company: activeCompany,
        stage_proposals: true,
        ...(activeBom?.plant_id ? { plant: activeBom.plant_id } : {}),
        ...(activeBom?.parent_item_id
          ? { rush_part_id: activeBom.parent_item_id, rush_qty: String(buildQty) }
          : {}),
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["proposals", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["proposals-badge", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      const report = (
        res.report && typeof res.report === "object" ? res.report : res
      ) as Record<string, unknown>;
      const stagedArr = Array.isArray(report.staged_proposals)
        ? (report.staged_proposals as unknown[])
        : Array.isArray(res.staged_proposals)
          ? (res.staged_proposals as unknown[])
          : [];
      const stagedCount =
        stagedArr.length > 0
          ? stagedArr.length
          : Number(
              report.proposals_created ??
                report.staged_count ??
                res.proposals_created ??
                res.staged_count ??
                0,
            );
      const shortagesArr = Array.isArray(report.shortages)
        ? (report.shortages as unknown[])
        : Array.isArray(report.recommendations)
          ? (report.recommendations as unknown[])
          : [];
      const shortagesAnalyzed = Number(
        report.shortages_analyzed ?? shortagesArr.length ?? 0,
      );
      setAnalyzerResult({ shortagesAnalyzed, stagedCount });
      pushToast({
        tone: "ok",
        title: "Shortage analysis complete",
        detail:
          stagedCount > 0
            ? `Analyzed ${shortagesAnalyzed} shortage(s) and staged ${stagedCount} proposal(s) for review in Approvals.`
            : shortagesAnalyzed > 0
              ? `Analyzed ${shortagesAnalyzed} shortage(s); no new purchase proposals needed staging.`
              : "All BOM requirements checked against current inventory and open orders.",
      });
    } catch (err) {
      reportApiError("Shortage Analyzer", err);
    } finally {
      setRunningAnalyzer(false);
    }
  };

  const handleCreateShortagePo = async () => {
    if (buyShortageLines.length === 0) {
      pushToast({
        tone: "info",
        title: "No purchased shortage lines to order",
        detail:
          makeShortageLines.length > 0
            ? `${makeShortageLines.length} in-house Make part(s) are short and need a Work Order in Planning.`
            : "All purchased BOM components are covered by available stock.",
      });
      setPoModalOpen(false);
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview Shortage PO (${buyShortageLines.length} purchased lines)`,
        detail: `Total purchased shortage value ${formatMoney(buyShortageValue)}. Connect to your Bomcad workspace to save this draft PO.`,
      });
      setPoModalOpen(false);
      return;
    }
    if (!liveAuthenticated) {
      pushToast({
        tone: "info",
        title: "Sign in required",
        detail: "Sign in to create a draft purchase order.",
      });
      return;
    }

    const vendorId = poVendorId.trim() || liveVendors[0]?.id || "VEND-SHORTAGE";
    const selectedVendor = liveVendors.find((v) => v.id === vendorId);
    const poCurrency = selectedVendor?.currency?.trim().toUpperCase() || "USD";
    const effectiveDraft = !canIssuePoDirectly || poSaveAsDraft;
    const poStatus = effectiveDraft ? "draft" : "issued";
    const poId = `PO-BOM-${Date.now().toString().slice(-6)}`;
    const plantId = activeBom?.plant_id || defaultPlantId;
    const expectedDate = poExpectedDate || addDaysIso(14);
    const poPayload = {
      id: poId,
      company: activeCompany,
      plant_id: plantId,
      vendor_id: vendorId,
      order_date: todayIsoDate(),
      expected_date: expectedDate,
      required_date: expectedDate,
      currency: poCurrency,
      status: poStatus,
      lines: buyShortageLines.map((l, idx) => ({
        line_no: idx + 1,
        item_id: l.id,
        description: l.name,
        unit_cost: l.unitCost.toFixed(6),
        unit: normalizeRustUnit(l.unit),
        qty_ordered: String(l.moqRoundedOrderQty || l.shortageQty),
        required_date: expectedDate,
      })),
    };
    setCreatingPo(true);
    try {
      if (caps.can_manage_procurement) {
        await bomcadApi.createMaster(activeTenant, "purchase-orders", poPayload);
      } else {
        await bomcadApi.createProcurePurchaseOrder(activeTenant, poPayload);
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: effectiveDraft ? `Saved Draft Shortage PO ${poId}` : `Issued Shortage PO ${poId}`,
        detail: `${buyShortageLines.length} purchased component line(s) for vendor ${vendorId}${
          effectiveDraft
            ? " (saved as Draft)."
            : showSapCodes
              ? " — immediately included in MD04 planning."
              : " — immediately included in supply planning."
        }${
          makeShortageLines.length > 0
            ? ` (${makeShortageLines.length} Make part(s) skipped — schedule a Work Order.)`
            : ""
        }`,
      });
      setPoModalOpen(false);
    } catch (err) {
      reportApiError("Create Shortage PO", err);
    } finally {
      setCreatingPo(false);
    }
  };

  const handleReviseViaEco = () => {
    const part = activeBom?.parent_item_id || ctxSelectedPartId || "";
    if (part) setSelectedPartId(part);
    emitNavHints({
      "bomcad.eco.tab": "queue",
      ...(part ? { "bomcad.eco.revisePartId": part } : {}),
      ...(activeBom?.revision ? { "bomcad.eco.reviseFromRev": activeBom.revision } : {}),
    });
    setWhereUsedOpen(false);
    navigate("eng.eco");
  };

  const handleOpenMasterBom = () => {
    const hints: Record<string, string> = { "bomcad.master.kind": "boms" };
    if (activeBom?.id) {
      hints["bomcad.master.focusId"] = activeBom.id;
    }
    emitNavHints(hints);
    navigate("ops.master");
  };

  const handleOpenEditBom = () => {
    if (!canEditBom) return;
    if (activeBom) {
      setEditBomParentId(activeBom.parent_item_id);
      setEditBomPlantId(activeBom.plant_id || "");
      setEditBomRevision(activeBom.revision || "A");
      setEditBomBaseQty(activeBom.base_qty || "1");
      setEditBomLines(
        (activeBom.lines ?? []).map((l) => ({
          component_item_id: l.component_item_id,
          qty_per: l.qty_per || "1",
          unit: normalizeRustUnit(l.unit),
          component_scrap_pct: l.component_scrap_pct ?? "0",
          operation_seq: l.operation_seq !== undefined ? String(l.operation_seq) : "10",
        })),
      );
    } else {
      setEditBomParentId(ctxSelectedPartId || liveItems[0]?.id || "");
      setEditBomPlantId("");
      setEditBomRevision("A");
      setEditBomBaseQty("1");
      setEditBomLines(
        lines.slice(0, 8).map((l) => ({
          component_item_id: l.id,
          qty_per: String(l.qtyPerAssembly || 1),
          unit: normalizeRustUnit(l.unit),
          component_scrap_pct: String(l.scrapPct || 0),
          operation_seq: "10",
        })),
      );
    }
    setEditBomOpen(true);
  };

  const handleSaveBom = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canEditBom) return;
    const parentId = editBomParentId.trim();
    const cleanedLines: BomLineRecord[] = editBomLines
      .filter((row) => row.component_item_id.trim().length > 0)
      .map((row) => {
        const opNum = Number(row.operation_seq);
        const scrapNum = parseDecimal(row.component_scrap_pct);
        return {
          component_item_id: row.component_item_id.trim(),
          qty_per: row.qty_per.trim() || "1",
          unit: normalizeRustUnit(row.unit),
          ...(scrapNum > 0 ? { component_scrap_pct: String(scrapNum) } : {}),
          ...(Number.isFinite(opNum) && opNum > 0 ? { operation_seq: Math.round(opNum) } : {}),
        };
      });
    if (!parentId || cleanedLines.length === 0) {
      pushToast({ tone: "warn", title: "Parent part and at least one BOM component are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview BOM saved (${cleanedLines.length} lines)`,
        detail: "Connect to your Bomcad workspace to persist BOM edits.",
      });
      setEditBomOpen(false);
      return;
    }
    setSavingBom(true);
    const resolvedPlantId = editBomPlantId.trim() || (activeBom ? activeBom.plant_id || defaultPlantId : defaultPlantId);
    try {
      if (activeBomEntry && activeBom) {
        const updatedRecord: BomRecord = {
          ...activeBom,
          plant_id: resolvedPlantId,
          parent_item_id: parentId,
          revision: editBomRevision.trim() || activeBom.revision || "A",
          base_qty: editBomBaseQty.trim() || "1",
          lines: cleanedLines,
        };
        await bomcadApi.updateMaster(activeTenant, "boms", activeBomEntry.id, activeBomEntry.version, updatedRecord as unknown as Record<string, unknown>);
        pushToast({ tone: "ok", title: `Updated BOM ${activeBom.id} (${cleanedLines.length} lines)` });
      } else {
        const bomId = `BOM-${parentId}-${(editBomRevision.trim() || "A").toUpperCase()}`;
        const newRecord: BomRecord = {
          id: bomId,
          company: activeCompany,
          plant_id: resolvedPlantId,
          parent_item_id: parentId,
          revision: editBomRevision.trim() || "A",
          base_qty: editBomBaseQty.trim() || "1",
          lines: cleanedLines,
        };
        await bomcadApi.createMaster(activeTenant, "boms", newRecord as unknown as Record<string, unknown>);
        setSelectedBomId(bomId);
        pushToast({ tone: "ok", title: `Created BOM ${bomId}` });
      }
      await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "boms"] });
      setEditBomOpen(false);
    } catch (err) {
      reportApiError("Save BOM", err);
    } finally {
      setSavingBom(false);
    }
  };

  const openWhereUsedForPart = (partId?: string) => {
    const resolved =
      partId?.trim() ||
      selectedId ||
      ctxSelectedPartId ||
      lines[0]?.id ||
      activeBom?.parent_item_id ||
      liveItems[0]?.id ||
      "";
    setWhereUsedPartId(resolved);
    setWhereUsedOpen(true);
  };

  useEffect(() => {
    if (whereUsedOpen && !whereUsedPartId) {
      const fallback =
        selectedId || ctxSelectedPartId || lines[0]?.id || activeBom?.parent_item_id || liveItems[0]?.id || "";
      if (fallback) setWhereUsedPartId(fallback);
    }
  }, [whereUsedOpen, whereUsedPartId, selectedId, ctxSelectedPartId, lines, activeBom, liveItems]);

  const whereUsedParents = useMemo<ItemWhereUsedParentEntry[]>(() => {
    if (isLiveServerConnected) {
      return whereUsedQuery.data?.parents ?? [];
    }
    if (!whereUsedPartId.trim()) return [];
    const matched = DEMO_ENGINEERING_PARTS.find((p) => p.id === whereUsedPartId.trim());
    if (!matched) return [];
    return [
      {
        parent_part_id: "ASM-PUMP-400",
        parent_name: "Hydraulic Manifold Pump Assembly",
        parent_rev: "C",
        via_child_part_id: matched.id,
        depth: 1,
        qty_per: "1",
        effective_qty_per: "1",
        cumulative_qty_per: "1",
        unit: "ea",
        bom_id: "BOM-PUMP-400-C",
        open_work_orders: 1,
        open_sales_orders: 1,
        open_work_order_ids: ["WO-8821"],
        open_sales_order_ids: ["SO-2026-104"],
      },
    ];
  }, [isLiveServerConnected, whereUsedQuery.data, whereUsedPartId]);

  const whereUsedStats = useMemo(() => {
    const totalParents = whereUsedParents.length;
    const maxDepth = whereUsedParents.reduce((m, p) => Math.max(m, p.depth || 1), 0);
    const woSet = new Set<string>();
    const soSet = new Set<string>();
    let woCount = 0;
    let soCount = 0;
    for (const p of whereUsedParents) {
      if (p.open_work_order_ids?.length) {
        for (const id of p.open_work_order_ids) woSet.add(id);
      } else {
        woCount += p.open_work_orders || 0;
      }
      if (p.open_sales_order_ids?.length) {
        for (const id of p.open_sales_order_ids) soSet.add(id);
      } else {
        soCount += p.open_sales_orders || 0;
      }
    }
    return {
      totalParents,
      maxDepth,
      openWos: woSet.size > 0 ? woSet.size : woCount,
      openSos: soSet.size > 0 ? soSet.size : soCount,
    };
  }, [whereUsedParents]);

  const handleInspectBomLine = (line: BomExplosionLine) => {
    setSelectedId(line.id);
    inspect({
      id: line.id,
      kind: `BOM ${line.makeOrBuy} Line`,
      area: "engineering",
      title: line.name,
      status: {
        label: line.shortageQty > 0 ? `Short ${line.shortageQty}` : "Stock Covered",
        tone: line.shortageQty > 0 ? "red" : "green",
      },
      deepLink: `bomcad://${activeTenant}/engineering/materials/${line.id}`,
      sections: [
        {
          title: "Requirement & Cost",
          items: [
            { label: showSapCodes ? "Effective Date (DATUV)" : "Effective Date", value: datuv, mono: true },
            { label: "BOM Level", value: `Level ${line.level}`, mono: true },
            { label: "Qty / Assembly", value: `${line.qtyPerAssembly} ${line.unit}`, mono: true },
            ...(line.scrapPct > 0
              ? [{ label: "Component Scrap", value: `${line.scrapPct}%`, mono: true }]
              : []),
            { label: "Total Required", value: `${line.requiredQty} ${line.unit}`, mono: true },
            { label: "Free Stock", value: `${line.availableStock} ${line.unit}`, mono: true },
            { label: "On Order (Open PO)", value: `${line.onOrderQty} ${line.unit}`, mono: true },
            {
              label: "Net Shortage",
              value: `${line.shortageQty} ${line.unit}`,
              mono: true,
              tone: line.shortageQty > 0 ? "red" : "green",
            },
            ...(line.moqRoundedOrderQty > line.shortageQty
              ? [
                  {
                    label: "MOQ / Pack Order Qty",
                    value: `${line.moqRoundedOrderQty} ${line.unit}`,
                    mono: true,
                  },
                ]
              : []),
            { label: "Unit Cost", value: formatMoney(line.unitCost), mono: true },
            { label: "Extended Cost", value: formatMoney(line.extendedCost), mono: true },
          ],
        },
      ],
    });
  };

  const activeAssemblySubtitle = !isLiveServerConnected
    ? "ASM-PUMP-400 Rev C"
    : activeBom
      ? `${activeBom.parent_item_id} Rev ${activeBom.revision} (${activeBom.id})`
      : `${activeTenant} catalog`;

  return (
    <>
      <div className="view-header">
        <div style={{ display: "flex", alignItems: "center", gap: 10, flexWrap: "wrap" }}>
          <h1 className="view-title">Materials &amp; Bill of Materials</h1>
          <span className="badge badge-neutral mono">{activeAssemblySubtitle}</span>
          {activeBom && (
            <span
              className={`badge ${isActiveBomReleased ? "badge-green" : "badge-neutral"}`}
              data-testid="bom-lifecycle-badge"
            >
              {isActiveBomReleased ? "● Released" : "○ Draft"}
            </span>
          )}
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          {isLiveServerConnected && liveBoms.length > 0 && (
            <select
              className="select mono"
              style={{ minWidth: 280, maxWidth: 440, width: "auto" }}
              value={selectedBomId}
              onChange={(e) => { setBomSelectionTouched(true); setSelectedBomId(e.target.value); }}
              aria-label="Select assembly BOM"
            >
              {liveBoms.map((b) => {
                const eff = datuv || todayIsoDate();
                const n = b.lines.filter((ln) => { const to = String((ln as BomLineRecord & { effective_to?: string | null }).effective_to ?? ln.valid_to ?? "").trim(); return !to || to >= eff; }).length;
                const meta = [(b.plant_id ?? "").trim() && `Plant ${b.plant_id.trim()}`, (b.alt_bom ?? "").trim() && `Alt ${b.alt_bom?.trim()}`].filter(Boolean).join(" · ");
                return <option key={b.id} value={b.id}>{b.parent_item_id} · Rev {b.revision || "A"}{meta ? ` · ${meta}` : ""} ({n} {n === 1 ? "line" : "lines"})</option>;
              })}
            </select>
          )}

          <div className="segmented" role="group" aria-label="Build quantity presets">
            {[50, 250, 1000].map((preset) => (
              <button
                key={preset}
                type="button"
                data-testid={`bom-qty-preset-${preset}`}
                className={buildQty === preset ? "active" : ""}
                onClick={() => setBuildQty(preset)}
              >
                {preset.toLocaleString()}
              </button>
            ))}
          </div>

          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <span>Build Qty:</span>
            <input
              type="number"
              min={1}
              max={100000}
              className="input mono num"
              style={{ width: 84 }}
              value={buildQty}
              onChange={(e) => {
                const n = Number(e.target.value);
                setBuildQty(Math.max(1, Math.min(100000, Number.isFinite(n) ? Math.floor(n) : 1)));
              }}
            />
          </label>

          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <span>{showSapCodes ? "Effective (DATUV):" : "Effective Date:"}</span>
            <input
              type="date"
              className="input mono"
              data-testid="bom-datuv-picker"
              aria-label={showSapCodes ? "Effective Date (DATUV)" : "Effective Date"}
              style={{ width: 132 }}
              value={datuv}
              onChange={(e) => setDatuv(e.target.value || todayIsoDate())}
            />
          </label>

          {canCreatePo && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="create-shortage-po-btn"
              disabled={buyShortageLines.length === 0}
              title={
                buyShortageLines.length === 0 && makeShortageLines.length > 0
                  ? "Shortages are in-house Make parts — schedule a Work Order in Planning"
                  : "Create a draft purchase order for purchased component shortages"
              }
              onClick={() => {
                if (!canIssuePoDirectly) setPoSaveAsDraft(true);
                setPoModalOpen(true);
              }}
            >
              <ShoppingCart size={13} />
              <span>
                Create Shortage PO{buyShortageLines.length > 0 ? ` (${buyShortageLines.length} Buy)` : ""}
              </span>
            </button>
          )}

          {isLiveServerConnected && canRunAnalyzer && (
            <button
              type="button"
              className="btn"
              disabled={runningAnalyzer}
              onClick={() => void handleRunShortageAnalyzer()}
            >
              <Sparkles size={13} />
              <span>{runningAnalyzer ? "Scanning…" : "Run Shortage Analyzer"}</span>
            </button>
          )}

          <button
            type="button"
            className="btn"
            data-testid="bom-where-used-btn"
            onClick={() => openWhereUsedForPart()}
          >
            <GitBranch size={13} />
            <span>{showSapCodes ? "Where Used (CS15)" : "Where Used"}</span>
          </button>

          {canEditBom &&
            (isActiveBomReleased ? (
              <button
                type="button"
                className="btn"
                data-testid="bom-revise-eco-btn"
                title="Released BOM revisions are controlled through Engineering Change Orders"
                onClick={handleReviseViaEco}
              >
                <GitBranch size={13} />
                <span>Revise via ECO</span>
              </button>
            ) : (
              <button
                type="button"
                className="btn"
                data-testid="bom-edit-btn"
                onClick={handleOpenEditBom}
              >
                <Pencil size={13} />
                <span>Edit BOM</span>
              </button>
            ))}
        </div>
      </div>

      {analyzerResult && (
        <div
          className="banner banner-ok"
          data-testid="shortage-analyzer-result-banner"
          style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}
        >
          <span>
            <strong>Shortage analysis complete:</strong> Evaluated {analyzerResult.shortagesAnalyzed} shortage(s)
            {analyzerResult.stagedCount > 0
              ? ` and staged ${analyzerResult.stagedCount} purchase proposal(s) for review.`
              : "."}
          </span>
          {analyzerResult.stagedCount > 0 && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="open-approvals-from-bom-btn"
              onClick={() => navigate("ops.review")}
            >
              <ArrowUpRight size={13} />
              <span>Review in Approvals</span>
            </button>
          )}
        </div>
      )}

      {buyShortageLines.length === 0 && makeShortageLines.length > 0 && (
        <div
          className="banner banner-info"
          style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}
        >
          <span>
            All {makeShortageLines.length} shortage component(s) are manufactured in-house (<strong>Make</strong>:{" "}
            <span className="mono">{makeShortageLines.map((l) => l.id).join(", ")}</span>) and need a Work Order rather than a supplier PO.
          </span>
          <button type="button" className="btn" onClick={() => navigate("ops.planning")}>
            <ArrowUpRight size={13} />
            <span>Plan Work Orders</span>
          </button>
        </div>
      )}

      {isLiveServerConnected && !bomsQuery.isLoading && liveBoms.length === 0 && lines.length > 0 && (
        <div className="banner banner-info">
          <span>
            No multi-level BOM record found yet — displaying Master Data items with stock overlay. Create a BOM in Master Data to model parent/child assembly quantities and scrap rates.
          </span>
        </div>
      )}

      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Total Material Rollup</span>
          <span className="kpi-value">{formatMoney(totalCost)}</span>
          <span className="kpi-sub">
            {formatMoney(buildQty > 0 ? totalCost / buildQty : 0)} / unit
            {hasNestedRollupLines ? " · Level-1 rollup" : ""}
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Stock Covers Builds</span>
          <span className="kpi-value">{limitingCoverage.toLocaleString()} asm</span>
          <span className="kpi-sub">
            {limitingPartId ? `Limited by ${limitingPartId}` : "No BOM components"}
          </span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Shortage Lines</span>
          <span
            className="kpi-value"
            style={{ color: shortageLines.length > 0 ? "var(--status-red)" : "var(--status-green)" }}
          >
            {shortageLines.length} / {lines.length}
          </span>
          <span className="kpi-sub">
            {shortageLines.length > 0
              ? `${buyShortageLines.length} Buy (${formatMoney(buyShortageValue)}) · ${makeShortageLines.length} Make`
              : "All components covered by free stock"}
          </span>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Layers size={14} />
            <span>Exploded BOM · Build {buildQty} Units</span>
          </h2>
          <div style={{ display: "inline-flex", alignItems: "center", gap: 6, flexWrap: "wrap" }}>
            <span className="badge badge-neutral mono date-cell">
              {showSapCodes ? `DATUV ${datuv}` : `Effective ${datuv}`}
            </span>
            {inactiveDatuvCount > 0 && (
              <span
                className="badge badge-amber mono"
                data-testid="bom-datuv-filtered-badge"
                title={
                  showSapCodes
                    ? "BOM lines whose effective_from/effective_to window excludes the selected DATUV date are hidden"
                    : "BOM lines outside the selected effective date window are hidden"
                }
              >
                {inactiveDatuvCount} expired/future hidden
              </span>
            )}
            {isLiveServerConnected && (
              <span className="badge badge-teal mono">
                {bomsQuery.isLoading || itemsQuery.isLoading
                  ? "Loading BOM…"
                  : `${lines.length} component ${lines.length === 1 ? "line" : "lines"}`}
              </span>
            )}
          </div>
        </div>
        {isLiveServerConnected && !bomsQuery.isLoading && !itemsQuery.isLoading && lines.length === 0 ? (
          <div className="card-body" style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 12, flexWrap: "wrap" }}>
            <span style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              {inactiveDatuvCount > 0
                ? `All ${inactiveDatuvCount} BOM line(s) are outside the selected Effective Date (${datuv}). Choose another date or update effectivity in Master Data.`
                : (
                  <>
                    No BOMs or items found in <strong className="mono">{activeTenant}</strong> yet. Add items and BOM structures in Master Data or sync a CAD project.
                  </>
                )}
            </span>
            <button type="button" className="btn btn-primary" onClick={() => navigate("ops.master")}>
              <ArrowUpRight size={13} />
              <span>Open Master Data</span>
            </button>
          </div>
        ) : (
          <div className="table-wrap" style={{ ["--cell-px" as string]: "7px" }}>
            <table
              className="data-table"
              data-testid="bom-explosion-table"
              style={{ tableLayout: "fixed", width: "100%", minWidth: 960 }}
            >
              <colgroup>
                <col style={{ width: 142 }} />
                <col />
                <col style={{ width: 54 }} />
                <col style={{ width: 68 }} />
                <col style={{ width: 64 }} />
                <col style={{ width: 104 }} />
                <col style={{ width: 74 }} />
                <col style={{ width: 68 }} />
                <col style={{ width: 76 }} />
                <col style={{ width: 126 }} />
              </colgroup>
              <thead>
                <tr>
                  <th>Component</th>
                  <th>Description</th>
                  <th>Source</th>
                  <th className="align-right">Qty / Asm</th>
                  <th className="align-right">Required</th>
                  <th className="align-right">Free Stock</th>
                  <th className="align-right">Status</th>
                  <th className="align-right">Unit Cost</th>
                  <th className="align-right">Extended</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {lines.map((line) => (
                  <tr
                    key={line.id}
                    className={selectedId === line.id ? "selected" : undefined}
                    onClick={() => handleInspectBomLine(line)}
                  >
                    <td
                      className="mono"
                      title={line.id}
                      style={{
                        fontWeight: 650,
                        whiteSpace: "nowrap",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        paddingLeft: 7 + (line.level - 1) * 14,
                      }}
                    >
                      {line.level > 1 ? `↳ ${line.id}` : line.id}
                    </td>
                    <td
                      title={line.name}
                      style={{
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {line.name}
                    </td>
                    <td>
                      <span className={`badge ${line.makeOrBuy === "Make" ? "badge-teal" : "badge-blue"}`}>
                        {line.makeOrBuy}
                      </span>
                    </td>
                    <td
                      className="align-right mono num nowrap"
                      title={
                        line.scrapPct > 0
                          ? `${line.qtyPerAssembly} (+${line.scrapPct}% scrap)`
                          : `${line.qtyPerAssembly} ${line.unit}`
                      }
                    >
                      {line.qtyPerAssembly} {line.unit}
                    </td>
                    <td className="align-right mono num nowrap">{line.requiredQty}</td>
                    <td
                      className="align-right mono num nowrap"
                      title={`Free Stock: ${line.availableStock} · On Order: ${line.onOrderQty}`}
                    >
                      <div>{line.availableStock}</div>
                      {line.onOrderQty > 0 && (
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--accent)", lineHeight: 1.1 }}>
                          +{line.onOrderQty} on order
                        </div>
                      )}
                    </td>
                    <td className="align-right nowrap">
                      {line.shortageQty > 0 ? (
                        <span className="status-signal err mono num">
                          <span className="dot" />
                          <span>-{line.shortageQty}</span>
                        </span>
                      ) : (
                        <span className="status-signal ok">
                          <span className="dot" />
                          <span>Covered</span>
                        </span>
                      )}
                    </td>
                    <td className="align-right money nowrap">{formatMoney(line.unitCost)}</td>
                    <td
                      className="align-right money nowrap"
                      style={line.includedInRollup === false ? { color: "var(--text-muted)" } : undefined}
                      title={
                        line.includedInRollup === false
                          ? "Included in parent subassembly standard cost"
                          : undefined
                      }
                    >
                      {formatMoney(line.extendedCost)}
                    </td>
                    <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                      <RowActionMenu
                        menuLabel={`Actions for ${line.id}`}
                        primary={{
                          label: "Where-Used",
                          testId: `bom-row-where-used-${line.id}`,
                          title: showSapCodes
                            ? `Show multi-level Where Used (CS15) for ${line.id}`
                            : `Show multi-level Where Used for ${line.id}`,
                          onClick: () => openWhereUsedForPart(line.id),
                        }}
                        overflow={[
                          {
                            label: "Open in Parts & 3D",
                            onClick: () => {
                              setSelectedPartId(line.id);
                              navigate("eng.parts");
                            },
                          },
                          {
                            label: "Start ECO",
                            disabled: !canEditBom,
                            onClick: () => {
                              setSelectedPartId(line.id);
                              navigate("eng.eco");
                            },
                          },
                          {
                            label: "Inspect details",
                            dividerBefore: true,
                            onClick: () => handleInspectBomLine(line),
                          },
                        ]}
                      />
                    </td>
                  </tr>
                ))}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Create Shortage PO Drawer (Purchased / Buy components only) */}
      <DrawerModal
        open={poModalOpen}
        onClose={() => setPoModalOpen(false)}
        title="Create Shortage Purchase Order"
        subtitle={
          poSaveAsDraft
            ? `Stage ${buyShortageLines.length} purchased (Buy) shortage line(s) for Build Qty ${buildQty.toLocaleString()} as a Draft PO.`
            : `Issue ${buyShortageLines.length} purchased (Buy) shortage line(s) for Build Qty ${buildQty.toLocaleString()} directly so supply enters ${showSapCodes ? "MD04" : "planning"} immediately.`
        }
        variant="drawer"
        width="md"
        testId="create-shortage-po-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setPoModalOpen(false)}>
              Cancel
            </button>
            <button
              type="button"
              className="btn btn-primary"
              data-testid="confirm-create-shortage-po-btn"
              disabled={creatingPo || buyShortageLines.length === 0}
              onClick={() => void handleCreateShortagePo()}
            >
              <ShoppingCart size={13} />
              <span>
                {creatingPo
                  ? "Creating PO…"
                  : poSaveAsDraft
                    ? `Save Draft PO (${buyShortageLines.length})`
                    : `Issue Shortage PO (${buyShortageLines.length})`}
              </span>
            </button>
          </div>
        }
      >
        <div className="form-grid" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          {makeShortageLines.length > 0 && (
            <div className="banner banner-info" data-testid="make-shortage-skip-note">
              <span>
                Skipping {makeShortageLines.length} in-house <strong>Make</strong> component(s) (
                <span className="mono">{makeShortageLines.map((l) => l.id).join(", ")}</span>) — manufactured parts require a Work Order rather than a supplier PO.
              </span>
            </div>
          )}

          <label className="form-field">
            <span>Supplier / Vendor</span>
            {liveVendors.length > 0 ? (
              <select
                className="select"
                value={poVendorId}
                onChange={(e) => setPoVendorId(e.target.value)}
              >
                {liveVendors.map((v) => (
                  <option key={v.id} value={v.id}>
                    {v.code || v.id} — {v.name}
                  </option>
                ))}
              </select>
            ) : (
              <input
                className="input mono"
                value={poVendorId}
                onChange={(e) => setPoVendorId(e.target.value)}
                placeholder="VEND-SUPPLIER-01"
              />
            )}
          </label>

          <label className="form-field">
            <span>Expected Delivery Date</span>
            <input
              type="date"
              className="input mono"
              value={poExpectedDate}
              onChange={(e) => setPoExpectedDate(e.target.value)}
            />
          </label>

          <label
            style={{
              display: "inline-flex",
              alignItems: "center",
              gap: 8,
              fontSize: "var(--text-sm)",
              cursor: canIssuePoDirectly ? "pointer" : "not-allowed",
            }}
          >
            <input
              type="checkbox"
              data-testid="shortage-po-save-draft-checkbox"
              checked={!canIssuePoDirectly || poSaveAsDraft}
              disabled={!canIssuePoDirectly}
              onChange={(e) => setPoSaveAsDraft(e.target.checked)}
            />
            <span>
              <strong>Save as Draft</strong> — hold PO in Draft instead of issuing immediately into {showSapCodes ? "MD04" : "active"} supply
            </span>
          </label>

          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Purchased Part</th>
                  <th className="align-right">Order Qty</th>
                  <th className="align-right">Unit Cost</th>
                  <th className="align-right">Line Total</th>
                </tr>
              </thead>
              <tbody>
                {buyShortageLines.map((l) => {
                  const qty = l.moqRoundedOrderQty || l.shortageQty;
                  return (
                    <tr key={l.id}>
                      <td>
                        <div className="mono" style={{ fontWeight: 650 }}>{l.id}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {l.name}
                        </div>
                      </td>
                      <td className="align-right mono num">{qty} {l.unit}</td>
                      <td className="align-right money">{formatMoney(l.unitCost)}</td>
                      <td className="align-right money">{formatMoney(qty * l.unitCost)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>
      </DrawerModal>
      {/* Inline Edit BOM Drawer */}
      <DrawerModal
        open={editBomOpen}
        onClose={() => setEditBomOpen(false)}
        title={activeBom ? `Edit BOM · ${activeBom.id}` : "Create Assembly BOM"}
        subtitle="Manage component quantities, units, scrap percentages, and operation sequence numbers."
        variant="drawer"
        width="lg"
        testId="bom-edit-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "space-between", width: "100%", alignItems: "center", gap: 8 }}>
            <button type="button" className="btn" onClick={handleOpenMasterBom}>
              <ArrowUpRight size={13} />
              <span>Open in Master Data</span>
            </button>
            <div style={{ display: "flex", gap: 8 }}>
              <button type="button" className="btn" onClick={() => setEditBomOpen(false)}>
                Cancel
              </button>
              <button
                type="submit"
                form="bom-edit-form"
                className="btn btn-primary"
                disabled={savingBom || !canEditBom}
                data-testid="bom-edit-save-btn"
              >
                <Pencil size={13} />
                <span>{savingBom ? "Saving…" : "Save BOM"}</span>
              </button>
            </div>
          </div>
        }
      >
        <form id="bom-edit-form" onSubmit={(e) => void handleSaveBom(e)} style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          {(() => {
            const currentBomPlant = editBomPlantId || (activeBom ? activeBom.plant_id || defaultPlantId : defaultPlantId);
            const hasCustomPlant = Boolean(currentBomPlant && !tenantPlants.some((p) => p.id === currentBomPlant));
            return (
              <div style={{ display: "grid", gridTemplateColumns: "1.4fr 1.1fr 90px 90px", gap: 10 }}>
                <label className="form-field">
                  <span>Parent Assembly ID</span>
                  <input className="input mono" required list="bom-where-used-part-options" value={editBomParentId} onChange={(e) => setEditBomParentId(e.target.value)} data-testid="bom-edit-parent-input" />
                </label>
                <label className="form-field">
                  <span>Plant</span>
                  {tenantPlants.length > 0 ? (
                    <select className="select mono" data-testid="bom-edit-plant-select" value={currentBomPlant} onChange={(e) => setEditBomPlantId(e.target.value)}>
                      {hasCustomPlant && <option value={currentBomPlant}>{currentBomPlant}</option>}
                      {tenantPlants.map((p) => (
                        <option key={p.id} value={p.id}>{p.name && p.name !== p.id ? `${p.id} — ${p.name}` : p.id}</option>
                      ))}
                    </select>
                  ) : (
                    <input className="input mono" data-testid="bom-edit-plant-select" value={currentBomPlant} onChange={(e) => setEditBomPlantId(e.target.value)} />
                  )}
                </label>
                <label className="form-field">
                  <span>Revision</span>
                  <input className="input mono" required value={editBomRevision} onChange={(e) => setEditBomRevision(e.target.value)} />
                </label>
                <label className="form-field">
                  <span>Base Qty</span>
                  <input type="number" min={1} step="any" className="input mono num" value={editBomBaseQty} onChange={(e) => setEditBomBaseQty(e.target.value)} />
                </label>
              </div>
            );
          })()}

          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
            <strong style={{ fontSize: "var(--text-sm)" }}>BOM Lines ({editBomLines.length})</strong>
            <button
              type="button"
              className="btn"
              data-testid="bom-edit-add-component-btn"
              onClick={() =>
                setEditBomLines((prev) => [
                  ...prev,
                  { component_item_id: "", qty_per: "1", unit: "ea", component_scrap_pct: "0", operation_seq: String((prev.length + 1) * 10) },
                ])
              }
            >
              <Plus size={12} />
              <span>Add component</span>
            </button>
          </div>

          <div className="table-wrap">
            <table className="data-table" data-testid="bom-edit-lines-table">
              <thead>
                <tr>
                  <th style={{ width: 68, minWidth: 68 }}>Line #</th>
                  <th>Component Part</th>
                  <th style={{ width: 88 }}>Qty Per</th>
                  <th style={{ width: 82 }}>Unit</th>
                  <th style={{ width: 80 }}>Scrap %</th>
                  <th style={{ width: 76 }}>Op Seq</th>
                  <th style={{ width: 44 }} />
                </tr>
              </thead>
              <tbody>
                {editBomLines.map((row, idx) => {
                  const patchRow = (patch: Partial<typeof row>) =>
                    setEditBomLines((prev) => prev.map((r, i) => (i === idx ? { ...r, ...patch } : r)));
                  return (
                    <tr key={idx}>
                      <td className="mono num nowrap" style={{ width: 68, minWidth: 68, fontWeight: 600 }}>
                        {String((idx + 1) * 10).padStart(3, "0")}
                      </td>
                      <td>
                        <input className="input mono" list="bom-where-used-part-options" placeholder="Part SKU / ID" value={row.component_item_id} onChange={(e) => patchRow({ component_item_id: e.target.value })} />
                      </td>
                      <td>
                        <input type="number" step="any" min={0} className="input mono num" value={row.qty_per} onChange={(e) => patchRow({ qty_per: e.target.value })} />
                      </td>
                      <td>
                        <select className="select mono" value={row.unit} onChange={(e) => patchRow({ unit: e.target.value })}>
                          {["ea", "in", "ft", "mm", "lb", "kg", "set", "pack"].map((u) => <option key={u} value={u}>{u}</option>)}
                        </select>
                      </td>
                      <td>
                        <input type="number" step="0.5" min={0} className="input mono num" value={row.component_scrap_pct} onChange={(e) => patchRow({ component_scrap_pct: e.target.value })} />
                      </td>
                      <td>
                        <input type="number" step="10" min={0} className="input mono num" value={row.operation_seq} onChange={(e) => patchRow({ operation_seq: e.target.value })} />
                      </td>
                      <td className="align-right">
                        <button type="button" className="btn-icon btn-ghost" style={{ color: "var(--status-red)" }} title="Remove line" aria-label={`Remove line ${(idx + 1) * 10}`} onClick={() => setEditBomLines((prev) => prev.filter((_, i) => i !== idx))}>
                          <Trash2 size={13} />
                        </button>
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </form>
      </DrawerModal>

      {/* Where Used (CS15) Reverse-BOM Impact Drawer */}
      <DrawerModal
        open={whereUsedOpen}
        onClose={() => setWhereUsedOpen(false)}
        title={`${showSapCodes ? "Where Used (CS15)" : "Where Used"}${whereUsedPartId ? ` · ${whereUsedPartId}` : ""}`}
        subtitle="Multi-level reverse BOM explosion showing every parent assembly, quantity per, revision, open Work Orders, and open Sales Orders."
        variant="drawer"
        width="lg"
        testId="bom-where-used-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "space-between", width: "100%", alignItems: "center", gap: 8 }}>
            {canEditBom ? (
              isActiveBomReleased ? (
                <button type="button" className="btn" onClick={handleReviseViaEco}>
                  <GitBranch size={13} />
                  <span>Revise via ECO</span>
                </button>
              ) : (
                <button type="button" className="btn" onClick={handleOpenEditBom}>
                  <Pencil size={13} />
                  <span>Edit BOM</span>
                </button>
              )
            ) : (
              <span />
            )}
            <button type="button" className="btn btn-primary" onClick={() => setWhereUsedOpen(false)}>
              Done
            </button>
          </div>
        }
      >
        <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
          <div className="field">
            <label htmlFor="where-used-part-input">Component Part ID</label>
            <input
              id="where-used-part-input"
              className="input mono"
              data-testid="where-used-part-input"
              list="bom-where-used-part-options"
              placeholder="Choose or enter a component part ID…"
              value={whereUsedPartId}
              onChange={(e) => setWhereUsedPartId(e.target.value)}
            />
            <datalist id="bom-where-used-part-options">
              {liveItems.map((it) => (
                <option key={it.id} value={it.id}>
                  {it.name}
                </option>
              ))}
              {!isLiveServerConnected &&
                DEMO_ENGINEERING_PARTS.map((p) => (
                  <option key={p.id} value={p.id}>
                    {p.name}
                  </option>
                ))}
            </datalist>
          </div>

          <div className="kpi-grid">
            <div className="kpi-card">
              <span className="kpi-label">Parent Assemblies</span>
              <span className="kpi-value mono num">{whereUsedStats.totalParents}</span>
              <span className="kpi-sub">
                {whereUsedStats.maxDepth > 0 ? `Up to Level ${whereUsedStats.maxDepth}` : "No parents found"}
              </span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Open Work Orders</span>
              <span
                className="kpi-value mono num"
                style={{ color: whereUsedStats.openWos > 0 ? "var(--status-orange)" : undefined }}
              >
                {whereUsedStats.openWos}
              </span>
              <span className="kpi-sub">Impacted shop orders</span>
            </div>
            <div className="kpi-card">
              <span className="kpi-label">Open Sales Orders</span>
              <span
                className="kpi-value mono num"
                style={{ color: whereUsedStats.openSos > 0 ? "var(--status-red)" : undefined }}
              >
                {whereUsedStats.openSos}
              </span>
              <span className="kpi-sub">Customer demand exposed</span>
            </div>
          </div>

          {isLiveServerConnected && whereUsedQuery.isLoading ? (
            <div className="banner banner-info">Tracing multi-level where-used parents for {whereUsedPartId}…</div>
          ) : isLiveServerConnected && whereUsedQuery.error ? (
            <div className="banner banner-error">
              Unable to load where-used data for <span className="mono">{whereUsedPartId}</span>. Check that the part ID exists.
            </div>
          ) : whereUsedParents.length === 0 ? (
            <div className="banner banner-info" data-testid="where-used-empty-state">
              <span>
                No parent assemblies reference <strong className="mono">{whereUsedPartId || "this part"}</strong> in active BOMs.
              </span>
            </div>
          ) : (
            <div className="table-wrap" data-testid="where-used-results-table">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Level</th>
                    <th>Parent Assembly</th>
                    <th>Rev</th>
                    <th className="align-right">Qty Per</th>
                    <th className="align-right">Open WOs</th>
                    <th className="align-right">Open SOs</th>
                  </tr>
                </thead>
                <tbody>
                  {whereUsedParents.map((entry, idx) => (
                    <tr key={`${entry.bom_id}-${entry.parent_part_id}-${entry.depth}-${idx}`}>
                      <td>
                        <span className="badge badge-teal mono">L{entry.depth}</span>
                      </td>
                      <td>
                        <div
                          className="mono"
                          style={{ fontWeight: 700, paddingLeft: Math.max(0, entry.depth - 1) * 12 }}
                        >
                          {entry.depth > 1 ? `↳ ${entry.parent_part_id}` : entry.parent_part_id}
                        </div>
                        <div
                          style={{
                            fontSize: "var(--text-xs)",
                            color: "var(--text-secondary)",
                            paddingLeft: Math.max(0, entry.depth - 1) * 12,
                          }}
                        >
                          {entry.parent_name}
                          {entry.via_child_part_id && entry.via_child_part_id !== whereUsedPartId.trim()
                            ? ` (via ${entry.via_child_part_id})`
                            : ""}
                        </div>
                      </td>
                      <td className="mono">{entry.parent_rev || "A"}</td>
                      <td className="align-right mono num">
                        <div>
                          {entry.qty_per} {entry.unit}
                        </div>
                        {entry.depth > 1 && entry.cumulative_qty_per && entry.cumulative_qty_per !== entry.qty_per && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            cum {entry.cumulative_qty_per}
                          </div>
                        )}
                      </td>
                      <td className="align-right">
                        {entry.open_work_orders > 0 ? (
                          <span
                            className="badge badge-orange mono"
                            title={(entry.open_work_order_ids ?? []).join(", ")}
                          >
                            {entry.open_work_orders}
                            {entry.open_work_order_ids?.length
                              ? ` (${entry.open_work_order_ids.slice(0, 2).join(", ")}${entry.open_work_order_ids.length > 2 ? "…" : ""})`
                              : ""}
                          </span>
                        ) : (
                          <span className="mono" style={{ color: "var(--text-muted)" }}>
                            0
                          </span>
                        )}
                      </td>
                      <td className="align-right">
                        {entry.open_sales_orders > 0 ? (
                          <span
                            className="badge badge-red mono"
                            title={(entry.open_sales_order_ids ?? []).join(", ")}
                          >
                            {entry.open_sales_orders}
                            {entry.open_sales_order_ids?.length
                              ? ` (${entry.open_sales_order_ids.slice(0, 2).join(", ")}${entry.open_sales_order_ids.length > 2 ? "…" : ""})`
                              : ""}
                          </span>
                        ) : (
                          <span className="mono" style={{ color: "var(--text-muted)" }}>
                            0
                          </span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          )}
        </div>
      </DrawerModal>
    </>
  );
}
