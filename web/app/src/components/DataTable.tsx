import React, { useMemo, useState } from "react";
import {
  flexRender,
  getCoreRowModel,
  getFilteredRowModel,
  getSortedRowModel,
  useReactTable,
  type ColumnDef,
  type SortingState,
} from "@tanstack/react-table";
import { ArrowDown, ArrowUp, ArrowUpDown, Search } from "lucide-react";

interface DataTableProps<T extends object> {
  data: T[];
  columns: ColumnDef<T, unknown>[];
  getRowId: (row: T) => string;
  selectedId?: string | null;
  onSelectRow?: (row: T) => void;
  searchPlaceholder?: string;
  initialSearch?: string;
  toolbarRight?: React.ReactNode;
  emptyMessage?: string;
  compactHeader?: boolean;
}

export function DataTable<T extends object>({
  data,
  columns,
  getRowId,
  selectedId,
  onSelectRow,
  searchPlaceholder,
  initialSearch = "",
  toolbarRight,
  emptyMessage = "No matching records.",
  compactHeader = false,
}: DataTableProps<T>) {
  const [sorting, setSorting] = useState<SortingState>([]);
  const [globalFilter, setGlobalFilter] = useState(initialSearch);

  const memoColumns = useMemo(() => columns, [columns]);

  const table = useReactTable({
    data,
    columns: memoColumns,
    state: { sorting, globalFilter },
    onSortingChange: setSorting,
    onGlobalFilterChange: setGlobalFilter,
    getCoreRowModel: getCoreRowModel(),
    getSortedRowModel: getSortedRowModel(),
    getFilteredRowModel: getFilteredRowModel(),
    getRowId: (row) => getRowId(row),
  });

  const rows = table.getRowModel().rows;

  return (
    <div>
      {(searchPlaceholder || toolbarRight) && (
        <div
          style={{
            display: "flex",
            alignItems: "center",
            justifyContent: "space-between",
            flexWrap: "wrap",
            gap: "8px",
            padding: compactHeader ? "8px 10px" : "10px 14px",
            borderBottom: "1px solid var(--border-hairline)",
            background: "var(--bg-panel)",
          }}
        >
          {searchPlaceholder ? (
            <div style={{ position: "relative", minWidth: 210, flex: "0 1 300px" }}>
              <Search
                size={13}
                style={{
                  position: "absolute",
                  left: 9,
                  top: "50%",
                  transform: "translateY(-50%)",
                  color: "var(--text-muted)",
                  pointerEvents: "none",
                }}
              />
              <input
                type="search"
                className="input"
                value={globalFilter}
                onChange={(e) => setGlobalFilter(e.target.value)}
                placeholder={searchPlaceholder}
                style={{ paddingLeft: 28 }}
                aria-label={searchPlaceholder}
              />
            </div>
          ) : (
            <div />
          )}
          <div style={{ display: "flex", alignItems: "center", gap: 6 }}>{toolbarRight}</div>
        </div>
      )}

      <div className="table-wrap">
        <table className="data-table stack-on-phone">
          <thead>
            {table.getHeaderGroups().map((headerGroup) => (
              <tr key={headerGroup.id}>
                {headerGroup.headers.map((header) => {
                  const canSort = header.column.getCanSort();
                  const sorted = header.column.getIsSorted();
                  const meta = header.column.columnDef.meta as { align?: "right" | "left" } | undefined;
                  return (
                    <th
                      key={header.id}
                      onClick={canSort ? header.column.getToggleSortingHandler() : undefined}
                      className={[
                        canSort ? "sortable" : "",
                        meta?.align === "right" ? "align-right" : "",
                      ]
                        .filter(Boolean)
                        .join(" ")}
                    >
                      <span
                        style={{
                          display: "inline-flex",
                          alignItems: "center",
                          gap: 4,
                          justifyContent: meta?.align === "right" ? "flex-end" : "flex-start",
                        }}
                      >
                        {header.isPlaceholder
                          ? null
                          : flexRender(header.column.columnDef.header, header.getContext())}
                        {canSort &&
                          (sorted === "asc" ? (
                            <ArrowUp size={11} />
                          ) : sorted === "desc" ? (
                            <ArrowDown size={11} />
                          ) : (
                            <ArrowUpDown size={10} style={{ opacity: 0.4 }} />
                          ))}
                      </span>
                    </th>
                  );
                })}
              </tr>
            ))}
          </thead>
          <tbody>
            {rows.length === 0 ? (
              <tr>
                <td
                  colSpan={columns.length}
                  style={{
                    textAlign: "center",
                    padding: "24px 12px",
                    color: "var(--text-muted)",
                    cursor: "default",
                  }}
                >
                  {emptyMessage}
                </td>
              </tr>
            ) : (
              rows.map((row) => {
                const isSelected = selectedId != null && row.id === selectedId;
                return (
                  <tr
                    key={row.id}
                    className={isSelected ? "selected" : undefined}
                    onClick={() => onSelectRow?.(row.original)}
                  >
                    {row.getVisibleCells().map((cell) => {
                      const meta = cell.column.columnDef.meta as { align?: "right" | "left" } | undefined;
                      const header = cell.column.columnDef.header;
                      const isActions = cell.column.id === "actions";
                      const className = [meta?.align === "right" ? "align-right num" : "", isActions ? "row-actions" : ""]
                        .filter(Boolean)
                        .join(" ");
                      return (
                        <td
                          key={cell.id}
                          data-column={cell.column.id}
                          className={className || undefined}
                          data-label={!isActions && typeof header === "string" && header ? header : undefined}
                        >
                          {flexRender(cell.column.columnDef.cell, cell.getContext())}
                        </td>
                      );
                    })}
                  </tr>
                );
              })
            )}
          </tbody>
        </table>
      </div>
    </div>
  );
}
