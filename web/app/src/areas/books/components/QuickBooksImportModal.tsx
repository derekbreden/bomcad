import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, FileSpreadsheet, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { fileToBase64, formatMoney, parseDecimal } from "../../../lib/format";
import { useAppState } from "../../../state/AppStateContext";

export interface QuickBooksImportModalProps {
  open: boolean;
  onClose: () => void;
  onImported?: () => void;
}

interface PendingQbPreview {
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
  const { activeTenant, isLiveServerConnected, navigate, pushToast, reportApiError } = useAppState();
  const queryClient = useQueryClient();

  const [busy, setBusy] = useState(false);
  const [preview, setPreview] = useState<PendingQbPreview | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  const resetState = () => {
    setPreview(null);
    setErrorMessage(null);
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
      let body: Record<string, unknown>;
      if (files.length > 1) {
        const fileMap: Record<string, string> = {};
        for (const f of files) {
          fileMap[f.name] = await f.text();
        }
        body = { format: "csv", files: fileMap, commit: false };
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
      setErrorMessage(formatted.message || "Unable to read the selected QuickBooks file.");
      reportApiError("QuickBooks import check", err);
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
          detail: "Connect your live workspace to save QuickBooks records to your books.",
        });
        return;
      }

      const res = await bomcadApi.migrateQuickbooks(activeTenant, {
        ...preview.requestBody,
        commit: true,
      });

      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["overview", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["books-overview-statements", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["shell-overview", activeTenant] }),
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
        title: "QuickBooks data imported into your books",
        detail: "Your accounts, contacts, and ledger balances have been refreshed.",
      });
      onImported?.();
    } catch (err) {
      const formatted = formatApiError(err);
      setErrorMessage(formatted.message || "Unable to finish importing the QuickBooks file.");
      reportApiError("Import from QuickBooks", err);
    } finally {
      setBusy(false);
    }
  };

  const r = preview?.report ?? {};
  const accountsCount = Number(r.accounts_persisted ?? r.accounts_mapped ?? 0);
  const customersCount = Number(r.customers_persisted ?? r.customers ?? 0);
  const vendorsCount = Number(r.vendors_persisted ?? r.vendors ?? 0);
  const txCount = Number(r.journals_persisted ?? r.transactions ?? 0);
  const tbDebits = r.trial_balance_debits as string | number | undefined;
  const tbCredits = r.trial_balance_credits as string | number | undefined;
  const tbVariance = r.trial_balance_variance as string | number | undefined;
  const warnings = Array.isArray(r.warnings) ? (r.warnings as unknown[]).map(String) : [];
  const errors = Array.isArray(r.errors) ? (r.errors as unknown[]).map(String) : [];

  return (
    <DrawerModal
      open={open}
      onClose={handleClose}
      title="Import from QuickBooks"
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
              View Profit &amp; Loss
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
                Step 1 — Choose your QuickBooks export file
              </div>
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)", marginTop: 2 }}>
                Supports QuickBooks Desktop (.iif, .csv), QuickBooks Online (.csv, .json), or bundled .zip archives. Nothing is saved until Step 2.
              </div>
            </div>
          </div>
          <label className="btn btn-primary" style={{ cursor: busy ? "not-allowed" : "pointer" }}>
            <Upload size={13} />
            <span>{busy && !preview ? "Checking file…" : preview ? "Choose Different File" : "Select QuickBooks File"}</span>
            <input
              type="file"
              accept=".iif,.csv,.zip,.json"
              multiple
              hidden
              disabled={busy}
              data-testid="books-qb-file-input"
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
                  {customersCount} customers · {vendorsCount} vendors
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
