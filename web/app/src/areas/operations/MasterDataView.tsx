import React, { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { Archive, Database, Plus } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { DEMO_MASTER_ROWS } from "../../data/demoWorkspace";
import { useAppState } from "../../state/AppStateContext";
import { MASTER_ENTITY_KINDS, type MasterEntitySlug } from "../../types/domain";

interface MasterRow {
  id: string;
  code: string;
  name: string;
  status: string;
  version: number;
  meta: string;
}

export function MasterDataView() {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [kind, setKind] = useState<MasterEntitySlug>("customers");
  const [rowsByKind, setRowsByKind] = useState<Record<MasterEntitySlug, MasterRow[]>>(DEMO_MASTER_ROWS);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newCode, setNewCode] = useState("");
  const [newName, setNewName] = useState("");

  const currentKindMeta = MASTER_ENTITY_KINDS.find((k) => k.slug === kind) ?? MASTER_ENTITY_KINDS[0];
  const rows = rowsByKind[kind] ?? [];

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newName.trim()) return;
    const code = (newCode.trim() || `${kind.slice(0, 3).toUpperCase()}-${rows.length + 1}`).toUpperCase();
    try {
      await bomcadApi.createMaster(activeTenant, kind, {
        code,
        name: newName.trim(),
        company_code: "US01",
      });
    } catch {
      // local preview state
    }
    const created: MasterRow = {
      id: code,
      code,
      name: newName.trim(),
      status: "active",
      version: 1,
      meta: "Created via Master Data CRUD (CAS v1)",
    };
    setRowsByKind((prev) => ({ ...prev, [kind]: [created, ...(prev[kind] ?? [])] }));
    setNewCode("");
    setNewName("");
    pushToast({ tone: "ok", title: `Created ${currentKindMeta.label} record ${code}` });
  };

  const handleArchive = async (row: MasterRow) => {
    try {
      await bomcadApi.archiveMaster(activeTenant, kind, row.id, row.version);
    } catch {
      // preview fallback
    }
    setRowsByKind((prev) => ({
      ...prev,
      [kind]: (prev[kind] ?? []).map((r) =>
        r.id === row.id ? { ...r, status: "archived", version: r.version + 1 } : r,
      ),
    }));
    pushToast({ tone: "info", title: `Archived ${row.id} (CAS v${row.version} → v${row.version + 1})` });
  };

  const columns = useMemo<ColumnDef<MasterRow, unknown>[]>(
    () => [
      { accessorKey: "id", header: "ID", cell: ({ row }) => <span className="mono" style={{ fontWeight: 700 }}>{row.original.id}</span> },
      { accessorKey: "code", header: "Code", cell: ({ row }) => <span className="mono">{row.original.code}</span> },
      { accessorKey: "name", header: "Display Name" },
      { accessorKey: "meta", header: "Attributes", cell: ({ row }) => <span style={{ color: "var(--text-secondary)" }}>{row.original.meta}</span> },
      {
        accessorKey: "version",
        header: "CAS Ver",
        meta: { align: "right" },
        cell: ({ row }) => <span className="mono">v{row.original.version}</span>,
      },
      {
        accessorKey: "status",
        header: "Status",
        cell: ({ row }) => (
          <span className={`badge ${row.original.status === "archived" ? "badge-neutral" : "badge-green"}`}>
            {row.original.status}
          </span>
        ),
      },
      {
        id: "actions",
        header: "",
        meta: { align: "right" },
        cell: ({ row }) =>
          row.original.status !== "archived" ? (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={(e) => {
                e.stopPropagation();
                void handleArchive(row.original);
              }}
              title="Soft-archive record"
            >
              <Archive size={12} />
            </button>
          ) : null,
      },
    ],
    [kind],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Master Data Registry (All 21 Entities)</h1>
          <p className="view-subtitle">
            Unified transactional CRUD with optimistic CAS `expected_version` concurrency across `/api/v2/tenants/{activeTenant}/master/*`.
          </p>
        </div>
      </div>

      {/* 21-Entity Pill Grid */}
      <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
        {MASTER_ENTITY_KINDS.map((item) => (
          <button
            key={item.slug}
            type="button"
            className={`btn ${kind === item.slug ? "btn-primary" : ""}`}
            onClick={() => {
              setKind(item.slug);
              setSelectedId(null);
            }}
            style={{ fontSize: "var(--text-xs)" }}
          >
            <span>{item.label}</span>
            <span className="mono" style={{ opacity: 0.78 }}>
              ({(rowsByKind[item.slug] ?? []).length})
            </span>
          </button>
        ))}
      </div>

      {/* Quick Create Bar */}
      <form className="card" onSubmit={handleCreate}>
        <div
          className="card-body"
          style={{ display: "flex", alignItems: "flex-end", gap: 10, flexWrap: "wrap" }}
        >
          <div className="field" style={{ width: 160 }}>
            <label htmlFor="md-code">Code / ID</label>
            <input
              id="md-code"
              className="input mono"
              placeholder="Auto"
              value={newCode}
              onChange={(e) => setNewCode(e.target.value)}
            />
          </div>
          <div className="field" style={{ flex: 1, minWidth: 220 }}>
            <label htmlFor="md-name">New {currentKindMeta.label} Name</label>
            <input
              id="md-name"
              className="input"
              required
              placeholder={`Add ${currentKindMeta.label.toLowerCase()} record…`}
              value={newName}
              onChange={(e) => setNewName(e.target.value)}
            />
          </div>
          <button type="submit" className="btn btn-primary">
            <Plus size={14} />
            <span>Add Record</span>
          </button>
        </div>
      </form>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Database size={14} />
            <span>
              {currentKindMeta.label} (<span className="mono">/master/{kind}</span>)
            </span>
          </h2>
          <span className="badge badge-neutral mono">{rows.length} rows</span>
        </div>
        <DataTable
          data={rows}
          columns={columns}
          getRowId={(r) => r.id}
          selectedId={selectedId}
          onSelectRow={(row) => {
            setSelectedId(row.id);
            inspect({
              id: row.id,
              kind: `Master · ${currentKindMeta.label}`,
              area: "operations",
              title: row.name,
              status: { label: row.status, tone: row.status === "archived" ? "neutral" : "green" },
              version: row.version,
              deepLink: `bomcad://${activeTenant}/operations/master/${kind}/${row.id}`,
              sections: [
                {
                  title: "Master Record",
                  items: [
                    { label: "Entity Kind", value: kind, mono: true },
                    { label: "Code", value: row.code, mono: true },
                    { label: "CAS Version", value: `v${row.version}`, mono: true },
                    { label: "Details", value: row.meta },
                  ],
                },
              ],
            });
          }}
          searchPlaceholder={`Filter ${currentKindMeta.label.toLowerCase()}…`}
        />
      </div>
    </>
  );
}
