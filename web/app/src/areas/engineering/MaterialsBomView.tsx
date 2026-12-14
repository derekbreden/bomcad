import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, GitBranch, Layers, Pencil, ShoppingCart, Sparkles } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type {
  BomRecord,
  ItemRecord,
  ItemWhereUsedParentEntry,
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
  material: string;
  parentBomId?: string;
}

const VALID_RUST_UNITS = new Set([
  "ea",
  "pair",
  "set",
  "pack",
  "roll",
  "mm",
  "cm",
  "m",
  "km",
  "in",
  "ft",
  "mg",
  "g",
  "kg",
  "lb",
  "oz",
  "mm3",
  "cm3",
  "ml",
  "l",
  "m3",
  "gal",
  "mm2",
  "cm2",
  "m2",
  "ft2",
  "sec",
  "min",
  "hr",
  "day",
  "amp",
  "volt",
  "watt",
  "kw",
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
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    liveAuthenticated,
    selectedPartId: ctxSelectedPartId,
    inspect,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();

  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const [buildQty, setBuildQty] = useState(15);
  const [datuv, setDatuv] = useState<string>(() => todayIsoDate());
  const [selectedBomId, setSelectedBomId] = useState<string>("");
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [poModalOpen, setPoModalOpen] = useState(false);
  const [poVendorId, setPoVendorId] = useState("");
  const [poExpectedDate, setPoExpectedDate] = useState(() => addDaysIso(14));
  const [poSaveAsDraft, setPoSaveAsDraft] = useState(false);
  const [creatingPo, setCreatingPo] = useState(false);
  const [runningAnalyzer, setRunningAnalyzer] = useState(false);
  const [analyzerResult, setAnalyzerResult] = useState<{
    shortagesAnalyzed: number;
    stagedCount: number;
  } | null>(null);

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
    queryFn: () =>
      bomcadApi.listMaster<VendorRecord>(activeTenant, "vendors", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const whereUsedQuery = useQuery({
    queryKey: ["item-where-used", activeTenant, whereUsedPartId.trim(), activeCompany],
    queryFn: () =>
      bomcadApi.getItemWhereUsed(activeTenant, whereUsedPartId.trim(), activeCompany),
    enabled: liveAuthenticated && whereUsedOpen && whereUsedPartId.trim().length > 0,
    retry: false,
  });

  const liveBoms = useMemo<BomRecord[]>(
    () => (bomsQuery.data?.items ?? []).filter((b) => !b.archived).map((b) => b.data),
    [bomsQuery.data],
  );
  const liveItems = useMemo<ItemRecord[]>(
    () => (itemsQuery.data?.items ?? []).filter((i) => !i.archived).map((i) => i.data),
    [itemsQuery.data],
  );
  const liveVendors = useMemo<VendorRecord[]>(
    () => (vendorsQuery.data?.items ?? []).filter((v) => !v.archived).map((v) => v.data),
    [vendorsQuery.data],
  );

  useEffect(() => {
    setAnalyzerResult(null);
  }, [activeTenant]);

  useNavHintListener(() => {
    const tabHint = consumeNavHint("bomcad.materials.tab");
    if (tabHint === "where-used") {
      setWhereUsedOpen(true);
    }
  });

  useEffect(() => {
    if (liveBoms.length === 0) {
      if (selectedBomId !== "") setSelectedBomId("");
      return;
    }
    if (!liveBoms.some((b) => b.id === selectedBomId)) {
      const matchingPartBom = ctxSelectedPartId
        ? liveBoms.find((b) => b.parent_item_id === ctxSelectedPartId)
        : undefined;
      setSelectedBomId((matchingPartBom ?? liveBoms[0]).id);
    }
  }, [ctxSelectedPartId, liveBoms, selectedBomId]);

  useEffect(() => {
    if (liveVendors.length > 0 && !poVendorId) {
      setPoVendorId(liveVendors[0].id);
    }
  }, [liveVendors, poVendorId]);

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
    const isBomEffective = (b: BomRecord) =>
      (!b.valid_from || b.valid_from <= effDate) && (!b.valid_to || b.valid_to >= effDate);
    const map = new Map<string, BomRecord>();
    for (const b of liveBoms) {
      const existing = map.get(b.parent_item_id);
      if (!existing || (!isBomEffective(existing) && isBomEffective(b))) {
        map.set(b.parent_item_id, b);
      }
    }
    return map;
  }, [liveBoms, datuv]);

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

  const activeBom = useMemo<BomRecord | null>(
    () => liveBoms.find((b) => b.id === selectedBomId) ?? liveBoms[0] ?? null,
    [liveBoms, selectedBomId],
  );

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

          if ((line.is_phantom || subBom) && subBom && !visited.has(compId) && level < 6) {
            const nextVisited = new Set(visited);
            nextVisited.add(compId);
            explode(subBom, effectivePer, level + 1, nextVisited);
            if (line.is_phantom) continue;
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
            material: item?.description || item?.kind || "Component",
            parentBomId: bom.id,
          });
        }
      };

      const visited = new Set<string>([activeBom.parent_item_id]);
      explode(activeBom, 1 / (baseQty / baseQty), 1, visited);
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
            material: String(p.material ?? item?.description ?? item?.kind ?? "CAD Part"),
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
          material: it.description || it.kind,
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

  const totalCost = lines.reduce((sum, l) => sum + l.extendedCost, 0);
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
    const poStatus = poSaveAsDraft ? "draft" : "issued";
    const poId = `PO-BOM-${Date.now().toString().slice(-6)}`;
    const plantId = activeBom?.plant_id || `${activeCompany}-01`;
    const expectedDate = poExpectedDate || addDaysIso(14);
    setCreatingPo(true);
    try {
      await bomcadApi.createMaster(activeTenant, "purchase-orders", {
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
      });
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      pushToast({
        tone: "ok",
        title: poSaveAsDraft ? `Saved Draft Shortage PO ${poId}` : `Issued Shortage PO ${poId}`,
        detail: `${buyShortageLines.length} purchased component line(s) for vendor ${vendorId}${
          poSaveAsDraft ? " (saved as Draft)." : " — immediately included in MD04 planning."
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

  const handleOpenEditBom = () => {
    const hints: Record<string, string> = { "bomcad.master.kind": "boms" };
    if (activeBom?.id) {
      hints["bomcad.master.focusId"] = activeBom.id;
    }
    emitNavHints(hints);
    navigate("ops.master");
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
            { label: "Effective Date (DATUV)", value: datuv, mono: true },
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
      : `${activeTenant} live catalog`;

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Materials & Bill of Materials</h1>
          <p className="view-subtitle">
            Assembly BOM explosion for <span className="mono">{activeAssemblySubtitle}</span> with make/buy rollup, MOQ rounding, and live stock coverage.
          </p>
        </div>
        <div className="view-actions" style={{ flexWrap: "wrap" }}>
          {isLiveServerConnected && liveBoms.length > 0 && (
            <select
              className="select mono"
              style={{ width: 210 }}
              value={selectedBomId}
              onChange={(e) => setSelectedBomId(e.target.value)}
              aria-label="Select assembly BOM"
            >
              {liveBoms.map((b) => (
                <option key={b.id} value={b.id}>
                  {b.parent_item_id} · Rev {b.revision} ({b.lines.length} lines)
                </option>
              ))}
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
            <span>Effective (DATUV):</span>
            <input
              type="date"
              className="input mono"
              data-testid="bom-datuv-picker"
              aria-label="Effective Date (DATUV)"
              style={{ width: 132 }}
              value={datuv}
              onChange={(e) => setDatuv(e.target.value || todayIsoDate())}
            />
          </label>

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
            onClick={() => setPoModalOpen(true)}
          >
            <ShoppingCart size={13} />
            <span>
              Create Shortage PO{buyShortageLines.length > 0 ? ` (${buyShortageLines.length} Buy)` : ""}
            </span>
          </button>

          {isLiveServerConnected && (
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
            <span>Where Used (CS15)</span>
          </button>

          <button
            type="button"
            className="btn"
            data-testid="bom-edit-btn"
            onClick={handleOpenEditBom}
          >
            <Pencil size={13} />
            <span>Edit BOM</span>
          </button>

          <button type="button" className="btn" onClick={() => navigate("ops.master")}>
            <ArrowUpRight size={13} />
            <span>Master Data</span>
          </button>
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
            No multi-level BOM record found yet — displaying live Master Data items with stock overlay. Create a BOM in Master Data to model parent/child assembly quantities and scrap rates.
          </span>
        </div>
      )}

      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Total Material Rollup</span>
          <span className="kpi-value">{formatMoney(totalCost)}</span>
          <span className="kpi-sub">
            {formatMoney(buildQty > 0 ? totalCost / buildQty : 0)} / unit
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
            <span className="badge badge-neutral mono date-cell">DATUV {datuv}</span>
            {inactiveDatuvCount > 0 && (
              <span
                className="badge badge-amber mono"
                data-testid="bom-datuv-filtered-badge"
                title="BOM lines whose effective_from/effective_to window excludes the selected DATUV date are hidden"
              >
                {inactiveDatuvCount} expired/future hidden
              </span>
            )}
            {isLiveServerConnected && (
              <span className="badge badge-teal mono">
                {bomsQuery.isLoading || itemsQuery.isLoading
                  ? "Loading live BOM…"
                  : `${lines.length} component lines`}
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
          <div className="table-wrap">
            <table
              className="data-table"
              data-testid="bom-explosion-table"
              style={{ tableLayout: "fixed", width: "100%" }}
            >
              <colgroup>
                <col style={{ width: "14.5%" }} />
                <col style={{ width: "18.5%" }} />
                <col style={{ width: "6.5%" }} />
                <col style={{ width: "6%" }} />
                <col style={{ width: "6.5%" }} />
                <col style={{ width: "8%" }} />
                <col style={{ width: "8.5%" }} />
                <col style={{ width: "10%" }} />
                <col style={{ width: "11%" }} />
                <col style={{ width: "10.5%" }} />
              </colgroup>
              <thead>
                <tr>
                  <th style={{ padding: "6px 5px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Component</th>
                  <th style={{ padding: "6px 5px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Description</th>
                  <th style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Src</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Qty</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Need</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Stock</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Short</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Unit $</th>
                  <th className="align-right" style={{ padding: "6px 4px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Ext $</th>
                  <th className="align-right" style={{ padding: "6px 5px", fontSize: "10.5px", overflow: "hidden", textOverflow: "ellipsis" }}>Actions</th>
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
                        padding: "5px 5px",
                        fontSize: "11.5px",
                        fontWeight: 650,
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                        paddingLeft: 5 + (line.level - 1) * 10,
                      }}
                    >
                      {line.level > 1 ? `↳ ${line.id}` : line.id}
                    </td>
                    <td
                      title={line.name}
                      style={{
                        padding: "5px 5px",
                        fontSize: "11.5px",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                        whiteSpace: "nowrap",
                      }}
                    >
                      {line.name}
                    </td>
                    <td style={{ padding: "5px 4px", overflow: "hidden" }}>
                      <span
                        className={`badge ${line.makeOrBuy === "Make" ? "badge-teal" : "badge-blue"}`}
                        style={{ padding: "1px 5px", fontSize: "10px" }}
                      >
                        {line.makeOrBuy}
                      </span>
                    </td>
                    <td
                      className="align-right mono num"
                      title={
                        line.scrapPct > 0
                          ? `${line.qtyPerAssembly} (+${line.scrapPct}% scrap)`
                          : `${line.qtyPerAssembly} ${line.unit}`
                      }
                      style={{ padding: "5px 4px", fontSize: "11.5px", whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}
                    >
                      {line.qtyPerAssembly}
                    </td>
                    <td
                      className="align-right mono num"
                      style={{ padding: "5px 4px", fontSize: "11.5px", whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}
                    >
                      {line.requiredQty}
                    </td>
                    <td
                      className="align-right mono num"
                      title={`Free Stock: ${line.availableStock} · On Order: ${line.onOrderQty}`}
                      style={{ padding: "5px 4px", fontSize: "11.5px", whiteSpace: "nowrap", overflow: "hidden", textOverflow: "ellipsis" }}
                    >
                      <div>{line.availableStock}</div>
                      {line.onOrderQty > 0 && (
                        <div style={{ fontSize: "9.5px", color: "var(--accent)", lineHeight: 1.1 }}>
                          +{line.onOrderQty} ord
                        </div>
                      )}
                    </td>
                    <td className="align-right" style={{ padding: "5px 4px", whiteSpace: "nowrap", overflow: "hidden" }}>
                      {line.shortageQty > 0 ? (
                        <span
                          className="badge badge-red num"
                          style={{ padding: "1px 5px", fontSize: "10px" }}
                        >
                          -{line.shortageQty}
                        </span>
                      ) : (
                        <span
                          className="badge badge-green"
                          style={{ padding: "1px 5px", fontSize: "10px" }}
                        >
                          OK
                        </span>
                      )}
                    </td>
                    <td
                      className="align-right money"
                      title={formatMoney(line.unitCost)}
                      style={{
                        padding: "5px 4px",
                        fontSize: "11.5px",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      {formatMoney(line.unitCost)}
                    </td>
                    <td
                      className="align-right money"
                      title={formatMoney(line.extendedCost)}
                      style={{
                        padding: "5px 4px",
                        fontSize: "11.5px",
                        overflow: "hidden",
                        textOverflow: "ellipsis",
                      }}
                    >
                      {formatMoney(line.extendedCost)}
                    </td>
                    <td
                      className="align-right"
                      style={{ padding: "5px 4px", whiteSpace: "nowrap", overflow: "hidden" }}
                      onClick={(e) => e.stopPropagation()}
                    >
                      <button
                        type="button"
                        className="btn btn-ghost"
                        data-testid={`bom-row-where-used-${line.id}`}
                        style={{ padding: "2px 5px", fontSize: "10.5px", height: 22, gap: 3 }}
                        title={`Show multi-level Where Used (CS15) for ${line.id}`}
                        onClick={() => openWhereUsedForPart(line.id)}
                      >
                        <GitBranch size={10} />
                        <span>Impact</span>
                      </button>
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
            : `Issue ${buyShortageLines.length} purchased (Buy) shortage line(s) for Build Qty ${buildQty.toLocaleString()} directly so supply enters MD04 immediately.`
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
              cursor: "pointer",
            }}
          >
            <input
              type="checkbox"
              data-testid="shortage-po-save-draft-checkbox"
              checked={poSaveAsDraft}
              onChange={(e) => setPoSaveAsDraft(e.target.checked)}
            />
            <span>
              <strong>Save as Draft</strong> — hold PO in Draft instead of issuing immediately into MD04 supply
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
      {/* Where Used (CS15) Reverse-BOM Impact Drawer */}
      <DrawerModal
        open={whereUsedOpen}
        onClose={() => setWhereUsedOpen(false)}
        title={`Where Used (CS15)${whereUsedPartId ? ` · ${whereUsedPartId}` : ""}`}
        subtitle="Multi-level reverse BOM explosion showing every parent assembly, quantity per, revision, open Work Orders, and open Sales Orders."
        variant="drawer"
        width="lg"
        testId="bom-where-used-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "space-between", width: "100%", alignItems: "center", gap: 8 }}>
            <button type="button" className="btn" onClick={handleOpenEditBom}>
              <Pencil size={13} />
              <span>Edit BOMs</span>
            </button>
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
