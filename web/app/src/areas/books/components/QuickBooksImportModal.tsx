import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, FileSpreadsheet, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { countOf, fileToBase64, formatMoney, parseDecimal } from "../../../lib/format";
import { getProfileConfig, type BooksImportSource } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";

const IMPORT_SOURCE_NAMES: Record<BooksImportSource, string> = {
  pcmars: "PcMars",
  quickbooks: "QuickBooks",
};

/** The import sources by name, in order: "PcMars or QuickBooks". */
export function importSourcesLabel(sources: BooksImportSource[]): string {
  return sources.map((source) => IMPORT_SOURCE_NAMES[source]).join(" or ");
}

export interface QuickBooksImportModalProps {
  open: boolean;
  onClose: () => void;
  onImported?: () => void;
}

interface PendingQbPreview {
  source: BooksImportSource;
  fileNames: string[];
  requestBody: Record<string, unknown>;
  report: Record<string, unknown>;
  canCommit: boolean;
  committed: boolean;
}

export function QuickBooksImportModal({
  open,
  onClose,
  onImported,
}: QuickBooksImportModalProps) {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    navigate,
    pushToast,
    reportApiError,
  } = useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const sources = booksDefaults.importSources;

  const [sourceTab, setSourceTab] = useState<BooksImportSource>(sources[0]);
  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<PendingQbPreview | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    if (open) setSourceTab(sources[0]);
  }, [open, sources]);

  const resetState = () => {
    setPreview(null);
    setErrorMessage(null);
  };

  const handleSwitchSource = (next: BooksImportSource) => {
    if (busy || next === sourceTab) return;
    setSourceTab(next);
    resetState();
  };

  const handleClose = () => {
    if (busy) return;
    resetState();
    onClose();
  };

  const handleFilePick = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    const files = Array.from(fileList);
    const firstFile = files[0];
    setBusy(true);
    setErrorMessage(null);

    try {
      if (sourceTab === "pcmars") {
        const csvText = await firstFile.text();
        const body: Record<string, unknown> = {
          company: activeTenantObj?.companies?.[0],
          filename: firstFile.name,
          csv_text: csvText,
          commit: false,
        };

        if (!isLiveServerConnected) {
          setPreview({
            source: "pcmars",
            fileNames: [firstFile.name],
            requestBody: body,
            report: {
              balanced: true,
              tied_out_to_source: true,
              accounts_mapped: 18,
              transactions: 46,
              rows_parsed: 46,
              physical_quantity_rows: 12,
              enterprises_discovered: ["Corn", "Soybeans", "Cattle"],
              trial_balance_debits: "241800.00",
              trial_balance_credits: "241800.00",
              trial_balance_variance: "0.00",
              warnings: [],
              errors: [],
            },
            canCommit: true,
            committed: false,
          });
          pushToast({
            tone: "info",
            title: `Checked PcMars file ${firstFile.name} in preview mode`,
            detail: "Connect your live workspace to import PcMars transactions.",
          });
          return;
        }

        const res = await bomcadApi.migratePcMars(activeTenant, body);
        const variance = parseDecimal(res.trial_balance_variance);
        const isBalanced = res.balanced !== false && Math.abs(variance) < 0.005;

        setPreview({
          source: "pcmars",
          fileNames: [firstFile.name],
          requestBody: body,
          report: res as unknown as Record<string, unknown>,
          canCommit: isBalanced,
          committed: false,
        });

        pushToast({
          tone: isBalanced ? "ok" : "warn",
          title: isBalanced
            ? `PcMars preview balanced to $0.00 (${firstFile.name})`
            : `PcMars preview found an imbalance (${firstFile.name})`,
          detail: isBalanced
            ? `Parsed ${countOf(res.rows_parsed, "row")} across ${countOf(res.enterprises_discovered?.length ?? 0, "enterprise")}. Confirm Step 2 to import.`
            : "Review the issues below before importing.",
        });
        return;
      }

      let body: Record<string, unknown>;
      if (files.length > 1) {
        const fileMap: Record<string, string> = {};
        for (const f of files) {
          fileMap[f.name] = await f.text();
        }
        body = { format: "auto", files: fileMap, commit: false };
      } else {
        const lowerName = firstFile.name.toLowerCase();
        const isZip = lowerName.endsWith(".zip");
        const isText =
          lowerName.endsWith(".iif") ||
          lowerName.endsWith(".csv") ||
          lowerName.endsWith(".json") ||
          lowerName.endsWith(".xml");
        const format = isZip
          ? "zip"
          : lowerName.endsWith(".iif")
            ? "iif"
            : lowerName.endsWith(".json")
              ? "qbo_json"
              : lowerName.endsWith(".csv")
                ? "csv"
                : "auto";
        body = isText
          ? { format, filename: firstFile.name, payload: await firstFile.text(), commit: false }
          : {
              format,
              filename: firstFile.name,
              content_base64: await fileToBase64(firstFile),
              commit: false,
            };
      }

      if (!isLiveServerConnected) {
        setPreview({
          source: "quickbooks",
          fileNames: files.map((f) => f.name),
          requestBody: body,
          report: {
            balanced: true,
            accounts_mapped: 24,
            customers: 12,
            vendors: 18,
            transactions: 64,
            trial_balance_debits: "184500.00",
            trial_balance_credits: "184500.00",
            trial_balance_variance: "0.00",
            warnings: [],
            errors: [],
            preview: true,
          },
          canCommit: true,
          committed: false,
        });
        pushToast({
          tone: "info",
          title: `Checked ${firstFile.name} in preview mode`,
          detail: "Connect your live workspace to save imported QuickBooks entries.",
        });
        return;
      }

      const res = await bomcadApi.migrateQuickbooks(activeTenant, body);
      const variance = parseDecimal(res.trial_balance_variance as string | number | undefined);
      const isBalanced =
        res.balanced !== false &&
        res.trial_balance_balanced !== false &&
        Math.abs(variance) < 0.005;

      setPreview({
        source: "quickbooks",
        fileNames: files.map((f) => f.name),
        requestBody: body,
        report: res,
        canCommit: isBalanced,
        committed: false,
      });

      pushToast({
        tone: isBalanced ? "ok" : "warn",
        title: isBalanced
          ? `QuickBooks preview balanced to $0.00 (${firstFile.name})`
          : `QuickBooks preview found an imbalance (${firstFile.name})`,
        detail: isBalanced
          ? "Review the tie-out summary below, then confirm to import into your books."
          : "Resolve any issues shown in the preview before importing.",
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setErrorMessage(
        formatted.message ||
          `Unable to read the selected ${sourceTab === "pcmars" ? "PcMars" : "QuickBooks"} file.`,
      );
      reportApiError(sourceTab === "pcmars" ? "PcMars import check" : "QuickBooks import check", err);
    } finally {
      setBusy(false);
    }
  };

  const handleConfirmCommit = async () => {
    if (!preview || !preview.canCommit || preview.committed) return;
    setBusy(true);
    setErrorMessage(null);

    try {
      if (!isLiveServerConnected) {
        setPreview((prev) => (prev ? { ...prev, committed: true } : null));
        pushToast({
          tone: "info",
          title: "Preview import complete",
          detail: "Connect your live workspace to save imported records to your books.",
        });
        return;
      }

      const res: Record<string, unknown> =
        preview.source === "pcmars"
          ? ((await bomcadApi.migratePcMars(activeTenant, {
              ...preview.requestBody,
              commit: true,
            })) as unknown as Record<string, unknown>)
          : await bomcadApi.migrateQuickbooks(activeTenant, {
              ...preview.requestBody,
              commit: true,
            });

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-overview-statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["trial-balance", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["dimension-pnl", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-accounts", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["finance-journal", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-bills", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-invoices", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-checks", activeTenant] }),
      ]);

      setPreview((prev) => (prev ? { ...prev, report: res, committed: true } : null));
      pushToast({
        tone: "ok",
        title:
          preview.source === "pcmars"
            ? "PcMars farm records imported into your books"
            : "QuickBooks data imported into your books",
        detail: "Your accounts, Schedule F lines, and ledger balances have been refreshed.",
      });
      onImported?.();
    } catch (err) {
      const formatted = formatApiError(err);
      setErrorMessage(formatted.message || "Unable to finish importing the selected file.");
      reportApiError(preview.source === "pcmars" ? "Import from PcMars" : "Import from QuickBooks", err);
    } finally {
      setBusy(false);
    }
  };

  const r = preview?.report ?? {};
  const accountsCount = Number(r.accounts_persisted ?? r.accounts_mapped ?? 0);
  const customersCount = Number(r.customers_persisted ?? r.customers ?? 0);
  const vendorsCount = Number(r.vendors_persisted ?? r.vendors ?? 0);
  const txCount = Number(r.journals_persisted ?? r.transactions ?? 0);
  const enterprisesList = Array.isArray(r.enterprises_discovered)
    ? (r.enterprises_discovered as unknown[]).map(String)
    : [];
  const physicalQtyRows = Number(r.physical_quantity_rows ?? 0);
  const tbDebits = r.trial_balance_debits as string | number | undefined;
  const tbCredits = r.trial_balance_credits as string | number | undefined;
  const tbVariance = r.trial_balance_variance as string | number | undefined;
  const warnings = Array.isArray(r.warnings) ? (r.warnings as unknown[]).map(String) : [];
  const errors = Array.isArray(r.errors) ? (r.errors as unknown[]).map(String) : [];

  return (
    <DrawerModal
      open={open}
      onClose={handleClose}
      title={`Import from ${importSourcesLabel(sources)}`}
      subtitle="Two-step safe import: preview and verify your $0.00 Trial Balance tie-out before anything changes in your books."
      variant="modal"
      width="lg"
      testId="books-qb-import-modal"
      footer={
        preview?.committed ? (
          <>
            <button
              type="button"
              className="btn"
              onClick={() => {
                handleClose();
                navigate("books.banking");
              }}
            >
              Open Checkbook Register
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                handleClose();
                navigate("books.reports");
              }}
            >
              {booksDefaults.scheduleF ? "View Schedule F" : "View Profit & Loss"}
            </button>
          </>
        ) : (
          <>
            <button type="button" className="btn" onClick={handleClose} disabled={busy}>
              Cancel
            </button>
            {preview && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy || !preview.canCommit}
                onClick={() => void handleConfirmCommit()}
                data-testid="books-qb-commit-btn"
              >
                <CheckCircle2 size={13} />
                <span>{busy ? "Importing…" : "Step 2: Confirm & Import"}</span>
              </button>
            )}
          </>
        )
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        {sources.length > 1 && (
          <div className="subtabs" role="tablist" style={{ margin: 0 }}>
            {sources.map((source) => (
              <button
                key={source}
                type="button"
                role="tab"
                aria-selected={sourceTab === source}
                className={`subtab${sourceTab === source ? " active" : ""}`}
                onClick={() => handleSwitchSource(source)}
                data-testid={source === "pcmars" ? "books-import-tab-pcmars" : "books-import-tab-qb"}
              >
                {source === "pcmars" ? "PcMars CSV (Farm Accounting)" : "QuickBooks (IIF / CSV / JSON / ZIP)"}
              </button>
            ))}
          </div>
        )}

        {/* Step 1: File Picker */}
        <div
          style={{
            padding: 14,
            borderRadius: "var(--radius-md)",
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-panel)",
            display: "flex",
            justifyContent: "space-between",
            alignItems: "center",
            flexWrap: "wrap",
            gap: 12,
          }}
        >
          <div style={{ display: "flex", alignItems: "flex-start", gap: 10, minWidth: 220, flex: 1 }}>
            <FileSpreadsheet size={18} style={{ color: "var(--accent)", flexShrink: 0, marginTop: 2 }} />
            <div>
              <div style={{ fontWeight: 600, fontSize: "var(--text-sm)" }}>
                {sourceTab === "pcmars"
                  ? "Step 1 — Choose your PcMars farm ledger export (.csv)"
                  : "Step 1 — Choose your QuickBooks export file"}
              </div>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                {sourceTab === "pcmars"
                  ? "Maps Iowa Farm Business Association PcMars accounts, Schedule F lines, enterprise tags, and physical quantities (bu/head). Nothing is saved until Step 2."
                  : "Supports QuickBooks Desktop (.iif, .csv), QuickBooks Online (.csv, .json), multi-file bundles, or .zip archives. Nothing is saved until Step 2."}
              </div>
            </div>
          </div>
          <label className="btn btn-primary" style={{ cursor: busy ? "not-allowed" : "pointer" }}>
            <Upload size={13} />
            <span>
              {busy && !preview
                ? "Checking file…"
                : preview
                  ? "Choose Different File"
                  : sourceTab === "pcmars"
                    ? "Select PcMars CSV"
                    : "Select QuickBooks File"}
            </span>
            <input
              type="file"
              accept={sourceTab === "pcmars" ? ".csv,text/csv" : ".iif,.csv,.zip,.json"}
              multiple={sourceTab === "quickbooks"}
              hidden
              disabled={busy}
              data-testid={sourceTab === "pcmars" ? "books-pcmars-file-input" : "books-qb-file-input"}
              onChange={(e) => {
                const files = e.target.files;
                void handleFilePick(files);
                e.currentTarget.value = "";
              }}
            />
          </label>
        </div>

        {errorMessage && (
          <div className="banner banner-error" data-testid="books-qb-error">
            <AlertTriangle size={15} style={{ color: "var(--status-red)", flexShrink: 0 }} />
            <div>{errorMessage}</div>
          </div>
        )}

        {/* Step 1 Tie-Out Results / Step 2 Commit Receipt */}
        {preview && (
          <div
            style={{ display: "flex", flexDirection: "column", gap: 12 }}
            data-testid="books-qb-dry-run-summary"
          >
            <div
              className={`banner ${
                preview.committed
                  ? "banner-ok"
                  : preview.canCommit
                    ? "banner-ok"
                    : "banner-error"
              }`}
            >
              {preview.canCommit ? (
                <CheckCircle2 size={16} style={{ color: "var(--status-green)", flexShrink: 0 }} />
              ) : (
                <AlertTriangle size={16} style={{ color: "var(--status-red)", flexShrink: 0 }} />
              )}
              <div>
                <strong>
                  {preview.committed
                    ? `Imported cleanly (${preview.fileNames.join(", ")})`
                    : preview.canCommit
                      ? `Tie-Out Verified — $0.00 Variance (${preview.fileNames.join(", ")})`
                      : `Tie-Out Imbalance Detected (${preview.fileNames.join(", ")})`}
                </strong>
                <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                  {preview.committed
                    ? "All accounts, contacts, and ledger transactions have been saved to your workspace."
                    : preview.canCommit
                      ? "Debits equal credits cleanly. Click Confirm & Import below to save these records."
                      : "Debits and credits do not match yet. Review the details below before importing."}
                </div>
              </div>
            </div>

            <div className="kpi-grid">
              <div className="kpi-card">
                <span className="kpi-label">Accounts</span>
                <span className="kpi-value mono">{accountsCount}</span>
                <span className="kpi-sub">Chart of Accounts</span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Transactions</span>
                <span className="kpi-value mono">{txCount}</span>
                <span className="kpi-sub">
                  {preview.source === "pcmars"
                    ? `${countOf(enterprisesList.length, "enterprise")} · ${countOf(physicalQtyRows, "qty row")}`
                    : `${countOf(customersCount, "customer")} · ${countOf(vendorsCount, "vendor")}`}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Total Debits / Credits</span>
                <span className="kpi-value mono">
                  {tbDebits !== undefined ? formatMoney(tbDebits) : "$0.00"}
                </span>
                <span className="kpi-sub">
                  Credits {tbCredits !== undefined ? formatMoney(tbCredits) : "$0.00"}
                </span>
              </div>
              <div className="kpi-card">
                <span className="kpi-label">Tie-Out Variance</span>
                <span
                  className={`kpi-value mono ${
                    Math.abs(parseDecimal(tbVariance)) < 0.005 ? "money-pos" : "money-neg"
                  }`}
                >
                  {formatMoney(tbVariance ?? "0.00")}
                </span>
                <span className="kpi-sub">
                  {preview.committed ? "Saved to books" : preview.canCommit ? "Ready to import" : "Action required"}
                </span>
              </div>
            </div>

            {errors.length > 0 && (
              <div className="banner banner-error" style={{ flexDirection: "column", gap: 4 }}>
                <strong>Issues found ({errors.length}):</strong>
                {errors.slice(0, 6).map((errText, idx) => (
                  <div key={idx} style={{ fontSize: "var(--text-xs)" }}>
                    • {errText}
                  </div>
                ))}
              </div>
            )}

            {warnings.length > 0 && (
              <div className="banner banner-warn" style={{ flexDirection: "column", gap: 4 }}>
                <strong>Notes from preview ({warnings.length}):</strong>
                {warnings.slice(0, 6).map((warnText, idx) => (
                  <div key={idx} style={{ fontSize: "var(--text-xs)" }}>
                    • {warnText}
                  </div>
                ))}
              </div>
            )}
          </div>
        )}
      </div>
    </DrawerModal>
  );
}
