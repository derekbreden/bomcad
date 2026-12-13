import React, { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import type { ColumnDef } from "@tanstack/react-table";
import { Archive, Database, Pencil, Plus } from "lucide-react";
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
  rawData?: Record<string, unknown>;
}

function normalizeLiveMasterItems(
  items: Array<{ id: string; version: number; archived: boolean; data: Record<string, unknown> }>,
): MasterRow[] {
  return items.map((item) => {
    const d = item.data ?? {};
    const code = String(
      d.code ?? d.sku ?? d.company_code ?? d.plant_id ?? d.work_center_id ?? item.id,
    );
    const name = String(
      d.name ?? d.legal_name ?? d.description ?? d.title ?? d.lender_name ?? item.id,
    );
    const metaParts: string[] = [];
    if (d.company_code) metaParts.push(`Co ${String(d.company_code)}`);
    if (d.plant_id) metaParts.push(`Plant ${String(d.plant_id)}`);
    if (d.kind) metaParts.push(String(d.kind));
    if (d.base_currency) metaParts.push(String(d.base_currency));
    return {
      id: item.id,
      code,
      name,
      status: item.archived ? "archived" : String(d.status ?? "active"),
      version: Number(item.version ?? 1),
      meta: metaParts.join(" · ") || "Live SQLite WAL MasterStore",
      rawData: d,
    };
  });
}

export function MasterDataView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();
  const [kind, setKind] = useState<MasterEntitySlug>("customers");
  const [previewRowsByKind, setPreviewRowsByKind] =
    useState<Record<MasterEntitySlug, MasterRow[]>>(DEMO_MASTER_ROWS);
  const [selectedId, setSelectedId] = useState<string | null>(null);
  const [newCode, setNewCode] = useState("");
  const [newName, setNewName] = useState("");
  const [editingRow, setEditingRow] = useState<MasterRow | null>(null);
  const [editName, setEditName] = useState("");

  const masterQuery = useQuery({
    queryKey: ["master", activeTenant, kind],
    queryFn: () => bomcadApi.listMaster(activeTenant, kind, { include_archived: true }),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const currentKindMeta = MASTER_ENTITY_KINDS.find((k) => k.slug === kind) ?? MASTER_ENTITY_KINDS[0];

  const rows = useMemo<MasterRow[]>(() => {
    if (isLiveServerConnected) {
      if (masterQuery.data?.items) {
        return normalizeLiveMasterItems(masterQuery.data.items);
      }
      return [];
    }
    return previewRowsByKind[kind] ?? [];
  }, [isLiveServerConnected, masterQuery.data, previewRowsByKind, kind]);

  const handleCreate = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!newName.trim()) return;
    const code = (newCode.trim() || `${kind.slice(0, 3).toUpperCase()}-${rows.length + 1}`).toUpperCase();

    if (isLiveServerConnected) {
      try {
        await bomcadApi.createMaster(activeTenant, kind, {
          id: code,
          code,
          name: newName.trim(),
          company_code: "US01",
        });
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        setNewCode("");
        setNewName("");
        pushToast({ tone: "ok", title: `Created ${currentKindMeta.label} record ${code}` });
      } catch (err) {
        reportApiError(`Create ${currentKindMeta.label}`, err);
      }
      return;
    }

    const created: MasterRow = {
      id: code,
      code,
      name: newName.trim(),
      status: "active",
      version: 1,
      meta: "Created via Master Data CRUD (CAS v1)",
    };
    setPreviewRowsByKind((prev) => ({ ...prev, [kind]: [created, ...(prev[kind] ?? [])] }));
    setNewCode("");
    setNewName("");
    pushToast({ tone: "ok", title: `Created ${currentKindMeta.label} record ${code}` });
  };

  const handleSaveEdit = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!editingRow || !editName.trim()) return;

    if (isLiveServerConnected) {
      try {
        await bomcadApi.updateMaster(activeTenant, kind, editingRow.id, editingRow.version, {
          ...(editingRow.rawData ?? {}),
          code: editingRow.code,
          name: editName.trim(),
        });
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({
          tone: "ok",
          title: `Updated ${editingRow.id} (CAS v${editingRow.version} → v${editingRow.version + 1})`,
        });
        setEditingRow(null);
      } catch (err) {
        reportApiError(`Update ${editingRow.id}`, err);
      }
      return;
    }

    setPreviewRowsByKind((prev) => ({
      ...prev,
      [kind]: (prev[kind] ?? []).map((r) =>
        r.id === editingRow.id
          ? { ...r, name: editName.trim(), version: r.version + 1 }
          : r,
      ),
    }));
    pushToast({
      tone: "ok",
      title: `Updated ${editingRow.id} (CAS v${editingRow.version} → v${editingRow.version + 1})`,
    });
    setEditingRow(null);
  };

  const handleArchive = async (row: MasterRow) => {
    if (isLiveServerConnected) {
      try {
        await bomcadApi.archiveMaster(activeTenant, kind, row.id, row.version);
        await queryClient.invalidateQueries({ queryKey: ["master", activeTenant, kind] });
        pushToast({ tone: "info", title: `Archived ${row.id} (CAS v${row.version} → v${row.version + 1})` });
      } catch (err) {
        reportApiError(`Archive ${row.id}`, err);
      }
      return;
    }

    setPreviewRowsByKind((prev) => ({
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
            <div style={{ display: "inline-flex", gap: 4 }} onClick={(e) => e.stopPropagation()}>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => {
                  setEditingRow(row.original);
                  setEditName(row.original.name);
                }}
                title="Edit record (CAS PUT)"
              >
                <Pencil size={12} />
              </button>
              <button
                type="button"
                className="btn btn-ghost"
                onClick={() => void handleArchive(row.original)}
                title="Soft-archive record"
              >
                <Archive size={12} />
              </button>
            </div>
          ) : null,
      },
    ],
    [kind, isLiveServerConnected, activeTenant],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Master Data Registry (All 21 Entities)</h1>
          <p className="view-subtitle">
            Unified transactional CRUD with optimistic CAS concurrency across all 21 master data entities.
          </p>
        </div>
      </div>

      {/* 21-Entity Pill Grid */}
      <div style={{ display: "flex", flexWrap: "wrap", gap: 5 }}>
        {MASTER_ENTITY_KINDS.map((item) => {
          const count =
            isLiveServerConnected && kind === item.slug
              ? rows.length
              : isLiveServerConnected
                ? null
                : (previewRowsByKind[item.slug] ?? []).length;
          return (
            <button
              key={item.slug}
              type="button"
              className={`btn ${kind === item.slug ? "btn-primary" : ""}`}
              onClick={() => {
                setKind(item.slug);
                setSelectedId(null);
                setEditingRow(null);
              }}
              style={{ fontSize: "var(--text-xs)" }}
            >
              <span>{item.label}</span>
              {count !== null && (
                <span className="mono" style={{ opacity: 0.78 }}>
                  ({count})
                </span>
              )}
            </button>
          );
        })}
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

      {/* Inline CAS PUT Edit Bar */}
      {editingRow && (
        <form className="card" onSubmit={handleSaveEdit}>
          <div
            className="card-body"
            style={{ display: "flex", alignItems: "flex-end", gap: 10, flexWrap: "wrap" }}
          >
            <div className="field" style={{ flex: 1, minWidth: 220 }}>
              <label htmlFor="md-edit-name">
                Edit <span className="mono">{editingRow.id}</span> (CAS v{editingRow.version})
              </label>
              <input
                id="md-edit-name"
                className="input"
                required
                value={editName}
                onChange={(e) => setEditName(e.target.value)}
              />
            </div>
            <button type="submit" className="btn btn-primary">Save Update (PUT)</button>
            <button type="button" className="btn" onClick={() => setEditingRow(null)}>Cancel</button>
          </div>
        </form>
      )}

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
