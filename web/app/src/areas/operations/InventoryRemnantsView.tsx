import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { AlertTriangle, Boxes, Layers, Scissors, ShieldCheck } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_REMNANTS,
  DEMO_STOCK_POSITIONS,
  type DemoBarRemnant,
  type DemoStockPosition,
} from "../../data/demoWorkspace";
import {
  BKQ_SPECIAL_STOCK_ROWS,
  isHanaSandboxTenant,
  type HanaSpecialStockRow,
} from "../../data/hanaSandboxData";
import { formatMoney, parseDecimal } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

function normalizeBucket(raw: unknown): DemoStockPosition["bucket"] {
  if (typeof raw === "string") {
    if (raw.toLowerCase().includes("project") || raw.toLowerCase().includes("qstock")) {
      return "ProjectQStock";
    }
    if (raw.toLowerCase().includes("subcontract")) {
      return "AtSubcontractor";
    }
    return "Unrestricted";
  }
  if (raw && typeof raw === "object") {
    if ("ProjectQStock" in raw) return "ProjectQStock";
    if ("AtSubcontractor" in raw) return "AtSubcontractor";
  }
  return "Unrestricted";
}

function extractLiveStock(raw: Record<string, unknown> | undefined): DemoStockPosition[] | null {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.positions)) return null;
  return (raw.positions as Array<Record<string, unknown>>).map((pos, idx) => ({
    id: `${String(pos.part_id ?? idx)}-${String(pos.plant ?? "")}-${String(pos.storage_location ?? "")}-${idx}`,
    partId: String(pos.part_id ?? ""),
    plant: String(pos.plant ?? "US-01"),
    storageLocation: String(pos.storage_location ?? "RAW"),
    bucket: normalizeBucket(pos.bucket),
    lotId: String(pos.lot_id ?? pos.serial_no ?? "—"),
    onHand: String(pos.on_hand ?? "0"),
    reserved: String(pos.reserved ?? "0"),
    available: String(pos.available ?? pos.on_hand ?? "0"),
    unit: String(pos.base_unit ?? "EA"),
    unitCost: String(pos.unit_cost ?? "0.00"),
    totalValue: String(pos.total_value ?? "0.00"),
  }));
}

function extractLiveRemnants(raw: Record<string, unknown> | undefined): DemoBarRemnant[] | null {
  if (!raw || typeof raw !== "object" || !Array.isArray(raw.remnants)) return null;
  return (raw.remnants as Array<Record<string, unknown>>).map((r, idx) => {
    const cs = r.cross_section;
    const profile =
      typeof cs === "string"
        ? cs
        : cs && typeof cs === "object"
          ? JSON.stringify(cs)
          : String(r.profile ?? "Bar Stock");
    const rawStatus = String(r.status ?? "Available").toLowerCase();
    const status: DemoBarRemnant["status"] =
      rawStatus.includes("alloc") || rawStatus.includes("scrap") ? "Allocated" : "Available";
    return {
      id: String(r.remnant_id ?? r.id ?? `REM-${idx + 1}`),
      material: String(r.alloy ?? r.material ?? r.part_id ?? "Bar Stock"),
      profile,
      heatLot: String(r.heat_number ?? r.lot_id ?? "—"),
      mtrId: String(r.mtr_id ?? r.mtr_ref ?? "MTR-ON-FILE"),
      remainingIn: Number(parseDecimal(String(r.remaining_length_in ?? "0"))).toFixed(6),
      originalIn: Number(parseDecimal(String(r.original_length_in ?? "0"))).toFixed(6),
      rackBin: String(r.rack_bin ?? r.storage_location ?? r.plant ?? "RACK"),
      status,
    };
  });
}

export function InventoryRemnantsView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const isBkqTenant = isHanaSandboxTenant(activeTenant);

  const [subtab, setSubtab] = useState<"ledger-remnants" | "hana-mmbe">(
    isBkqTenant ? "hana-mmbe" : "ledger-remnants",
  );
  const [mmbeFilter, setMmbeFilter] = useState<string>("all");
  const [previewRemnants, setPreviewRemnants] = useState<DemoBarRemnant[]>(DEMO_REMNANTS);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [cutLengthIn, setCutLengthIn] = useState("6.250000");

  useEffect(() => {
    setSubtab(isHanaSandboxTenant(activeTenant) ? "hana-mmbe" : "ledger-remnants");
  }, [activeTenant]);

  const stockQuery = useQuery({
    queryKey: ["ledger-stock", activeTenant],
    queryFn: () => bomcadApi.getStockLedger(activeTenant),
    enabled: isLiveServerConnected && subtab === "ledger-remnants",
    retry: false,
  });

  const remnantsQuery = useQuery({
    queryKey: ["ledger-remnants", activeTenant],
    queryFn: () => bomcadApi.getRemnants(activeTenant),
    enabled: isLiveServerConnected && subtab === "ledger-remnants",
    retry: false,
  });

  const hanaSpecialStockQuery = useQuery({
    queryKey: ["hana-special-stock", activeTenant],
    queryFn: () => bomcadApi.getHanaSpecialStock(activeTenant),
    enabled: isLiveServerConnected && subtab === "hana-mmbe",
    retry: false,
  });

  useQueryErrorToast("HANA special stock query", hanaSpecialStockQuery.error, isLiveServerConnected && subtab === "hana-mmbe");

  const stockPositions = useMemo<DemoStockPosition[]>(() => {
    const live = extractLiveStock(stockQuery.data);
    if (live) return live;
    return isLiveServerConnected ? [] : DEMO_STOCK_POSITIONS;
  }, [stockQuery.data, isLiveServerConnected]);

  const remnants = useMemo<DemoBarRemnant[]>(() => {
    const live = extractLiveRemnants(remnantsQuery.data);
    if (live) return live;
    return isLiveServerConnected ? [] : previewRemnants;
  }, [remnantsQuery.data, isLiveServerConnected, previewRemnants]);

  const mmbeRows = useMemo<HanaSpecialStockRow[]>(() => {
    const live = hanaSpecialStockQuery.data;
    if (isLiveServerConnected && live && Array.isArray(live.buckets) && live.buckets.length > 0) {
      const mapped = (live.buckets as Array<Record<string, unknown>>).map((b, idx) => ({
        id: String(b.id ?? `live-mmbe-${idx}`),
        sapTable: (String(b.sap_table ?? "MARD") as HanaSpecialStockRow["sapTable"]),
        specialStockIndicator: String(b.special_stock_indicator ?? b.bucket ?? "Own"),
        bucketLabel: String(b.bucket_label ?? b.bucket ?? "Stock"),
        plant: String(b.plant ?? "1010"),
        sloc: String(b.sloc ?? "1001"),
        material: String(b.material ?? ""),
        batchOrOwner: String(b.batch_or_owner ?? b.batch ?? "Own"),
        qty: Number(b.qty ?? 0),
        unit: String(b.unit ?? "EA"),
        nettableForMrp: Boolean(b.nettable_for_mrp ?? !b.expired),
        glAccount: String(b.gl_account ?? "1300"),
        valuation: String(b.valuation ?? "$0.00"),
        expiryDate: b.vfdat ? String(b.vfdat) : undefined,
        expired: Boolean(b.expired),
        qalsLot: b.qals_lot ? String(b.qals_lot) : undefined,
        zzHeatLot: b.zz_heat_lot ? String(b.zz_heat_lot) : undefined,
        note: String(b.note ?? ""),
      }));
      return mapped;
    }
    return BKQ_SPECIAL_STOCK_ROWS;
  }, [hanaSpecialStockQuery.data, isLiveServerConnected]);

  const filteredMmbeRows = useMemo(() => {
    if (mmbeFilter === "all") return mmbeRows;
    return mmbeRows.filter((r) => r.material === mmbeFilter);
  }, [mmbeFilter, mmbeRows]);

  const handleCutRemnant = async (rem: DemoBarRemnant) => {
    const cut = parseDecimal(cutLengthIn);
    const current = parseDecimal(rem.remainingIn);
    if (cut <= 0 || cut >= current) {
      pushToast({ tone: "error", title: "Cut length must be less than remaining bar length" });
      return;
    }

    if (isLiveServerConnected) {
      try {
        const res = await bomcadApi.cutRemnant(activeTenant, {
          remnant_id: rem.id,
          blank_length_in: cut.toFixed(6),
          blank_count: 1,
          kerf_in: "0.125000",
        });
        await queryClient.invalidateQueries({ queryKey: ["ledger-remnants", activeTenant] });
        await queryClient.invalidateQueries({ queryKey: ["ledger-stock", activeTenant] });
        const remOut = (res.remnant ?? {}) as Record<string, unknown>;
        const nextLen = String(remOut.remaining_length_in ?? Math.max(0, current - cut - 0.125).toFixed(6));
        pushToast({
          tone: "ok",
          title: `Cut ${cut.toFixed(3)} in (+0.125 in kerf) from ${rem.id}`,
          detail: `Remaining drop: ${nextLen} in (Heat ${rem.heatLot}).`,
        });
      } catch (err) {
        reportApiError(`Cut remnant ${rem.id}`, err);
      }
      return;
    }

    const nextLen = Math.max(0, current - cut - 0.125).toFixed(6);
    setPreviewRemnants((prev) =>
      prev.map((r) => (r.id === rem.id ? { ...r, remainingIn: nextLen } : r)),
    );
    pushToast({
      tone: "ok",
      title: `Cut ${cut.toFixed(3)} in (+0.125 in kerf) from ${rem.id}`,
      detail: `Remaining drop: ${nextLen} in (Heat ${rem.heatLot}).`,
    });
  };

  const inspectMmbeRow = (row: HanaSpecialStockRow) => {
    setSelectedId(row.id);
    const zzExtensions: Record<string, string> = {};
    if (row.zzHeatLot) zzExtensions.ZZ_HEAT_LOT = row.zzHeatLot;
    if (row.expiryDate) zzExtensions.MCHA_VFDAT = row.expiryDate;
    if (row.qalsLot) zzExtensions.QALS_PRUEFLOS = row.qalsLot;
    if (row.sapTable === "MKOL") zzExtensions.MRKO_VALUATION = "$0.00 until 411 K";

    inspect({
      id: `${row.sapTable}:${row.plant}:${row.material}:${row.batchOrOwner}`,
      kind: `MMBE · ${row.bucketLabel}`,
      area: "operations",
      title: `${row.material} (${row.qty} ${row.unit})`,
      status: {
        label: row.expired
          ? `EXPIRED ${row.expiryDate}`
          : row.nettableForMrp
            ? "Nettable for MRP"
            : "Segregated / Non-Nettable",
        tone: row.expired ? "red" : row.nettableForMrp ? "green" : "orange",
      },
      deepLink: `bomcad://${activeTenant}/operations/inventory/mmbe/${row.sapTable}/${row.plant}/${row.material}`,
      sapLineage: {
        sourceTable: row.qalsLot ? `${row.sapTable} / QALS` : row.sapTable === "MCHB" ? "MCHB / MCHA / MCH1" : row.sapTable,
        sapKey: `${row.plant} / ${row.sloc} / ${row.material} / ${row.batchOrOwner}`,
        mandt: "100",
        scalingNote:
          row.sapTable === "MKOL"
            ? "Vendor Consignment K · GL Valuation $0.00 until 411 K"
            : row.valuation.startsWith("¥")
              ? "TCURX JPY ×100 Verified"
              : `GL Account ${row.glAccount}`,
        rawColumnCount: 132,
        zzExtensions: Object.keys(zzExtensions).length > 0 ? zzExtensions : { SOBKZ: row.specialStockIndicator },
      },
      sections: [
        {
          title: "5-Way Special Stock & MRP Netting",
          items: [
            { label: "SAP Bucket", value: `${row.sapTable} · ${row.specialStockIndicator}`, mono: true },
            { label: "Plant / SLoc", value: `${row.plant} / ${row.sloc}`, mono: true },
            { label: "Batch / Owner", value: row.batchOrOwner, mono: true },
            { label: "Quantity", value: `${row.qty} ${row.unit}`, mono: true },
            { label: "GL Account / Valuation", value: `${row.glAccount} · ${row.valuation}`, mono: true },
            {
              label: "MRP / ATP Nettable",
              value: row.nettableForMrp ? "YES — Included" : "NO — Strictly Excluded",
              tone: row.nettableForMrp ? "green" : "red",
            },
            { label: "Rule Detail", value: row.note },
          ],
        },
      ],
    });
  };

  const stockColumns = useMemo<ColumnDef<DemoStockPosition, unknown>[]>(
    () => [
      { accessorKey: "partId", header: "Part ID", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.partId}</span> },
      { accessorKey: "plant", header: "Plant / Bin", cell: ({ row }) => <span className="mono">{row.original.plant} · {row.original.storageLocation}</span> },
      {
        accessorKey: "bucket",
        header: "Stock Bucket",
        cell: ({ row }) => (
          <span
            className={`badge ${
              row.original.bucket === "Unrestricted"
                ? "badge-green"
                : row.original.bucket === "ProjectQStock"
                  ? "badge-blue"
                  : "badge-orange"
            }`}
          >
            {row.original.bucket}
          </span>
        ),
      },
      { accessorKey: "lotId", header: "Heat / Lot", cell: ({ row }) => <span className="mono">{row.original.lotId}</span> },
      { accessorKey: "onHand", header: "On Hand", meta: { align: "right" }, cell: ({ row }) => <span className="mono num">{row.original.onHand}</span> },
      { accessorKey: "available", header: "Available", meta: { align: "right" }, cell: ({ row }) => <span className="mono num">{row.original.available}</span> },
      { accessorKey: "totalValue", header: "Valuation", meta: { align: "right" }, cell: ({ row }) => <span className="money">{formatMoney(row.original.totalValue)}</span> },
    ],
    [],
  );

  const remnantColumns = useMemo<ColumnDef<DemoBarRemnant, unknown>[]>(
    () => [
      { accessorKey: "id", header: "Remnant ID", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.id}</span> },
      { accessorKey: "material", header: "Alloy & Profile", cell: ({ row }) => `${row.original.material} · ${row.original.profile}` },
      { accessorKey: "heatLot", header: "Heat / MTR", cell: ({ row }) => <span className="mono">{row.original.heatLot} ({row.original.mtrId})</span> },
      { accessorKey: "rackBin", header: "Rack Bin", cell: ({ row }) => <span className="mono">{row.original.rackBin}</span> },
      { accessorKey: "remainingIn", header: "Remaining (in · 6-dp)", meta: { align: "right" }, cell: ({ row }) => <span className="mono num" style={{ fontWeight: 700 }}>{row.original.remainingIn}</span> },
      {
        id: "cut",
        header: "Saw Cut",
        meta: { align: "right" },
        cell: ({ row }) => (
          <button
            type="button"
            className="btn"
            onClick={(e) => {
              e.stopPropagation();
              void handleCutRemnant(row.original);
            }}
          >
            <Scissors size={12} />
            <span>Cut {cutLengthIn.slice(0, 5)}"</span>
          </button>
        ),
      },
    ],
    [cutLengthIn, isLiveServerConnected, activeTenant],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Inventory Buckets & 6-dp Bar Remnants</h1>
          <p className="view-subtitle">
            Strict isolation across Unrestricted, Q-Stock, Subcontractor (O), MTO (E), Consignment (K), Batch VFDAT Expiry & 6-dp bar drops.
          </p>
        </div>
        {subtab === "ledger-remnants" && (
          <div className="view-actions">
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
              <span>Cut Length (in):</span>
              <input
                className="input mono num"
                style={{ width: 112 }}
                value={cutLengthIn}
                onChange={(e) => setCutLengthIn(e.target.value)}
              />
            </label>
          </div>
        )}
      </div>

      <div className="subtabs" role="tablist" aria-label="Inventory sections">
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "ledger-remnants"}
          className={`subtab${subtab === "ledger-remnants" ? " active" : ""}`}
          onClick={() => setSubtab("ledger-remnants")}
        >
          <Scissors size={13} />
          <span>Stock Ledger & 6-dp Remnants</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={subtab === "hana-mmbe"}
          className={`subtab${subtab === "hana-mmbe" ? " active" : ""}`}
          onClick={() => setSubtab("hana-mmbe")}
          data-testid="hana-mmbe-tab"
        >
          <Layers size={13} />
          <span>SAP HANA 5-Way Special Stock (MMBE)</span>
        </button>
      </div>

      {subtab === "ledger-remnants" && (
        <>
          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Boxes size={14} />
                <span>Stock Ledger Positions</span>
              </h2>
              <span className="badge badge-teal">FIFO / Moving Average</span>
            </div>
            <DataTable
              data={stockPositions}
              columns={stockColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(pos) => {
                setSelectedId(pos.id);
                inspect({
                  id: pos.id,
                  kind: `Stock · ${pos.bucket}`,
                  area: "operations",
                  title: `${pos.partId} @ ${pos.storageLocation}`,
                  status: { label: pos.bucket, tone: pos.bucket === "Unrestricted" ? "green" : "blue" },
                  deepLink: `bomcad://${activeTenant}/operations/inventory/${pos.partId}/${pos.lotId}`,
                  sections: [
                    {
                      title: "Quantities & Valuation",
                      items: [
                        { label: "Plant / Bin", value: `${pos.plant} · ${pos.storageLocation}`, mono: true },
                        { label: "Heat / Lot", value: pos.lotId, mono: true },
                        { label: "On Hand (6-dp)", value: pos.onHand, mono: true },
                        { label: "Available", value: pos.available, mono: true },
                        { label: "Total Value", value: formatMoney(pos.totalValue), mono: true },
                      ],
                    },
                  ],
                });
              }}
              searchPlaceholder="Filter stock by part, bucket, or heat lot…"
            />
          </div>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Scissors size={14} />
                <span>Heat-Tracked Bar Stock Remnants</span>
              </h2>
              <span className="badge badge-neutral mono">Kerf: 0.125000 in</span>
            </div>
            <DataTable
              data={remnants}
              columns={remnantColumns}
              getRowId={(r) => r.id}
              selectedId={selectedId}
              onSelectRow={(rem) => {
                setSelectedId(rem.id);
                inspect({
                  id: rem.id,
                  kind: "6-dp Bar Remnant",
                  area: "operations",
                  title: `${rem.material} · ${rem.profile}`,
                  status: { label: rem.status, tone: rem.status === "Available" ? "green" : "orange" },
                  deepLink: `bomcad://${activeTenant}/operations/remnants/${rem.id}`,
                  sections: [
                    {
                      title: "Traceability & Drop Length",
                      items: [
                        { label: "Heat Lot", value: rem.heatLot, mono: true },
                        { label: "MTR Certificate", value: rem.mtrId, mono: true },
                        { label: "Rack Bin", value: rem.rackBin, mono: true },
                        { label: "Remaining Length", value: `${rem.remainingIn} in`, mono: true },
                        { label: "Original Bar", value: `${rem.originalIn} in`, mono: true },
                      ],
                    },
                  ],
                });
              }}
            />
          </div>
        </>
      )}

      {subtab === "hana-mmbe" && (
        <div data-testid="hana-mmbe-matrix" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
          {/* 5-Way MMBE KPI Strip */}
          <div className="kpi-grid">
            <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[0])}>
              <span className="kpi-label">MARD Plant Stock (1010)</span>
              <span className="kpi-value mono num">40 / 12 / 6 EA</span>
              <span className="kpi-sub">Unres · QM (QALS 01000049210) · Blocked</span>
            </div>
            <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[3])}>
              <span className="kpi-label">MSLB Subcontract (O)</span>
              <span className="kpi-value mono num">25 EA</span>
              <span className="kpi-sub">At VEND-JP-COAT · GL 1315</span>
            </div>
            <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[4])}>
              <span className="kpi-label">MSKA MTO Stock (E)</span>
              <span className="kpi-value mono num">18 EA</span>
              <span className="kpi-sub">Pegged SO 0000501887/000010</span>
            </div>
            <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[5])}>
              <span className="kpi-label">MKOL Consignment (K)</span>
              <span className="kpi-value mono num">100 EA @ $0.00</span>
              <span className="kpi-sub">VEND-PARKER · $0.00 GL until 411 K</span>
            </div>
            <div className="kpi-card" onClick={() => inspectMmbeRow(mmbeRows[7])}>
              <span className="kpi-label">MCHB Nettable (3010)</span>
              <span className="kpi-value mono num" style={{ color: "var(--status-green)" }}>
                50 EA Nettable
              </span>
              <span className="kpi-sub" style={{ color: "var(--status-red)" }}>
                30 EA Expired (B2025-041) Excluded
              </span>
            </div>
          </div>

          <div className="banner banner-warn" style={{ alignItems: "center", justifyContent: "space-between", flexWrap: "wrap" }}>
            <span style={{ display: "inline-flex", alignItems: "center", gap: 8 }}>
              <AlertTriangle size={15} style={{ color: "var(--status-red)" }} />
              <span>
                <strong>Batch Shelf-Life Guard (As Of 2026-06-15):</strong> BK-SEAL-VITON-80 in Plant 3010 holds 80 EA raw MARD.LABST, but Batch{" "}
                <strong className="mono">B2025-041 (30 EA · VFDAT 2026-05-31)</strong> is <strong style={{ color: "var(--status-red)" }}>EXPIRED 2026-05-31</strong> and excluded — Nettable Supply ={" "}
                <strong className="mono">50 EA</strong> (Batch B2026-099).
              </span>
            </span>
            <span className="badge badge-green mono">Nettable: 50 EA</span>
          </div>

          <div className="card">
            <div className="card-header">
              <h2 className="card-title">
                <Boxes size={14} />
                <span>5-Way MMBE Special Stock & Batch Shelf-Life Matrix (MANDT 100)</span>
              </h2>
              <div className="segmented" role="group" aria-label="Filter MMBE by material">
                {["all", "BK-VALVE-BODY-316", "BK-SEAL-VITON-80", "BK-VLV-400"].map((mat) => (
                  <button
                    key={mat}
                    type="button"
                    className={mmbeFilter === mat ? "active" : ""}
                    onClick={() => setMmbeFilter(mat)}
                  >
                    {mat === "all" ? "All Materials" : mat}
                  </button>
                ))}
              </div>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>SAP Table / Bucket</th>
                    <th>Material</th>
                    <th>Plant / SLoc</th>
                    <th>Batch / Special Owner</th>
                    <th className="align-right">Qty</th>
                    <th>GL / Valuation</th>
                    <th>Shelf-Life / QM Status</th>
                    <th>MRP Nettable</th>
                  </tr>
                </thead>
                <tbody>
                  {filteredMmbeRows.map((row) => (
                    <tr
                      key={row.id}
                      className={selectedId === row.id ? "selected" : undefined}
                      data-testid={`mmbe-row-${row.id}`}
                      onClick={() => inspectMmbeRow(row)}
                    >
                      <td>
                        <div style={{ display: "flex", alignItems: "center", gap: 6 }}>
                          <span className="badge badge-teal mono">{row.sapTable}</span>
                          <span style={{ fontWeight: 600 }}>{row.specialStockIndicator}</span>
                        </div>
                      </td>
                      <td className="mono" style={{ fontWeight: 700 }}>{row.material}</td>
                      <td className="mono">{row.plant} / {row.sloc}</td>
                      <td>
                        <div className="mono" style={{ fontWeight: 600 }}>{row.batchOrOwner}</div>
                        {row.zzHeatLot && (
                          <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                            ZZ_HEAT_LOT={row.zzHeatLot}
                          </div>
                        )}
                      </td>
                      <td className="align-right mono num" style={{ fontWeight: 700 }}>
                        {row.qty} {row.unit}
                      </td>
                      <td>
                        <div className="money" style={{ fontWeight: 700 }}>{row.valuation}</div>
                        <div className="mono" style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                          GL {row.glAccount}
                        </div>
                      </td>
                      <td>
                        {row.expired ? (
                          <span className="badge badge-red mono" data-testid={`batch-expired-${row.batchOrOwner}`}>
                            EXPIRED {row.expiryDate}
                          </span>
                        ) : row.expiryDate ? (
                          <span className="badge badge-green mono">VALID · {row.expiryDate}</span>
                        ) : row.qalsLot ? (
                          <span className="badge badge-orange mono">QALS {row.qalsLot}</span>
                        ) : (
                          <span className="badge badge-neutral">{row.bucketLabel}</span>
                        )}
                      </td>
                      <td>
                        {row.nettableForMrp ? (
                          <span className="badge badge-green">
                            <ShieldCheck size={11} />
                            <span>Included</span>
                          </span>
                        ) : (
                          <span className="badge badge-red">Excluded</span>
                        )}
                      </td>
                    </tr>
                  ))}
                </tbody>
              </table>
            </div>
          </div>
        </div>
      )}
    </>
  );
}
