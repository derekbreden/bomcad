import { useEffect, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, FileSpreadsheet, Upload } from "lucide-react";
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

/** A file checked against the books, before or after it is imported. */
interface CheckedImport {
  source: BooksImportSource;
  fileNames: string[];
  requestBody: Record<string, unknown>;
  report: Record<string, unknown>;
  balances: boolean;
  imported: boolean;
}

function quickBooksFormat(name: string): string {
  const lower = name.toLowerCase();
  if (lower.endsWith(".zip")) return "zip";
  if (lower.endsWith(".iif")) return "iif";
  if (lower.endsWith(".json")) return "qbo_json";
  if (lower.endsWith(".csv")) return "csv";
  return "auto";
}

async function quickBooksBody(files: File[]): Promise<Record<string, unknown>> {
  if (files.length > 1) {
    const byName: Record<string, string> = {};
    for (const f of files) byName[f.name] = await f.text();
    return { format: "auto", files: byName, commit: false };
  }
  const file = files[0];
  const format = quickBooksFormat(file.name);
  return format === "zip" || format === "auto"
    ? { format, filename: file.name, content_base64: await fileToBase64(file), commit: false }
    : { format, filename: file.name, payload: await file.text(), commit: false };
}

/** Brings prior books in from PcMars or QuickBooks: check the file first, then import it. */
export function QuickBooksImportModal({ open, onClose, onImported }: QuickBooksImportModalProps) {
  const { activeTenant, activeTenantObj, activeTenantProfile, isLiveServerConnected, navigate, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const sources = booksDefaults.importSources;

  const [source, setSource] = useState<BooksImportSource>(sources[0]);
  const [busy, setBusy] = useState(false);
  const [checked, setChecked] = useState<CheckedImport | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

  useEffect(() => {
    if (open) setSource(sources[0]);
  }, [open, sources]);

  const reset = () => {
    setChecked(null);
    setErrorMessage(null);
  };

  const handleClose = () => {
    if (busy) return;
    reset();
    onClose();
  };

  const handleFilePick = async (fileList: FileList | null) => {
    if (!fileList || fileList.length === 0) return;
    if (!isLiveServerConnected) {
      setErrorMessage("Connect to your company to import prior books.");
      return;
    }
    const files = Array.from(fileList);
    setBusy(true);
    setErrorMessage(null);
    try {
      const requestBody =
        source === "pcmars"
          ? {
              company: activeTenantObj?.companies?.[0],
              filename: files[0].name,
              csv_text: await files[0].text(),
              commit: false,
            }
          : await quickBooksBody(files);
      const report: Record<string, unknown> =
        source === "pcmars"
          ? ((await bomcadApi.migratePcMars(activeTenant, requestBody)) as unknown as Record<string, unknown>)
          : await bomcadApi.migrateQuickbooks(activeTenant, requestBody);
      const variance = parseDecimal(report.trial_balance_variance as string | number | undefined);
      setChecked({
        source,
        fileNames: files.map((f) => f.name),
        requestBody,
        report,
        balances: report.balanced !== false && report.trial_balance_balanced !== false && Math.abs(variance) < 0.005,
        imported: false,
      });
    } catch (err) {
      setErrorMessage(formatApiError(err).message || `Bomcad couldn't read that ${IMPORT_SOURCE_NAMES[source]} file.`);
      reportApiError(`Read the ${IMPORT_SOURCE_NAMES[source]} file`, err);
    } finally {
      setBusy(false);
    }
  };

  const handleImport = async () => {
    if (!checked || !checked.balances || checked.imported) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      const body = { ...checked.requestBody, commit: true };
      const report: Record<string, unknown> =
        checked.source === "pcmars"
          ? ((await bomcadApi.migratePcMars(activeTenant, body)) as unknown as Record<string, unknown>)
          : await bomcadApi.migrateQuickbooks(activeTenant, body);
      await Promise.all(
        [
          "overview",
          "books-overview-statements",
          "statements",
          "trial-balance",
          "dimension-pnl",
          "books-accounts",
          "finance-journal",
          "books-bills",
          "books-invoices",
          "books-checks",
        ].map((key) => queryClient.invalidateQueries({ queryKey: [key, activeTenant] })),
      );
      setChecked((prev) => (prev ? { ...prev, report, imported: true } : null));
      pushToast({ tone: "ok", title: `Imported your ${IMPORT_SOURCE_NAMES[checked.source]} books` });
      onImported?.();
    } catch (err) {
      setErrorMessage(formatApiError(err).message || "Bomcad couldn't finish the import.");
      reportApiError(`Import from ${IMPORT_SOURCE_NAMES[checked.source]}`, err);
    } finally {
      setBusy(false);
    }
  };

  const r = checked?.report ?? {};
  const accounts = Number(r.accounts_persisted ?? r.accounts_mapped ?? 0);
  const transactions = Number(r.journals_persisted ?? r.transactions ?? 0);
  const customers = Number(r.customers_persisted ?? r.customers ?? 0);
  const vendors = Number(r.vendors_persisted ?? r.vendors ?? 0);
  const enterprises = Array.isArray(r.enterprises_discovered) ? (r.enterprises_discovered as unknown[]).map(String) : [];
  const debits = parseDecimal(r.trial_balance_debits as string | number | undefined);
  const credits = parseDecimal(r.trial_balance_credits as string | number | undefined);
  const problems = Array.isArray(r.errors) ? (r.errors as unknown[]).map(String) : [];
  const notes = Array.isArray(r.warnings) ? (r.warnings as unknown[]).map(String) : [];
  const fileLabel = checked?.fileNames.join(", ") ?? "";
  const sourceName = IMPORT_SOURCE_NAMES[source];

  return (
    <DrawerModal
      open={open}
      onClose={handleClose}
      title={`Import from ${importSourcesLabel(sources)}`}
      variant="modal"
      width="lg"
      testId="books-qb-import-modal"
      footer={
        checked?.imported ? (
          <>
            <button
              type="button"
              className="btn"
              onClick={() => {
                handleClose();
                navigate("books.banking");
              }}
            >
              Open the checkbook
            </button>
            <button
              type="button"
              className="btn btn-primary"
              onClick={() => {
                handleClose();
                navigate("books.reports");
              }}
            >
              {booksDefaults.scheduleF ? "See Schedule F" : "See profit and loss"}
            </button>
          </>
        ) : (
          <>
            <button type="button" className="btn" onClick={handleClose} disabled={busy}>
              Cancel
            </button>
            {checked && (
              <button
                type="button"
                className="btn btn-primary"
                disabled={busy || !checked.balances}
                onClick={() => void handleImport()}
                data-testid="books-qb-commit-btn"
              >
                {busy ? "Importing…" : "Import"}
              </button>
            )}
          </>
        )
      }
    >
      <div className="books-drawer-form">
        {sources.length > 1 && (
          <div className="subtabs" role="tablist" style={{ margin: 0 }}>
            {sources.map((s) => (
              <button
                key={s}
                type="button"
                role="tab"
                aria-selected={source === s}
                className={`subtab${source === s ? " active" : ""}`}
                onClick={() => {
                  if (busy || s === source) return;
                  setSource(s);
                  reset();
                }}
                data-testid={s === "pcmars" ? "books-import-tab-pcmars" : "books-import-tab-qb"}
              >
                {IMPORT_SOURCE_NAMES[s]}
              </button>
            ))}
          </div>
        )}

        <div className="books-import-pick">
          <FileSpreadsheet size={18} className="receipt-drop-icon" />
          <div className="books-import-pick-text">
            <div className="receipt-drop-title">
              {source === "pcmars" ? "Choose your PcMars export (.csv)" : "Choose your QuickBooks export"}
            </div>
            <div className="receipt-drop-detail">
              {source === "pcmars"
                ? "Accounts, Schedule F lines, enterprises and bushels or head come across. Nothing is saved until you import."
                : "QuickBooks Desktop (.iif or .csv), QuickBooks Online (.csv or .json), several files at once, or a .zip. Nothing is saved until you import."}
            </div>
          </div>
          <label className={`btn${checked ? "" : " btn-primary"}`}>
            <Upload size={13} />
            <span>{busy && !checked ? "Reading…" : checked ? "Choose another file" : "Choose file"}</span>
            <input
              type="file"
              accept={source === "pcmars" ? ".csv,text/csv" : ".iif,.csv,.zip,.json"}
              multiple={source === "quickbooks"}
              hidden
              disabled={busy}
              data-testid={source === "pcmars" ? "books-pcmars-file-input" : "books-qb-file-input"}
              onChange={(e) => {
                void handleFilePick(e.target.files);
                e.currentTarget.value = "";
              }}
            />
          </label>
        </div>

        {errorMessage && (
          <div className="banner banner-error" data-testid="books-qb-error">
            <AlertTriangle size={15} className="books-load-error-icon" />
            <div>{errorMessage}</div>
          </div>
        )}

        {checked && (
          <section className="card" data-testid="books-qb-dry-run-summary">
            <div className="card-header">
              <h2 className="card-title">
                {checked.imported
                  ? `Imported ${fileLabel}`
                  : checked.balances
                    ? `Ready to import ${fileLabel}`
                    : `${fileLabel} doesn't balance`}
              </h2>
            </div>
            {!checked.balances && (
              <div className="card-body">
                Its debits and credits are {formatMoney(Math.abs(debits - credits))} apart. Correct it in {sourceName},
                export it again and choose the new file.
              </div>
            )}
            <dl className="books-figures">
              <div>
                <dt>Accounts</dt>
                <dd className="num">{accounts}</dd>
              </div>
              <div>
                <dt>Transactions</dt>
                <dd className="num">{transactions}</dd>
              </div>
              {checked.source === "pcmars" ? (
                <div>
                  <dt>Enterprises</dt>
                  <dd>{enterprises.length > 0 ? enterprises.join(", ") : "None"}</dd>
                </div>
              ) : (
                <div>
                  <dt>Customers and vendors</dt>
                  <dd>
                    {countOf(customers, "customer")}, {countOf(vendors, "vendor")}
                  </dd>
                </div>
              )}
              <div>
                <dt>Debits</dt>
                <dd className="money">{formatMoney(debits)}</dd>
              </div>
              <div>
                <dt>Credits</dt>
                <dd className="money">{formatMoney(credits)}</dd>
              </div>
            </dl>
            {problems.length > 0 && (
              <div className="card-body">
                <div className="books-detail-title">To correct before importing</div>
                <ul className="books-plain-list">
                  {problems.slice(0, 8).map((text, idx) => (
                    <li key={idx}>{text}</li>
                  ))}
                </ul>
              </div>
            )}
            {notes.length > 0 && (
              <div className="card-body">
                <div className="books-detail-title">Worth knowing</div>
                <ul className="books-plain-list">
                  {notes.slice(0, 8).map((text, idx) => (
                    <li key={idx}>{text}</li>
                  ))}
                </ul>
              </div>
            )}
          </section>
        )}
      </div>
    </DrawerModal>
  );
}
