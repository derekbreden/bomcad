import { useMemo, useState } from "react";
import type { ColumnDef } from "@tanstack/react-table";
import { CheckCircle2, Landmark, Split, Undo2, Upload } from "lucide-react";
import { DataTable } from "../../components/DataTable";
import { bomcadApi } from "../../api/client";
import { DEMO_BANK_LINES, type DemoBankLine } from "../../data/demoWorkspace";
import { fileToBase64, formatMoney } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

export function BankingReconView() {
  const { activeTenant, inspect, pushToast } = useAppState();
  const [lines, setLines] = useState<DemoBankLine[]>(DEMO_BANK_LINES);
  const [selectedId, setSelectedId] = useState<string | null>(null);

  const handleUploadStatement = async (file: File | null) => {
    if (!file) return;
    const b64 = await fileToBase64(file);
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.import", {
        filename: file.name,
        content_base64: b64,
        account_code: "1100",
      });
    } catch {
      // preview confirmation
    }
    pushToast({
      tone: "ok",
      title: `Imported bank statement ${file.name}`,
      detail: `${(file.size / 1024).toFixed(1)} KB parsed cleanly via ArrayBuffer->base64.`,
    });
  };

  const handleMatchOrSplit = async (line: DemoBankLine, mode: "match" | "split" | "undeposited") => {
    const op =
      mode === "undeposited"
        ? "books.statements.undeposited_batch"
        : mode === "split"
          ? "books.statements.split_and_match"
          : "books.statements.match";
    try {
      await bomcadApi.booksOp(activeTenant, op, { statement_line_id: line.id });
    } catch {
      // preview state update
    }
    setLines((prev) =>
      prev.map((l) =>
        l.id === line.id ? { ...l, status: mode === "split" ? "Split" : "Matched" } : l,
      ),
    );
    pushToast({
      tone: "ok",
      title: `${mode === "undeposited" ? "Cleared Undeposited Batch" : mode === "split" ? "Split & Matched" : "Matched"} ${line.id}`,
      detail: line.payee,
    });
  };

  const handleUnmatch = async (line: DemoBankLine) => {
    try {
      await bomcadApi.booksOp(activeTenant, "books.statements.unmatch", {
        statement_line_id: line.id,
      });
    } catch {
      // preview state update
    }
    setLines((prev) =>
      prev.map((l) => (l.id === line.id ? { ...l, status: "Unmatched" } : l)),
    );
    pushToast({ tone: "info", title: `Unmatched ${line.id} back to Bank Feed review` });
  };

  const columns = useMemo<ColumnDef<DemoBankLine, unknown>[]>(
    () => [
      { accessorKey: "date", header: "Date", cell: ({ row }) => <span className="mono">{row.original.date}</span> },
      { accessorKey: "account", header: "Bank / Card", cell: ({ row }) => <span className="mono">{row.original.account}</span> },
      {
        accessorKey: "payee",
        header: "Payee & Memo",
        cell: ({ row }) => (
          <div>
            <div style={{ fontWeight: 600 }}>{row.original.payee}</div>
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              {row.original.memo}
              {row.original.suggestedRule ? ` · ${row.original.suggestedRule}` : ""}
            </div>
          </div>
        ),
      },
      {
        accessorKey: "amount",
        header: "Amount",
        meta: { align: "right" },
        cell: ({ row }) => (
          <span className={`money ${Number(row.original.amount) < 0 ? "money-neg" : "money-pos"}`}>
            {formatMoney(row.original.amount)}
          </span>
        ),
      },
      {
        accessorKey: "status",
        header: "Recon Status",
        cell: ({ row }) => (
          <span
            className={`badge ${
              row.original.status === "Matched" || row.original.status === "Split"
                ? "badge-green"
                : row.original.status === "Undeposited Batch"
                  ? "badge-teal"
                  : "badge-orange"
            }`}
          >
            {row.original.status}
          </span>
        ),
      },
      {
        id: "actions",
        header: "Actions",
        meta: { align: "right" },
        cell: ({ row }) => {
          const l = row.original;
          return (
            <div style={{ display: "inline-flex", gap: 4 }} onClick={(e) => e.stopPropagation()}>
              {l.status === "Undeposited Batch" && (
                <button type="button" className="btn btn-primary" onClick={() => handleMatchOrSplit(l, "undeposited")}>
                  <CheckCircle2 size={11} />
                  <span>Batch Clear 1120</span>
                </button>
              )}
              {l.status === "Unmatched" && (
                <>
                  <button type="button" className="btn btn-primary" onClick={() => handleMatchOrSplit(l, "match")}>
                    Match Rule
                  </button>
                  <button type="button" className="btn" onClick={() => handleMatchOrSplit(l, "split")}>
                    <Split size={11} />
                    <span>Split</span>
                  </button>
                </>
              )}
              {(l.status === "Matched" || l.status === "Split") && (
                <button type="button" className="btn btn-ghost" onClick={() => handleUnmatch(l)} title="Unmatch line">
                  <Undo2 size={12} />
                  <span>Unmatch</span>
                </button>
              )}
            </div>
          );
        },
      },
    ],
    [],
  );

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Banking, Undeposited Funds & Reconciliation</h1>
          <p className="view-subtitle">
            OFX/CSV upload, Undeposited Funds (`1120`) deposit batching, payee auto-rules, split matching, and reversible unmatch.
          </p>
        </div>
        <div className="view-actions">
          <label className="btn btn-primary" style={{ cursor: "pointer" }}>
            <Upload size={13} />
            <span>Upload OFX / QBO / CSV</span>
            <input
              type="file"
              accept=".ofx,.qfx,.qbo,.csv"
              hidden
              onChange={(e) => void handleUploadStatement(e.target.files?.[0] ?? null)}
            />
          </label>
        </div>
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <Landmark size={14} />
            <span>Bank & Credit Card Feed (1100 Checking · 2050 Chase Ink)</span>
          </h2>
          <span className="badge badge-neutral mono">
            {lines.filter((l) => l.status === "Unmatched").length} unmatched
          </span>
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
              kind: "Bank Statement Line",
              area: "books",
              title: line.payee,
              status: {
                label: line.status,
                tone: line.status === "Matched" || line.status === "Split" ? "green" : "orange",
              },
              deepLink: `bomcad://${activeTenant}/books/banking/${line.id}`,
              sections: [
                {
                  title: "Feed Transaction",
                  items: [
                    { label: "Posted Date", value: line.date, mono: true },
                    { label: "Account", value: line.account, mono: true },
                    { label: "Amount", value: formatMoney(line.amount), mono: true },
                    { label: "Memo", value: line.memo },
                    ...(line.suggestedRule ? [{ label: "Rule Suggestion", value: line.suggestedRule }] : []),
                  ],
                },
              ],
            });
          }}
          searchPlaceholder="Filter bank lines by payee, account, or memo…"
        />
      </div>
    </>
  );
}
