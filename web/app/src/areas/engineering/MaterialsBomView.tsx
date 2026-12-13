import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Layers } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { DEMO_ENGINEERING_PARTS } from "../../data/demoWorkspace";
import { formatMoney, parseDecimal } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface BomExplosionLine {
  id: string;
  name: string;
  makeOrBuy: "Make" | "Buy";
  qtyPerAssembly: number;
  requiredQty: number;
  availableStock: number;
  shortageQty: number;
  unitCost: number;
  extendedCost: number;
  material: string;
}

export function MaterialsBomView() {
  const { activeTenant, inspect } = useAppState();
  const [buildQty, setBuildQty] = useState(15);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const lines = useMemo<BomExplosionLine[]>(() => {
    const qtyPer = [1, 1, 1, 2];
    return DEMO_ENGINEERING_PARTS.map((p, idx) => {
      const per = qtyPer[idx] ?? 1;
      const req = per * buildQty;
      const avail = Math.max(0, p.stockOnHand - p.stockReserved);
      const shortage = Math.max(0, req - avail);
      const unitCost = parseDecimal(p.unitCost);
      return {
        id: p.id,
        name: `${p.name} (Rev ${p.revision})`,
        makeOrBuy: p.category === "Purchased" ? "Buy" : "Make",
        qtyPerAssembly: per,
        requiredQty: req,
        availableStock: avail,
        shortageQty: shortage,
        unitCost,
        extendedCost: unitCost * req,
        material: p.material,
      };
    });
  }, [buildQty]);

  const totalCost = lines.reduce((sum, l) => sum + l.extendedCost, 0);
  const shortageLines = lines.filter((l) => l.shortageQty > 0);
  const limitingCoverage = Math.min(...lines.map((l) => Math.floor(l.availableStock / l.qtyPerAssembly)));

  const columns = useMemo<ColumnDef<BomExplosionLine, unknown>[]>(
    () => [
      {
        accessorKey: "id",
        header: "Component",
        cell: ({ row }) => <span className="mono" style={{ fontWeight: 650 }}>{row.original.id}</span>,
      },
      { accessorKey: "name", header: "Description" },
      {
        accessorKey: "makeOrBuy",
        header: "Source",
        cell: ({ row }) => (
          <span className={`badge ${row.original.makeOrBuy === "Make" ? "badge-teal" : "badge-blue"}`}>
            {row.original.makeOrBuy}
          </span>
        ),
      },
      { accessorKey: "qtyPerAssembly", header: "Qty/Asm", meta: { align: "right" } },
      { accessorKey: "requiredQty", header: "Need", meta: { align: "right" } },
      { accessorKey: "availableStock", header: "Free Stock", meta: { align: "right" } },
      {
        accessorKey: "shortageQty",
        header: "Shortage",
        meta: { align: "right" },
        cell: ({ row }) =>
          row.original.shortageQty > 0 ? (
            <span className="badge badge-red num">-{row.original.shortageQty}</span>
          ) : (
            <span className="badge badge-green">Covered</span>
          ),
      },
      {
        accessorKey: "extendedCost",
        header: "Ext Cost",
        meta: { align: "right" },
        cell: ({ row }) => <span className="money">{formatMoney(row.original.extendedCost)}</span>,
      },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Materials & Bill of Materials</h1>
          <p className="view-subtitle">
            Assembly BOM explosion for <span className="mono">ASM-PUMP-400 Rev C</span> with make/buy rollup and live stock coverage.
          </p>
        </div>
        <div className="view-actions">
          <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)" }}>
            <span>Build Qty:</span>
            <input
              type="number"
              min={1}
              max={500}
              className="input mono num"
              style={{ width: 84 }}
              value={buildQty}
              onChange={(e) => setBuildQty(Math.max(1, Number(e.target.value) || 1))}
            />
          </label>
        </div>
      </div>

      <div className="kpi-grid">
        <div className="kpi-card">
          <span className="kpi-label">Total Material Rollup</span>
          <span className="kpi-value">{formatMoney(totalCost)}</span>
          <span className="kpi-sub">{formatMoney(totalCost / buildQty)} / unit</span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Stock Covers Builds</span>
          <span className="kpi-value">{limitingCoverage} asm</span>
          <span className="kpi-sub">Limited by PRT-CVR-402</span>
        </div>
        <div className="kpi-card">
          <span className="kpi-label">Shortage Lines</span>
          <span className="kpi-value" style={{ color: shortageLines.length > 0 ? "var(--status-red)" : "var(--status-green)" }}>
            {shortageLines.length} / {lines.length}
          </span>
          <span className="kpi-sub">Ready for MRP planned orders</span>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Layers size={14} />
            <span>Exploded BOM · Build {buildQty} Units</span>
          </h2>
        </div>
        <DataTable
          data={lines}
          columns={columns}
          getRowId={(r) => r.id}
          selectedId={selectedId}
          onSelectRow={(line) => {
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
                    { label: "Qty / Assembly", value: String(line.qtyPerAssembly), mono: true },
                    { label: "Total Required", value: String(line.requiredQty), mono: true },
                    { label: "Free Stock", value: String(line.availableStock), mono: true },
                    { label: "Net Shortage", value: String(line.shortageQty), mono: true, tone: line.shortageQty > 0 ? "red" : "green" },
                    { label: "Unit Cost", value: formatMoney(line.unitCost), mono: true },
                    { label: "Extended Cost", value: formatMoney(line.extendedCost), mono: true },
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
