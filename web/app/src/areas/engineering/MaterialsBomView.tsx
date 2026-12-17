import { inBrowserSample } from "../../lib/browserSample";
import { usePageAddress } from "../../lib/usePageAddress";
import { useEffect, useMemo, useState } from "react";
import { skipToken, useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowUpRight, GitBranch, Layers, Pencil, Plus, ShoppingCart, Sparkles, Trash2 } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink, useOpenRecord } from "../../components/RecordLink";
import { RowActionMenu } from "../../components/RowActionMenu";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { countOf, formatMoney, parseDecimal, todayIsoDate } from "../../lib/format";
import { consumeNavHint, emitNavHints, useNavHintListener } from "../../lib/navHints";
import { useShowSapCodes } from "../../lib/preferences";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomLineRecord,
  BomRecord,
  ItemRecord,
  ItemWhereUsedParentEntry,
  PlantRecord,
  VendorRecord,
} from "../../types/domain";
import type { MultiPlantPartDto } from "../operations/InventoryRemnantsView";
import { ChangeStudy, changeableLines, monitorMountExample } from "./ChangeStudy";
import { BuildQueue } from "./BuildQueue";
import "./bomEditor.css";
import { buildPlan, componentUsage, coveredAssemblies, materialCost, materialQty, standardCost, type BomExplosionLine, type PartStock, type PlantStock } from "./buildPlan";

function formatCost(unitCost: number | null, qty = 1) {
  return unitCost === null ? "Pending" : formatMoney(unitCost * qty);
}

function priced(line: BomExplosionLine): line is BomExplosionLine & { unitCost: number } {
  return line.unitCost !== null;
}

function stockDetails(...fields: PlantStock["details"]) {
  return fields.filter(([, qty]) => qty > 0);
}

function asRows(raw: unknown): Array<Record<string, unknown>> {
  return Array.isArray(raw) ? (raw as Array<Record<string, unknown>>) : [];
}

/** Per-plant stock and transfer recommendations, as `GET /ops/multi-plant-stock` reports them. */
function parseMultiPlantStock(raw: Record<string, unknown> | undefined): Map<string, PartStock> {
  const map = new Map<string, PartStock>();
  for (const part of asRows(raw?.parts)) {
    const partId = String(part.part_id ?? "").trim();
    if (!partId) continue;
    const byPlant = new Map<string, PlantStock>();
    for (const row of asRows(part.by_plant)) {
      const plant = String(row.plant_id ?? "").trim();
      if (!plant) continue;
      const quantity = (field: string) => parseDecimal(String(row[field] ?? "0"));
      byPlant.set(plant, {
        onHand: row.unrestricted == null ? null : quantity("unrestricted"),
        projected: quantity("net_atp"),
        transferable: quantity("transferable_qty"),
        details: stockDetails(
          ["reserved", quantity("reserved")],
          ["committed", quantity("open_demand_qty")],
          ["safety stock", quantity("safety_stock")],
          ["on order", quantity("open_po_qty")],
          ["in transit", quantity("in_transit_in")],
          ["in production", quantity("open_wo_qty")],
        ),
      });
    }
    const suggestedTransfers = new Map<string, { from: string; qty: number }>();
    for (const rec of asRows(part.transfer_recommendations)) {
      const to = String(rec.to_plant_id ?? "").trim();
      const qty = parseDecimal(String(rec.suggested_transfer_qty ?? "0"));
      if (!to || qty <= 0) continue;
      const current = suggestedTransfers.get(to);
      if (!current || qty > current.qty) suggestedTransfers.set(to, { from: String(rec.from_plant_id ?? ""), qty });
    }
    map.set(partId, { byPlant, suggestedTransfers });
  }
  return map;
}

/** The open orders a where-used parent carries: their references when known, else their count. */
function WhereUsedOrders({
  count,
  ids,
  kind,
  onOpen,
}: {
  count: number;
  ids: string[];
  kind: "work_order" | "sales_order";
  onOpen: () => void;
}) {
  if (ids.length === 0) {
    return (
      <span className="mono" style={{ color: count > 0 ? undefined : "var(--text-muted)" }}>
        {count}
      </span>
    );
  }
  return (
    <span style={{ display: "inline-flex", flexWrap: "wrap", justifyContent: "flex-end", gap: 6 }}>
      {ids.slice(0, 2).map((id) => (
        <RecordLink key={id} kind={kind} id={id} onOpen={onOpen} />
      ))}
      {ids.length > 2 && <span className="mono" title={ids.slice(2).join(", ")}>+{ids.length - 2}</span>}
    </span>
  );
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

function newBomLine(index: number): BomLineRecord {
  return { component_item_id: "", qty_per: "1", unit: "ea", operation_seq: (index + 1) * 10 };
}

function normalizeRustUnit(raw: string | undefined): string {
  const lower = (raw ?? "ea").trim().toLowerCase();
  return VALID_RUST_UNITS.has(lower) ? lower : "ea";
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
  const openRecord = useOpenRecord();

  const hasRecords = isLiveServerConnected || inBrowserSample;
  const canEditBom = !inBrowserSample && (!isLiveServerConnected || caps.can_edit_engineering_master);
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
  const [datuv, setDatuv] = useState<string>(() => todayIsoDate());
  const [selectedBomId, setSelectedBomId] = useState<string>("");
  const [bomSelectionTouched, setBomSelectionTouched] = useState(false);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [study, setStudy] = useState<{ tenant: string; bomId?: string; component?: string; mountExample?: boolean }>();
  const [poModalOpen, setPoModalOpen] = useState(false);
  const [queueTenant, setQueueTenant] = useState("");
  const queueOpen = !!queueTenant && queueTenant === activeTenant;
  const [poVendorId, setPoVendorId] = useState("");
  const [poExpectedDate, setPoExpectedDate] = useState(() => todayIsoDate(14));
  const [poSaveAsDraft, setPoSaveAsDraft] = useState(!canIssuePoDirectly);
  const [creatingPo, setCreatingPo] = useState(false);
  const [runningAnalyzer, setRunningAnalyzer] = useState(false);
  const [proposalSummary, setProposalSummary] = useState("");

  // Inline Edit BOM Drawer state
  const [editBomOpen, setEditBomOpen] = useState(false);
  const [editBomParentId, setEditBomParentId] = useState("");
  const [editBomPlantId, setEditBomPlantId] = useState("");
  const [editBomRevision, setEditBomRevision] = useState("A");
  const [editBomBaseQty, setEditBomBaseQty] = useState("1");
  const [editingId, setEditingId] = useState<string>();
  const [editBomLines, setEditBomLines] = useState<BomLineRecord[]>([]);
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
  useQueryErrorToast("bills of materials", bomsQuery.error, liveAuthenticated);

  const itemsQuery = useQuery({
    queryKey: ["master", activeTenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(activeTenant, "items", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("parts", itemsQuery.error, liveAuthenticated);

  const multiPlantQuery = useQuery({
    queryKey: ["ops-multi-plant-stock", activeTenant, activeCompany],
    queryFn: () => bomcadApi.getMultiPlantStock(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("stock by plant", multiPlantQuery.error, liveAuthenticated);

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
    setProposalSummary("");
    setBomSelectionTouched(false);
  }, [activeTenant]);

  useNavHintListener(() => {
    const tab = consumeNavHint("bomcad.materials.tab");
    if (tab === "builds") {
      setStudy(undefined);
      setQueueTenant(activeTenant);
    }
    if (tab === "where-used") setWhereUsedOpen(true);
    if (tab === "change") {
      setQueueTenant("");
      const example = consumeNavHint("bomcad.materials.example");
      const mountExample = example === "bracket" && inBrowserSample && activeTenantObj?.business_profile === "hardware_d2c";
      const assembly = consumeNavHint("bomcad.materials.assembly");
      const component = consumeNavHint("bomcad.materials.component");
      const bom = mountExample ? monitorMountExample.bom : assembly;
      if (bom) {
        setSelectedBomId(bom);
        setBomSelectionTouched(true);
      }
      setStudy({ tenant: activeTenant, bomId: bom || undefined,
        component: mountExample ? monitorMountExample.component : component || undefined, mountExample });
    }
  });

  const changeTab = study?.tenant === activeTenant ? "?tab=change" + (study.mountExample ? "&example=bracket" : "") : "";
  usePageAddress(activeTenant, "#engineering/materials" + (queueOpen ? "?tab=builds" : changeTab));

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

  const requestedStudyBomId = study?.tenant === activeTenant ? study.bomId : undefined;
  const requestedStudyBom = requestedStudyBomId ? liveBomEntries.find(entry =>
    entry.data.id === requestedStudyBomId && entry.data.company === activeCompany) : undefined;
  const preferredBom = useMemo(() => {
    const chosen = ctxSelectedPartId && bomByParent.get(ctxSelectedPartId);
    if (chosen) return chosen;
    const components = new Set(liveBoms.flatMap(b => b.lines.map(line => line.component_item_id)));
    const top = liveBoms.find(b => !components.has(b.parent_item_id)) ?? liveBoms[0];
    return top ? bomByParent.get(top.parent_item_id) ?? top : null;
  },
    [bomByParent, ctxSelectedPartId, liveBoms],
  );

  useEffect(() => {
    if (requestedStudyBomId) {
      if (requestedStudyBom && selectedBomId !== requestedStudyBomId) setSelectedBomId(requestedStudyBomId);
      return;
    }
    if (!preferredBom) { if (selectedBomId !== "") setSelectedBomId(""); return; }
    if (!liveBoms.some((b) => b.id === selectedBomId) || (!bomSelectionTouched && selectedBomId !== preferredBom.id)) {
      setSelectedBomId(preferredBom.id);
    }
  }, [bomSelectionTouched, liveBoms, preferredBom, requestedStudyBom, requestedStudyBomId, selectedBomId]);

  const stockByPart = useMemo(
    () => parseMultiPlantStock(multiPlantQuery.data as Record<string, unknown> | undefined),
    [multiPlantQuery.data],
  );

  const activeBomEntry = useMemo(
    () => liveBomEntries.find((b) => b.data.id === (selectedBomId || preferredBom?.id)) ?? liveBomEntries[0] ?? null,
    [liveBomEntries, preferredBom?.id, selectedBomId],
  );
  const activeBom = (requestedStudyBomId ? requestedStudyBom : activeBomEntry)?.data ?? null;
  const mountStudy = study?.mountExample && activeBom?.id === monitorMountExample.bom;
  const buildKey = ["bom-build-quantity", activeTenant, activeCompany, activeBom?.id] as const;
  const { data: buildQty = 1 } = useQuery<number>({
    queryKey: buildKey,
    queryFn: skipToken,
    gcTime: Infinity,
  });
  const setBuildQty = (qty: number) => queryClient.setQueryData(buildKey, qty);
  useEffect(() => {
    setProposalSummary("");
  }, [activeBom?.id, buildQty]);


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

  const bomPlantId = (activeBom?.plant_id ?? "").trim();

  const planData = useMemo(() => ({
    bomByParent, itemById, stockByPart, date: datuv || todayIsoDate(),
  }), [bomByParent, itemById, stockByPart, datuv]);

  const { lines, inactiveDatuvCount } = useMemo<{
    lines: BomExplosionLine[];
    inactiveDatuvCount: number;
  }>(() => {
    if (!hasRecords) {
      const qtyPer = [1, 1, 1, 2];
      return {
        inactiveDatuvCount: 0,
        lines: DEMO_ENGINEERING_PARTS.map((p, idx) => {
          const per = qtyPer[idx] ?? 1;
          const req = per * buildQty;
          const free = Math.max(0, p.stockOnHand - p.stockReserved);
          const shortage = Math.max(0, req - free);
          return {
            key: p.id,
            id: p.id,
            name: `${p.name} (Rev ${p.revision})`,
            level: 1,
            plantId: "",
            makeOrBuy: p.category === "Purchased" ? "Buy" : "Make",
            unit: "ea",
            qtyPerAssembly: per,
            scrapPct: 0,
            requiredQty: req,
            stock: {
              onHand: p.stockOnHand,
              projected: free,
              transferable: free,
              details: stockDetails(["reserved", p.stockReserved], ["on order", p.stockOnOrder]),
            },
            suggestedTransfer: null,
            elsewhere: null,
            usableQty: free,
            shortageQty: shortage,
            moqRoundedOrderQty: shortage,
            unitCost: standardCost(p.unitCost),
            rollupQty: req,
          };
        }),
      };
    }
    return activeBom ? buildPlan(activeBom, buildQty, planData) : { lines: [], inactiveDatuvCount: 0 };
  }, [activeBom, buildQty, hasRecords, planData]);

  const costLines = lines.filter((l) => l.rollupQty > 0);
  const totalCost = materialCost(lines);
  const shortageLines = lines.filter((l) => l.shortageQty > 0);
  const buyShortageLines = shortageLines.filter((l) => l.makeOrBuy === "Buy");
  const makeShortageLines = shortageLines.filter((l) => l.makeOrBuy === "Make");
  const buyShortageValue = buyShortageLines.every(priced)
    ? buyShortageLines.reduce((acc, l) => acc + l.moqRoundedOrderQty * l.unitCost, 0)
    : null;
  const unsourcedCount = shortageLines.length - buyShortageLines.length - makeShortageLines.length;
  const { limitingCoverage, limitingPartId } = useMemo(() => {
    if (lines.length === 0) return { limitingCoverage: 0, limitingPartId: null as string | null };
    let minCov = Number.POSITIVE_INFINITY;
    let limId: string | null = null;
    for (const l of lines) {
      const cov = coveredAssemblies(l);
      if (cov < minCov) {
        minCov = cov;
        limId = l.id;
      }
    }
    return {
      limitingCoverage: Number.isFinite(minCov) ? minCov : buildQty,
      limitingPartId: limId,
    };
  }, [lines, buildQty]);

  const handleRunShortageAnalyzer = async () => {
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
      const pending = asRows(report.staged_proposals).filter((p) => p.status === "pending_approval");
      const summary = [
        ["purchase_order", "purchase order"],
        ["stock_transfer", "stock transfer"],
        ["bom_substitute", "substitution"],
      ].flatMap(([kind, label]) => {
        const total = pending.filter((p) => p.kind === kind).length;
        return total ? [countOf(total, label)] : [];
      }).join(" · ");
      setProposalSummary(summary);
      if (!summary) pushToast({ tone: "info", title: "No new proposals to review" });
    } catch (err) {
      reportApiError("Propose ways to cover shortages", err);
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
            ? `Short parts are made in-house and need a work order: ${makeShortageLines.map((l) => l.id).join(", ")}.`
            : "All purchased BOM components are covered by available stock.",
      });
      setPoModalOpen(false);
      return;
    }
    if (!buyShortageLines.every(priced)) return;
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview shortage PO (${countOf(buyShortageLines.length, "purchased line")})`,
        detail: `Total purchased shortage value ${formatCost(buyShortageValue)}. Connect to your Bomcad workspace to save this draft PO.`,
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

    const vendorId = poVendorId.trim();
    const selectedVendor = liveVendors.find((v) => v.id === vendorId);
    if (!selectedVendor) {
      pushToast({ tone: "warn", title: "Choose a supplier for this order." });
      return;
    }
    const poCurrency = selectedVendor.currency?.trim().toUpperCase() || "USD";
    const effectiveDraft = !canIssuePoDirectly || poSaveAsDraft;
    const poStatus = effectiveDraft ? "draft" : "issued";
    const expectedDate = poExpectedDate || todayIsoDate(14);
    // Each component is ordered into the plant that consumes it.
    const linesByPlant = new Map<string, typeof buyShortageLines>();
    for (const line of buyShortageLines) {
      const plantId = line.plantId || bomPlantId || defaultPlantId;
      linesByPlant.set(plantId, [...(linesByPlant.get(plantId) ?? []), line]);
    }
    const stamp = Date.now().toString().slice(-6);
    const payloads = Array.from(linesByPlant.entries()).map(([plantId, plantLines]) => ({
      id: linesByPlant.size > 1 ? `PO-BOM-${stamp}-${plantId}` : `PO-BOM-${stamp}`,
      company: activeCompany,
      plant_id: plantId,
      vendor_id: vendorId,
      order_date: todayIsoDate(),
      expected_date: expectedDate,
      required_date: expectedDate,
      currency: poCurrency,
      status: poStatus,
      lines: plantLines.map((l, idx) => ({
        line_no: idx + 1,
        item_id: l.id,
        description: l.name,
        unit_cost: l.unitCost.toFixed(6),
        unit: normalizeRustUnit(l.unit),
        qty_ordered: String(l.moqRoundedOrderQty || l.shortageQty),
        required_date: expectedDate,
      })),
    }));
    setCreatingPo(true);
    try {
      for (const payload of payloads) {
        if (caps.can_manage_procurement) {
          await bomcadApi.createMaster(activeTenant, "purchase-orders", payload);
        } else {
          await bomcadApi.createProcurePurchaseOrder(activeTenant, payload);
        }
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "purchase-orders"] }),
        queryClient.invalidateQueries({ queryKey: ["ops-multi-plant-stock", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md04", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["mrp-md07", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
      ]);
      const poIds = payloads.map((p) => p.id).join(", ");
      pushToast({
        tone: "ok",
        title: effectiveDraft ? `Saved draft ${poIds}` : `Issued ${poIds}`,
        detail: `${countOf(buyShortageLines.length, "purchased line")} for vendor ${vendorId}${
          makeShortageLines.length > 0
            ? ` · made in-house, not ordered: ${makeShortageLines.map((l) => l.id).join(", ")}`
            : ""
        }`,
      });
      setPoModalOpen(false);
    } catch (err) {
      reportApiError("Create shortage PO", err);
    } finally {
      setCreatingPo(false);
    }
  };

  const startEco = (partId: string, fromRev?: string) => {
    if (partId) setSelectedPartId(partId);
    emitNavHints({
      "bomcad.eco.tab": "queue",
      ...(partId ? { "bomcad.eco.revisePartId": partId } : {}),
      ...(fromRev ? { "bomcad.eco.reviseFromRev": fromRev } : {}),
    });
    setWhereUsedOpen(false);
    navigate("eng.eco");
  };

  const handleReviseViaEco = () =>
    startEco(activeBom?.parent_item_id || ctxSelectedPartId || "", activeBom?.revision || undefined);

  const openMasterItem = (line: BomExplosionLine) => {
    emitNavHints({
      "bomcad.master.kind": "items",
      ...(line.makeOrBuy && { "bomcad.master.focusId": line.id }),
    });
    navigate("ops.master");
  };

  const handleOpenMasterBom = () => {
    const hints: Record<string, string> = { "bomcad.master.kind": "boms" };
    if (activeBom?.id) {
      hints["bomcad.master.focusId"] = activeBom.id;
    }
    emitNavHints(hints);
    navigate("ops.master");
  };

  const openBomForm = (record?: BomRecord | null) => {
    if (!canEditBom || (record && isActiveBomReleased)) return;
    setEditingId(record?.id);
    setEditBomParentId(record?.parent_item_id ?? (activeBom ? "" : ctxSelectedPartId || ""));
    setEditBomPlantId(record?.plant_id || activeBom?.plant_id || defaultPlantId);
    setEditBomRevision(record?.revision || "A");
    setEditBomBaseQty(record?.base_qty || "1");
    setEditBomLines(record?.lines ?? [newBomLine(0)]);
    setEditBomOpen(true);
  };

  const handleOpenEditBom = () => openBomForm(activeBom);

  const handleSaveBom = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canEditBom || (editingId && (activeBom?.id !== editingId || isActiveBomReleased))) return;
    const parentId = editBomParentId.trim();
    const cleanedLines = editBomLines.map(row => ({
      ...row,
      component_item_id: row.component_item_id.trim(),
      qty_per: row.qty_per.trim(),
      component_scrap_pct: row.component_scrap_pct?.trim() || "0",
    }));
    const plantId = editBomPlantId.trim() || activeBom?.plant_id || defaultPlantId;
    if (!editingId && liveBoms.some(bom => bom.parent_item_id === parentId && bom.plant_id === plantId)) {
      pushToast({tone: "warn", title: "This assembly already has a BOM here.", detail: "Select it to edit the draft or revise it through an ECO."});
      return;
    }
    if (cleanedLines.some(line => !line.component_item_id || line.component_item_id === parentId)) {
      pushToast({ tone: "warn", title: "Choose a component other than the parent assembly on every line." });
      return;
    }
    if (!parentId || cleanedLines.length === 0) {
      pushToast({ tone: "warn", title: "Parent part and at least one BOM component are required" });
      return;
    }
    if (!isLiveServerConnected) {
      pushToast({
        tone: "info",
        title: `Preview BOM saved (${countOf(cleanedLines.length, "line")})`,
        detail: "Connect to your Bomcad workspace to save BOM edits.",
      });
      setEditBomOpen(false);
      return;
    }
    setSavingBom(true);
    try {
      if (editingId && activeBomEntry && activeBom) {
        const updatedRecord: BomRecord = {
          ...activeBom,
          plant_id: plantId,
          parent_item_id: parentId,
          revision: editBomRevision.trim() || activeBom.revision || "A",
          base_qty: editBomBaseQty.trim() || "1",
          lines: cleanedLines,
        };
        await bomcadApi.updateMaster(activeTenant, "boms", activeBomEntry.id, activeBomEntry.version, updatedRecord as unknown as Record<string, unknown>);
        pushToast({ tone: "ok", title: `Updated BOM ${activeBom.id} (${countOf(cleanedLines.length, "line")})` });
      } else {
        const bomId = `BOM-${parentId}-${(editBomRevision.trim() || "A").toUpperCase()}`;
        const newRecord: BomRecord = {
          id: bomId,
          company: activeCompany,
          plant_id: plantId,
          parent_item_id: parentId,
          revision: editBomRevision.trim() || "A",
          base_qty: editBomBaseQty.trim() || "1",
          lines: cleanedLines,
        };
        await bomcadApi.createMaster(activeTenant, "boms", newRecord as unknown as Record<string, unknown>);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "boms"] });
        setBomSelectionTouched(true);
        setSelectedBomId(bomId);
        pushToast({ tone: "ok", title: `Created BOM ${bomId}` });
      }
      if (editingId) await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, "boms"] });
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
    if (hasRecords) {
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
  }, [hasRecords, whereUsedQuery.data, whereUsedPartId]);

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
      kind: line.makeOrBuy === "Buy" ? "Purchased part" : line.makeOrBuy === "Make" ? "Made in-house" : "BOM component",
      area: "engineering",
      title: line.name,
      status: {
        label: line.shortageQty > 0 ? `Short ${line.shortageQty}` : "Covered",
        tone: line.shortageQty > 0 ? "red" : "green",
      },
      deepLink: `bomcad://${activeTenant}/engineering/materials/${line.id}`,
      sections: [
        {
          title: "Requirement & Cost",
          items: [
            { label: showSapCodes ? "Effective Date (DATUV)" : "Effective Date", value: datuv, mono: true },
            { label: "Level in the BOM", value: String(line.level), mono: true },
            { label: line.qtyPerBatch ? "Usage" : "Per unit", value: componentUsage(line), mono: true },
            ...(line.scrapPct > 0
              ? [{ label: "Component Scrap", value: `${line.scrapPct}%`, mono: true }]
              : []),
            { label: "Required", value: `${line.requiredQty} ${line.unit}`, mono: true },
            ...(line.plantId ? [{ label: "Plant", value: line.plantId, mono: true }] : []),
            ...(line.stock ? [
              { label: "On hand", value: line.stock.onHand === null ? "—" : `${materialQty(line.stock.onHand)} ${line.unit}`, mono: true },
              ...line.stock.details.map(([label, qty]) => ({
                label: label.charAt(0).toUpperCase() + label.slice(1), value: `${materialQty(qty)} ${line.unit}`, mono: true,
              })),
              {
                label: "Balance before build",
                value: `${materialQty(line.stock.projected)} ${line.unit}`,
                mono: true,
                tone: line.stock.projected < 0 ? ("red" as const) : undefined,
              },
            ] : []),
            { label: "Usable", value: `${line.usableQty} ${line.unit}`, mono: true },
            ...(line.suggestedTransfer
              ? [
                  {
                    label: "Suggested transfer",
                    value: `${line.suggestedTransfer.qty} ${line.unit} from ${line.suggestedTransfer.from}`,
                    mono: true,
                  },
                ]
              : line.elsewhere
                ? [
                    {
                      label: `Transferable from ${line.elsewhere.plant}`,
                      value: `${line.elsewhere.qty} ${line.unit}`,
                      mono: true,
                    },
                  ]
                : []),
            {
              label: "Short for this build",
              value: `${line.shortageQty} ${line.unit}`,
              mono: true,
              tone: line.shortageQty > 0 ? "red" : "green",
            },
            ...(line.moqRoundedOrderQty > line.shortageQty
              ? [
                  {
                    label: "Order quantity (minimum lot)",
                    value: `${line.moqRoundedOrderQty} ${line.unit}`,
                    mono: true,
                  },
                ]
              : []),
            ...(line.unitCost === null ? [{ label: "Cost", value: "Pending" }] : [
              { label: "Unit cost", value: formatMoney(line.unitCost), mono: true },
              { label: "Extended cost", value: formatMoney(line.unitCost * line.requiredQty), mono: true },
            ]),
          ],
        },
      ],
    });
  };

  const assemblyName = !hasRecords
    ? "ASM-PUMP-400 · Rev C"
    : activeBom
      ? `${activeBom.parent_item_id} · Rev ${activeBom.revision || "A"}`
      : "";
  const bomLoading = isLiveServerConnected && (bomsQuery.isLoading || itemsQuery.isLoading || multiPlantQuery.isLoading);
  const studyLines = activeBom && changeableLines(activeBom, planData.date);
  const canStudy = activeBom && studyLines && studyLines.length > 0;
  const canQueue = activeBom && activeBom.company === activeCompany && bomPlantId &&
    Array.isArray(multiPlantQuery.data?.parts) && !multiPlantQuery.error && !itemsQuery.error && !bomsQuery.error;
  const showPoAction = canCreatePo && buyShortageLines.length > 0;
  const showProposeAction = isLiveServerConnected && canRunAnalyzer && !canCreatePo && buyShortageLines.length > 0;

  return (
    <>
      <div className="view-header">
        <h1 className="view-title">Materials &amp; Bill of Materials</h1>
        {(canStudy || canQueue || (canEditBom && (activeBom || !isLiveServerConnected))) && (
          <div className="view-actions">
            {canQueue && <button className="btn" type="button" onClick={() => setQueueTenant(activeTenant)}>
              <Layers size={13} /> Plan several builds
            </button>}
            {canStudy && (
              <button className="btn" type="button" onClick={() => setStudy({ tenant: activeTenant, component: selectedId ?? undefined })}>
                <GitBranch size={13} /> Preview change
              </button>
            )}
            {canEditBom && activeBom && (
              <button type="button" className="btn" onClick={() => openBomForm()}><Plus size={13} />New BOM</button>
            )}
            {canEditBom && (isActiveBomReleased ? (
              <button
                type="button"
                className="btn"
                data-testid="bom-revise-eco-btn"
                title="A released BOM changes through an engineering change order"
                onClick={handleReviseViaEco}
              >
                <GitBranch size={13} />
                <span>Revise via ECO</span>
              </button>
            ) : (
              <button type="button" className="btn" data-testid="bom-edit-btn" onClick={handleOpenEditBom}>
                <Pencil size={13} />
                <span>Edit BOM</span>
              </button>
            ))}
          </div>
        )}
      </div>
      {requestedStudyBomId && !requestedStudyBom && !bomLoading && <p role="alert">
        The bill of materials for this change is unavailable in the current company.{" "}
        <button className="btn-link" type="button" onClick={() => setStudy(undefined)}>Back to materials</button>
      </p>}
      {study?.tenant === activeTenant && activeBom && studyLines?.length && !bomLoading ? (
        <ChangeStudy
          key={activeTenant + ":" + activeBom.id + (mountStudy ? ":mount" : "")}
          bom={activeBom}
          buildQty={mountStudy ? monitorMountExample.units : buildQty}
          initialMovingSolid={mountStudy ? monitorMountExample.solid : undefined}
          data={planData}
          sources={{ boms: liveBoms, items: liveItems,
            stock: !multiPlantQuery.isError && !multiPlantQuery.isFetching && activeCompany === activeBom.company &&
              Array.isArray(multiPlantQuery.data?.parts) ? multiPlantQuery.data.parts as MultiPlantPartDto[] : undefined }}
          components={studyLines}
          selected={study.component}
          canDraft={liveAuthenticated && caps.can_edit_engineering_master && activeCompany === activeBom.company}
          canQuote={inBrowserSample || (liveAuthenticated && caps.can_write_sales && !caps.is_agent && activeCompany === activeBom.company)}
          onClose={() => setStudy(undefined)}
          onDraft={() => {
            setStudy(undefined);
            handleReviseViaEco();
          }}
        />
      ) : null}

      {queueOpen && activeBom && canQueue && <BuildQueue key={activeTenant + "/" + bomPlantId}
        vendors={liveVendors}
        source={{ company: activeCompany, plant: bomPlantId, date: planData.date, boms: liveBoms,
          items: liveItems, stock: multiPlantQuery.data!.parts as MultiPlantPartDto[] }}
        first={{ bomId: activeBom.id, name: "", quantity: buildQty }} close={() => setQueueTenant("")}/>}
      {(!isLiveServerConnected || liveBoms.length > 0) && (
      <div className="bom-build-line">
        <div className="bom-assembly">
          {hasRecords && liveBoms.length > 0 ? (
            <select
              className="select mono"
              value={selectedBomId}
              onChange={(e) => { setBomSelectionTouched(true); setSelectedBomId(e.target.value); }}
              aria-label="Assembly"
            >
              {liveBoms.map((b) => {
                const meta = [(b.plant_id ?? "").trim() && `Plant ${b.plant_id.trim()}`, (b.alt_bom ?? "").trim() && `Alt ${b.alt_bom?.trim()}`].filter(Boolean).join(" · ");
                return <option key={b.id} value={b.id}>{b.parent_item_id} · Rev {b.revision || "A"}{meta ? ` · ${meta}` : ""}</option>;
              })}
            </select>
          ) : (
            assemblyName && <span className="mono bom-assembly-name">{assemblyName}</span>
          )}
          {activeBom && (
            <span className={`status-signal ${isActiveBomReleased ? "ok" : "neutral"}`} data-testid="bom-lifecycle-badge">
              <span className="dot" />
              <span>{isActiveBomReleased ? "Released" : "Draft"}</span>
            </span>
          )}
        </div>
        <div className="bom-build-fields">
          <label className="bom-build-field">
            <span>Build</span>
            <input
              type="number"
              min={1}
              max={100000}
              className="input mono num"
              aria-label="Build quantity"
              value={buildQty}
              onChange={(e) => {
                const n = Number(e.target.value);
                setBuildQty(Math.max(1, Math.min(100000, Number.isFinite(n) ? Math.floor(n) : 1)));
              }}
            />
          </label>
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
          <label className="bom-build-field">
            <span>{showSapCodes ? "Effective (DATUV)" : "Effective"}</span>
            <input
              type="date"
              className="input mono"
              data-testid="bom-datuv-picker"
              value={datuv}
              onChange={(e) => setDatuv(e.target.value || todayIsoDate())}
            />
          </label>
        </div>
      </div>
      )}

      {!bomLoading && lines.length > 0 && (
        <div className="bom-summary">
          <div className="bom-summary-figures">
            <div className="bom-coverage" data-testid="bom-coverage">
              <strong>{limitingCoverage.toLocaleString()}</strong>{" "}
              <span>
                {limitingCoverage === 1 ? "assembly" : "assemblies"} covered{bomPlantId ? ` at ${bomPlantId}` : ""}
                {limitingPartId ? ` · ${limitingPartId} runs out first` : ""}
              </span>
            </div>
            <div className="inline-metric num">
              {totalCost === null ? (
                <>
                  <strong>Cost pending for {countOf(buildQty, "unit")}</strong>
                  <span className="metric-sep">·</span>
                  <span>{countOf(costLines.filter((line) => !priced(line)).length, "unpriced component")}</span>
                </>
              ) : (
                <>
                  <span><strong>{formatMoney(totalCost)}</strong> for {countOf(buildQty, "unit")}</span>
                  <span className="metric-sep">·</span>
                  <span>{formatMoney(totalCost / buildQty)} each</span>
                </>
              )}
              <span className="metric-sep">·</span>
              {shortageLines.length > 0 ? (
                <span className="status-signal err bom-shortages">
                  <span className="dot" />
                  <span className="bom-shortage-details">
                    <span>{shortageLines.length} of {countOf(lines.length, "BOM line")} short</span>
                    {buyShortageLines.length > 0 && <span>
                      {buyShortageValue === null ? "Purchase cost pending" : `${formatMoney(buyShortageValue)} to buy`}
                    </span>}
                    {makeShortageLines.length > 0 && <span>{countOf(makeShortageLines.length, "in-house line")} short</span>}
                    {unsourcedCount > 0 && <span>{countOf(unsourcedCount, "line")} without a source</span>}
                  </span>
                </span>
              ) : (
                <span className="status-signal ok">
                  <span className="dot" />
                  <span>Every component covered</span>
                </span>
              )}
            </div>
          </div>
          {!inBrowserSample && (showPoAction || showProposeAction || makeShortageLines.length > 0) && (
            <div className="view-actions">
              {makeShortageLines.length > 0 && (
                <button type="button" className="btn" title={makeShortageLines.map((l) => l.id).join(", ")} onClick={() => navigate("ops.planning")}>
                  <ArrowUpRight size={13} />
                  <span>Plan work orders</span>
                </button>
              )}
              {showProposeAction && (
                <button type="button" className="btn" disabled={runningAnalyzer} onClick={() => void handleRunShortageAnalyzer()}>
                  <Sparkles size={13} />
                  <span>{runningAnalyzer ? "Checking…" : "Propose ways to cover shortages"}</span>
                </button>
              )}
              {showPoAction && (
                <button
                  type="button"
                  className="btn btn-primary"
                  data-testid="create-shortage-po-btn"
                  onClick={() => {
                    if (!canIssuePoDirectly) setPoSaveAsDraft(true);
                    setPoVendorId("");
                    setPoModalOpen(true);
                  }}
                >
                  <ShoppingCart size={13} />
                  <span>Order {countOf(buyShortageLines.length, "short part")}</span>
                </button>
              )}
            </div>
          )}
        </div>
      )}

      {proposalSummary && (
        <div className="banner banner-ok bom-banner" data-testid="shortage-analyzer-result-banner">
          <span>{proposalSummary} waiting in Approvals.</span>
          <button type="button" className="btn" data-testid="open-approvals-from-bom-btn" onClick={() => navigate("ops.review")}>
            <ArrowUpRight size={13} />
            <span>Review in Approvals</span>
          </button>
        </div>
      )}

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Layers size={14} />
            <span>Exploded BOM</span>
          </h2>
          {inactiveDatuvCount > 0 && (
            <span className="bom-card-note" data-testid="bom-datuv-filtered-badge">
              {countOf(inactiveDatuvCount, "line")} not in effect on {datuv}
            </span>
          )}
        </div>
        {bomLoading ? (
          <div className="card-body bom-card-note">Loading the bill of materials…</div>
        ) : isLiveServerConnected && lines.length === 0 ? (
          <div className="card-body bom-empty">
            <span>
              {inactiveDatuvCount > 0
                ? `${inactiveDatuvCount === 1 ? "The BOM's only line is" : `All ${countOf(inactiveDatuvCount, "BOM line")} are`} outside the effective date ${datuv}.`
                : liveBoms.length === 0
                  ? "No BOMs yet."
                  : "This BOM has no lines yet."}
            </span>
            {canEditBom && inactiveDatuvCount === 0 ? (
              <button type="button" className="btn btn-primary" onClick={handleOpenEditBom}>
                <Plus size={13} />
                <span>{liveBoms.length === 0 ? "New BOM" : "Edit BOM"}</span>
              </button>
            ) : (
              <button type="button" className="btn" onClick={() => navigate("ops.master")}>
                <ArrowUpRight size={13} />
                <span>Open Master Data</span>
              </button>
            )}
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table stack-on-phone bom-explosion-table" data-testid="bom-explosion-table">
              <colgroup>
                <col />
                <col style={{ width: 58 }} />
                <col style={{ width: 72 }} />
                <col style={{ width: 72 }} />
                <col style={{ width: 104 }} />
                <col style={{ width: 147 }} />
                <col style={{ width: 84 }} />
                <col style={{ width: 84 }} />
                <col style={{ width: 92 }} />
                <col style={{ width: showSapCodes ? 170 : 130 }} />
              </colgroup>
              <thead>
                <tr>
                  <th>Component</th>
                  <th>Source</th>
                  <th className="align-right">{lines.some(l => l.qtyPerBatch) ? "Usage" : "Per unit"}</th>
                  <th className="align-right">Required</th>
                  <th className="align-right">On hand</th>
                  <th className="align-right">Usable</th>
                  <th className="align-right">This build</th>
                  <th className="align-right">Unit cost</th>
                  <th className="align-right">Extended</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {lines.map((line) => {
                  return (
                    <tr
                      key={line.key}
                      className={selectedId === line.id ? "selected" : undefined}
                      onClick={() => handleInspectBomLine(line)}
                    >
                      <td className="lead-on-phone bom-component-cell" style={{ ["--bom-depth" as string]: line.level - 1 }}>
                        <div className="mono">
                          {line.level > 1 ? "↳ " : ""}
                          {line.makeOrBuy ? <RecordLink kind="part" id={line.id} /> : line.id}
                        </div>
                        {line.makeOrBuy && line.name !== line.id && (
                          <div className="bom-component-name" title={line.name}>{line.name}</div>
                        )}
                        {line.unitCost === null && (
                          <div className="bom-component-name">
                            {line.makeOrBuy ? "No standard cost" : "No part record"}
                          </div>
                        )}
                      </td>
                      <td className="cell-secondary" data-label="Source">{line.makeOrBuy ?? "—"}</td>
                      <td
                        className="align-right mono num nowrap"
                        data-label="Per unit"
                        title={line.scrapPct > 0 ? `${line.qtyPerAssembly} ${line.unit} with ${line.scrapPct}% scrap` : undefined}
                      >
                        {componentUsage(line)}
                      </td>
                      <td className="align-right mono num nowrap" data-label="Required">{line.requiredQty}</td>
                      <td className="align-right num" data-label="On hand" data-testid={`bom-stock-${line.key}`}>
                        <div>
                          {line.stock?.onHand == null ? "—" : materialQty(line.stock.onHand)}
                          {line.plantId && line.plantId !== bomPlantId && <span className="bom-stock-plant"> at {line.plantId}</span>}
                        </div>
                        {line.stock?.details.map(([label, qty]) => (
                          <div className="bom-stock-note" key={label}>{materialQty(qty)} {label}</div>
                        ))}
                      </td>
                      <td className="align-right num" data-label="Usable" data-testid={`bom-usable-${line.key}`}>
                        <strong>{line.usableQty}</strong>
                        {line.stock && line.stock.projected < 0 && (
                          <div className="bom-stock-note warn">{materialQty(-line.stock.projected)} short before build</div>
                        )}
                        {line.suggestedTransfer ? (
                          <div className="bom-stock-note">Suggested {line.suggestedTransfer.qty} from {line.suggestedTransfer.from}</div>
                        ) : (
                          line.elsewhere && <div className="bom-stock-note">{line.elsewhere.qty} transferable from {line.elsewhere.plant}</div>
                        )}
                      </td>
                      <td className="align-right nowrap" data-label="This build">
                        {line.shortageQty > 0 ? (
                          <span className="status-signal err mono num">
                            <span className="dot" />
                            <span>Short {line.shortageQty} {line.unit}</span>
                          </span>
                        ) : (
                          <span className="status-signal ok">
                            <span className="dot" />
                            <span>Covered</span>
                          </span>
                        )}
                      </td>
                      {line.unitCost === null ? (
                        <td colSpan={2} className="align-right" data-label="Cost">
                          <span className="status-signal warn"><span className="dot" />Pending</span>
                          <div>
                            <button type="button" className="btn-link" title={`Set the standard cost for ${line.id}`}
                              onClick={(event) => {
                                event.stopPropagation();
                                openMasterItem(line);
                              }}>Open Master Data</button>
                          </div>
                        </td>
                      ) : (
                        <>
                          <td className="align-right money nowrap hide-on-phone">{formatMoney(line.unitCost)}</td>
                          <td
                            className="align-right money nowrap"
                            data-label="Extended"
                            style={line.rollupQty === 0 ? { color: "var(--text-muted)" } : undefined}
                            title={line.rollupQty === 0 ? "Included in the subassembly's own cost" : undefined}
                          >
                            {formatMoney(line.unitCost * line.requiredQty)}
                          </td>
                        </>
                      )}
                      <td className="align-right nowrap row-actions" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          menuLabel={`Actions for ${line.id}`}
                          primary={{
                            label: showSapCodes ? "Where used (CS15)" : "Where used",
                            testId: `bom-row-where-used-${line.id}`,
                            onClick: () => openWhereUsedForPart(line.id),
                          }}
                          overflow={[
                            ...(studyLines?.some(item => item.component_item_id === line.id)
                              ? [{ label: "Preview change", onClick: () => setStudy({ tenant: activeTenant, component: line.id }) }]
                              : []),
                            ...(line.makeOrBuy ? [{ label: "Open in Parts & 3D", onClick: () => openRecord("part", line.id) }] : []),
                            ...(canEditBom ? [{ label: "Start ECO", onClick: () => startEco(line.id) }] : []),
                            { label: "Inspect details", dividerBefore: true, onClick: () => handleInspectBomLine(line) },
                          ]}
                        />
                      </td>
                    </tr>
                  );
                })}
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
        subtitle={`${countOf(buyShortageLines.length, "purchased line")} short for ${countOf(buildQty, "unit")}`}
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
              disabled={creatingPo || buyShortageLines.length === 0 || buyShortageValue === null || (isLiveServerConnected && !poVendorId)}
              onClick={() => void handleCreateShortagePo()}
            >
              <ShoppingCart size={13} />
              <span>
                {creatingPo
                  ? "Creating PO…"
                  : poSaveAsDraft
                    ? "Save draft PO"
                    : "Issue PO"}
              </span>
            </button>
          </div>
        }
      >
        <div className="form-grid" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
          {makeShortageLines.length > 0 && (
            <div className="banner banner-info" data-testid="make-shortage-skip-note">
              <span>
                Made in-house, so not on this order:{" "}
                <span className="mono">{makeShortageLines.map((l) => l.id).join(", ")}</span>
              </span>
            </div>
          )}

          <label className="form-field">
            <span>Supplier</span>
            <select
              className="select"
              value={poVendorId}
              onChange={(e) => setPoVendorId(e.target.value)}
            >
              <option value="">
                {vendorsQuery.isLoading ? "Loading suppliers…" : liveVendors.length ? "Choose a supplier" : "No suppliers available"}
              </option>
              {liveVendors.map((v) => (
                <option key={v.id} value={v.id}>
                  {v.code || v.id} — {v.name}
                </option>
              ))}
            </select>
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
                  <th>Plant</th>
                  <th className="align-right">Order Qty</th>
                  <th className="align-right">Unit Cost</th>
                  <th className="align-right">Line Total</th>
                </tr>
              </thead>
              <tbody>
                {buyShortageLines.map((l) => {
                  const qty = l.moqRoundedOrderQty || l.shortageQty;
                  return (
                    <tr key={l.key}>
                      <td>
                        <div className="mono" style={{ fontWeight: 650 }}>{l.id}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {l.name}
                        </div>
                      </td>
                      <td className="mono">{l.plantId || bomPlantId || defaultPlantId}</td>
                      <td className="align-right mono num">{qty} {l.unit}</td>
                      <td className="align-right money">
                        {l.unitCost === null ? (
                          <button type="button" className="btn-link" onClick={() => openMasterItem(l)}>Set cost</button>
                        ) : formatMoney(l.unitCost)}
                      </td>
                      <td className="align-right money">{formatCost(l.unitCost, qty)}</td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        </div>
      </DrawerModal>
      <datalist id="bom-where-used-part-options">
        {liveItems.map((it) => (
          <option key={it.id} value={it.id}>
            {it.name}
          </option>
        ))}
        {!hasRecords &&
          DEMO_ENGINEERING_PARTS.map((p) => (
            <option key={p.id} value={p.id}>
              {p.name}
            </option>
          ))}
      </datalist>

      {/* Inline Edit BOM Drawer */}
      <DrawerModal
        open={editBomOpen}
        onClose={() => setEditBomOpen(false)}
        title={editingId ? `Edit BOM · ${editingId}` : "Create Assembly BOM"}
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
            const currentBomPlant = editBomPlantId || activeBom?.plant_id || defaultPlantId;
            const hasCustomPlant = Boolean(currentBomPlant && !tenantPlants.some((p) => p.id === currentBomPlant));
            return (
              <div className="bom-edit-header">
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
                  newBomLine(prev.length),
                ])
              }
            >
              <Plus size={12} />
              <span>Add component</span>
            </button>
          </div>

          <div className="bom-component-editor" data-testid="bom-edit-lines-table">
            {editBomLines.map((row, idx) => {
              const patchRow = (patch: Partial<BomLineRecord>) =>
                setEditBomLines(prev => prev.map((r, i) => i === idx ? { ...r, ...patch } : r));
              const line = (idx + 1) * 10;
              const hasScrap = Number(row.component_scrap_pct) > 0;
              const restricted = !!(row.is_optional || row.is_by_product || row.alt_item_group);
              const selected = itemById.get(row.component_item_id);
              return (
                <div className="bom-component-edit" key={idx}>
                  <label className="form-field bom-edit-part">
                    <span>Line #{line} · Component</span>
                    <input required className="input mono" list="bom-where-used-part-options" placeholder="Part ID" value={row.component_item_id}
                      onChange={e => {
                        const item = itemById.get(e.target.value);
                        patchRow({ component_item_id: e.target.value, unit: item?.base_unit || row.unit });
                      }} />
                  </label>
                  <label className="form-field">
                    <span>Quantity</span>
                    <input required type="number" min={row.fixed_qty ? "0.0001" : "0.000001"} step={row.fixed_qty ? "0.0001" : "any"}
                      className="input mono num" value={row.qty_per} onChange={e => patchRow({qty_per: e.target.value})} />
                  </label>
                  <label className="form-field">
                    <span>Unit</span>
                    <select className="select mono" value={row.unit} onChange={e => patchRow({ unit: e.target.value })}>
                      {Array.from(new Set([row.unit, ...VALID_RUST_UNITS]), u => <option key={u} value={u}>{u}</option>)}
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Usage</span>
                    <select className="select" value={row.fixed_qty ? "batch" : "unit"}
                      onChange={e => patchRow({ fixed_qty: e.target.value === "batch" })}>
                      <option value="unit">{Number(editBomBaseQty) === 1 ? "Per unit" : "Per " + editBomBaseQty + " units"}</option>
                      <option value="batch" disabled={restricted || hasScrap}>Per batch</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Scrap %</span>
                    {row.fixed_qty ? <strong className="bom-included">Included</strong> :
                      <input type="number" step="any" min={0} className="input mono num" value={row.component_scrap_pct ?? "0"}
                        onChange={e => patchRow({ component_scrap_pct: e.target.value })} />}
                  </label>
                  <label className="form-field">
                    <span>Op. seq.</span>
                    <input type="number" min={1} className="input mono num" value={row.operation_seq ?? ""}
                      onChange={e => patchRow({ operation_seq: Number(e.target.value) || undefined })} />
                  </label>
                  <button type="button" className="btn-icon btn-ghost bom-edit-remove" title="Remove line"
                    aria-label={"Remove line " + line} onClick={() => setEditBomLines(prev => prev.filter((_, i) => i !== idx))}>
                    <Trash2 size={13} />
                  </button>
                  {(row.fixed_qty || hasScrap || selected) && <div className="bom-component-note">
                    {selected && <span>{selected.name}</span>}
                    {row.fixed_qty && <span>Use {row.qty_per} {row.unit} once per work order, including waste.</span>}
                    {hasScrap && !restricted && <span>For a fixed batch, include waste in the quantity and clear Scrap %.</span>}
                  </div>}
                </div>
              );
            })}
          </div>
        </form>
      </DrawerModal>

      {/* Where Used (CS15) Reverse-BOM Impact Drawer */}
      <DrawerModal
        open={whereUsedOpen}
        onClose={() => setWhereUsedOpen(false)}
        title={`${showSapCodes ? "Where Used (CS15)" : "Where Used"}${whereUsedPartId ? ` · ${whereUsedPartId}` : ""}`}
        subtitle="Every assembly that uses this part, and the open orders that build or sell them."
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

          </div>

          {whereUsedParents.length > 0 && (
            <div className="inline-metric num" data-testid="where-used-summary">
              <span>
                Used in <strong>{countOf(whereUsedStats.totalParents, "assembly", "assemblies")}</strong>
                {whereUsedStats.maxDepth > 1 ? `, up to ${whereUsedStats.maxDepth} levels up` : ""}
              </span>
              <span className="metric-sep">·</span>
              <span style={{ color: whereUsedStats.openWos > 0 ? "var(--warn-ink)" : undefined }}>
                {countOf(whereUsedStats.openWos, "open work order")}
              </span>
              <span className="metric-sep">·</span>
              <span style={{ color: whereUsedStats.openSos > 0 ? "var(--err-ink)" : undefined }}>
                {countOf(whereUsedStats.openSos, "open sales order")}
              </span>
            </div>
          )}

          {isLiveServerConnected && whereUsedQuery.isLoading ? (
            <div className="banner banner-info">Finding the assemblies that use {whereUsedPartId}…</div>
          ) : isLiveServerConnected && whereUsedQuery.error ? (
            <div className="banner banner-error">
              Couldn't load where <span className="mono">{whereUsedPartId}</span> is used. Check the part number.
            </div>
          ) : whereUsedParents.length === 0 ? (
            <div className="banner banner-info" data-testid="where-used-empty-state">
              <span>
                No active BOM uses <strong className="mono">{whereUsedPartId || "this part"}</strong>.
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
                      <td className="mono num">{entry.depth}</td>
                      <td>
                        <div className="mono" style={{ paddingLeft: Math.max(0, entry.depth - 1) * 12 }}>
                          {entry.depth > 1 ? "↳ " : ""}
                          <RecordLink
                            kind="part"
                            id={entry.parent_part_id}
                            onOpen={() => setWhereUsedOpen(false)}
                          />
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
                          {entry.qty_per} {entry.unit}{entry.fixed_qty && " per batch"}
                        </div>
                        {entry.depth > 1 && entry.cumulative_qty_per && (entry.cumulative_fixed_qty || entry.cumulative_qty_per !== entry.qty_per) && (
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            {entry.cumulative_qty_per} in all{entry.cumulative_fixed_qty && " per batch"}
                          </div>
                        )}
                      </td>
                      <td className="align-right">
                        <WhereUsedOrders
                          count={entry.open_work_orders}
                          ids={entry.open_work_order_ids ?? []}
                          kind="work_order"
                          onOpen={() => setWhereUsedOpen(false)}
                        />
                      </td>
                      <td className="align-right">
                        <WhereUsedOrders
                          count={entry.open_sales_orders}
                          ids={entry.open_sales_order_ids ?? []}
                          kind="sales_order"
                          onOpen={() => setWhereUsedOpen(false)}
                        />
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
