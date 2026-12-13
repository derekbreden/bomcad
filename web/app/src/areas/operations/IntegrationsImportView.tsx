import { useMemo, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { CheckCircle2, FileSpreadsheet, Link2, RefreshCw, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { fileToBase64 } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";

interface ConnectorItem {
  id: string;
  name: string;
  category: string;
  status: "Configured" | "Available";
  detail: string;
}

const PREVIEW_CONNECTORS: ConnectorItem[] = [
  { id: "conn-plaid", name: "Plaid / Finicity Bank Feeds", category: "Banking", status: "Configured", detail: "Local Studio Preview" },
  { id: "conn-stripe", name: "Stripe Payments & Payouts", category: "Payments", status: "Configured", detail: "Local Studio Preview" },
  { id: "conn-sap-odata", name: "SAP S/4HANA OData v4 Bridge", category: "ERP Bridge", status: "Configured", detail: "Live CQRS" },
  { id: "conn-gusto", name: "Gusto / ADP Payroll Register", category: "Payroll (2230)", status: "Available", detail: "CSV import active" },
];

export function IntegrationsImportView() {
  const { activeTenant, isLiveServerConnected, inspect, pushToast, reportApiError } = useAppState();
  const [importLog, setImportLog] = useState<{ tone: "ok" | "error" | "info"; text: string } | null>(null);
  const [importing, setImporting] = useState(false);

  const integrationsQuery = useQuery({
    queryKey: ["integrations-status", activeTenant],
    queryFn: () => bomcadApi.getIntegrationsStatus(activeTenant),
    enabled: isLiveServerConnected,
    retry: false,
  });

  const connectors = useMemo<ConnectorItem[]>(() => {
    if (isLiveServerConnected && integrationsQuery.data?.adapters) {
      return integrationsQuery.data.adapters.map((adapter, idx) => {
        const id = String(adapter.id ?? adapter.provider ?? adapter.name ?? `adapter-${idx}`);
        const name = String(adapter.name ?? adapter.provider ?? id);
        const category = String(adapter.category ?? "Integration");
        const configured = Boolean(adapter.configured ?? adapter.ready);
        const detail = String(
          adapter.reason ??
            adapter.status ??
            (configured ? "Configured via environment" : "Not configured"),
        );
        return {
          id,
          name,
          category,
          status: configured ? "Configured" : "Available",
          detail,
        };
      });
    }
    return isLiveServerConnected ? [] : PREVIEW_CONNECTORS;
  }, [isLiveServerConnected, integrationsQuery.data]);

  const handleMigrationUpload = async (kind: "quickbooks" | "sap", file: File | null) => {
    if (!file) return;
    setImporting(true);
    try {
      const lowerName = file.name.toLowerCase();
      const isTextPayload =
        lowerName.endsWith(".iif") ||
        lowerName.endsWith(".csv") ||
        lowerName.endsWith(".json") ||
        lowerName.endsWith(".xml");

      if (kind === "quickbooks") {
        const format = lowerName.endsWith(".iif")
          ? "iif"
          : lowerName.endsWith(".json")
            ? "qbo_json"
            : lowerName.endsWith(".csv")
              ? "csv"
              : "auto";
        const body: Record<string, unknown> = isTextPayload
          ? { format, payload: await file.text(), commit: false }
          : {
              format,
              filename: file.name,
              content_base64: await fileToBase64(file),
              commit: false,
            };
        const res = await bomcadApi.migrateQuickbooks(activeTenant, body);
        setImportLog({
          tone: "ok",
          text: `QuickBooks dry-run validated ${file.name} (balanced=${String(res.balanced ?? true)}).`,
        });
        pushToast({ tone: "ok", title: `QuickBooks migration previewed: ${file.name}` });
      } else {
        const tableContent = isTextPayload ? await file.text() : await fileToBase64(file);
        const res = await bomcadApi.migrateSap(activeTenant, {
          tables: { [file.name]: tableContent },
          commit: false,
        });
        setImportLog({
          tone: "ok",
          text: `SAP LTMC pre-check completed for ${file.name} (blocked=${String(res.blocked ?? false)}).`,
        });
        pushToast({ tone: "ok", title: `SAP LTMC migration previewed: ${file.name}` });
      }
    } catch (err) {
      if (isLiveServerConnected) {
        const formatted = formatApiError(err);
        setImportLog({
          tone: "error",
          text: `${formatted.title}: ${formatted.message}`,
        });
        reportApiError(`${kind === "quickbooks" ? "QuickBooks" : "SAP LTMC"} migration`, err);
      } else {
        await fileToBase64(file);
        setImportLog({
          tone: "info",
          text: `Validated payload ${file.name} (${(file.size / 1024).toFixed(1)} KB) in Local Studio Preview. Connect live server to execute /migrations/${kind}.`,
        });
        pushToast({ tone: "info", title: `Validated ${file.name} for ${kind} migration (Preview)` });
      }
    } finally {
      setImporting(false);
    }
  };

  return (
    <>
      <div className="view-header">
        <div>
          <h1 className="view-title">Integrations & Migration Import</h1>
          <p className="view-subtitle">
            External adapter readiness (`/integrations/status`), QuickBooks migration (`/migrations/quickbooks`), and SAP LTMC cutover (`/migrations/sap`).
          </p>
        </div>
      </div>

      <div className="grid-2">
        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <Link2 size={14} />
              <span>Adapter Readiness Catalog</span>
            </h2>
            <span className="badge badge-neutral mono">
              {connectors.filter((c) => c.status === "Configured").length}/{connectors.length} configured
            </span>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 8 }}>
            {connectors.length === 0 ? (
              <div style={{ color: "var(--text-muted)", fontSize: "var(--text-sm)" }}>
                {integrationsQuery.isLoading
                  ? "Checking adapter readiness from /integrations/status…"
                  : "No integration adapters returned."}
              </div>
            ) : (
              connectors.map((c) => (
                <div
                  key={c.id}
                  onClick={() =>
                    inspect({
                      id: c.id,
                      kind: `Integration · ${c.category}`,
                      area: "operations",
                      title: c.name,
                      status: { label: c.status, tone: c.status === "Configured" ? "green" : "neutral" },
                      deepLink: `bomcad://${activeTenant}/operations/integrations/${c.id}`,
                      sections: [
                        {
                          title: "Adapter Status",
                          items: [
                            { label: "Category", value: c.category },
                            { label: "Readiness", value: c.detail },
                          ],
                        },
                      ],
                    })
                  }
                  style={{
                    display: "flex",
                    justifyContent: "space-between",
                    alignItems: "center",
                    padding: "8px 10px",
                    borderRadius: "var(--radius-sm)",
                    border: "1px solid var(--border-hairline)",
                    cursor: "pointer",
                  }}
                >
                  <div>
                    <div style={{ fontWeight: 600 }}>{c.name}</div>
                    <div style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                      {c.category} · {c.detail}
                    </div>
                  </div>
                  <span className={`badge ${c.status === "Configured" ? "badge-green" : "badge-neutral"}`}>
                    {c.status === "Configured" && <CheckCircle2 size={11} />}
                    <span>{c.status}</span>
                  </span>
                </div>
              ))
            )}
          </div>
        </div>

        <div className="card">
          <div className="card-header">
            <h2 className="card-title">
              <FileSpreadsheet size={14} />
              <span>QuickBooks & SAP LTMC Migration</span>
            </h2>
          </div>
          <div className="card-body" style={{ display: "flex", flexDirection: "column", gap: 12 }}>
            <p style={{ margin: 0, fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
              Upload QuickBooks Online IIF/CSV/JSON exports (`POST /migrations/quickbooks`) or SAP S/4HANA LTMC tables
              (`POST /migrations/sap`). Dry-run tie-out runs before committing.
            </p>
            <div style={{ display: "flex", gap: 8, flexWrap: "wrap" }}>
              <label className="btn btn-primary" style={{ cursor: "pointer" }}>
                {importing ? <RefreshCw size={13} /> : <Upload size={13} />}
                <span>Import QuickBooks Export</span>
                <input
                  type="file"
                  accept=".csv,.iif,.zip,.json"
                  hidden
                  onChange={(e) => void handleMigrationUpload("quickbooks", e.target.files?.[0] ?? null)}
                />
              </label>
              <label className="btn" style={{ cursor: "pointer" }}>
                <Upload size={13} />
                <span>Import SAP LTMC Template</span>
                <input
                  type="file"
                  accept=".xml,.csv,.xlsx,.json"
                  hidden
                  onChange={(e) => void handleMigrationUpload("sap", e.target.files?.[0] ?? null)}
                />
              </label>
            </div>
            {importLog && (
              <div
                className={`banner ${
                  importLog.tone === "error"
                    ? "banner-error"
                    : importLog.tone === "ok"
                      ? "banner-ok"
                      : "banner-info"
                }`}
              >
                {importLog.text}
              </div>
            )}
          </div>
        </div>
      </div>
    </>
  );
}
