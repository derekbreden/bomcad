import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Boxes, Scissors } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import {
  DEMO_REMNANTS,
  DEMO_STOCK_POSITIONS,
  type DemoBarRemnant,
  type DemoStockPosition,
} from "../../data/demoWorkspace";
import { formatMoney, parseDecimal } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function InventoryRemnantsView() {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [remnants, setRemnants] = useState<DemoBarRemnant[]>(DEMO_REMNANTS);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [cutLengthIn, setCutLengthIn] = useState("6.250000");

  const handleCutRemnant = async (rem: DemoBarRemnant) => {
    const cut = parseDecimal(cutLengthIn);
    const current = parseDecimal(rem.remainingIn);
    if (cut <= 0 || cut >= current) {
      pushToast({ tone: "error", title: "Cut length must be less than remaining bar length" });
      return;
    }
    try {
      await bomcadApi.cutRemnant(activeTenant, {
        remnant_id: rem.id,
        cut_length: cut.toFixed(6),
        kerf: "0.125000",
      });
    } catch {
      // local preview update
    }
    const nextLen = Math.max(0, current - cut - 0.125).toFixed(6);
    setRemnants((prev) =>
      prev.map((r) => (r.id === rem.id ? { ...r, remainingIn: nextLen } : r)),
    );
    pushToast({
      tone: "ok",
      title: `Cut ${cut.toFixed(3)} in (+0.125 in kerf) from ${rem.id}`,
      detail: `Remaining drop: ${nextLen} in (Heat ${rem.heatLot}).`,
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
    [cutLengthIn],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Inventory Buckets & 6-dp Bar Remnants</h1>
          <p className="view-subtitle">
            Strict isolation across Unrestricted, Project Q-Stock, and Subcontractor buckets plus heat-tracked bar drops.
          </p>
        </div>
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
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Boxes size={14} />
            <span>Stock Ledger Positions</span>
          </h2>
          <span className="badge badge-teal">FIFO / Moving Average</span>
        </div>
        <DataTable
          data={DEMO_STOCK_POSITIONS}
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
  );
}
