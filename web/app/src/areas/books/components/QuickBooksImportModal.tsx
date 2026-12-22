import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, FileSpreadsheet, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../../../api/client";
import { DrawerModal } from "../../../components/DrawerModal";
import { type ImportReport, quickBooksBody, refreshImportedBooks, reviewBooksImport } from "../../../lib/booksImport";
import { countOf, formatMoney, formatSignedMoney, parseDecimal } from "../../../lib/format";
import { queueNavHints } from "../../../lib/navHints";
import { getProfileConfig, type BooksImportSource } from "../../../lib/profiles";
import { useAppState } from "../../../state/AppStateContext";
import { selectReportPeriod } from "../reportPeriod";
import { PcMarsTransactions } from "./PcMarsTransactions";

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

interface CheckedImport {
  source: BooksImportSource;
  fileNames: string[];
  requestBody: Record<string, unknown>;
  report: ImportReport;
}

/** Brings prior books in from PcMars or QuickBooks: check the file first, then import it. */
export function QuickBooksImportModal(props: QuickBooksImportModalProps) {
  const { activeTenant, activeCompany } = useAppState();
  return props.open ? <ImportBooks key={activeTenant + "/" + activeCompany} {...props} /> : null;
}

function ImportBooks({ open, onClose, onImported }: QuickBooksImportModalProps) {
  const { activeTenant, activeCompany, activeTenantProfile, isLiveServerConnected, navigate, pushToast, reportApiError } =
    useAppState();
  const queryClient = useQueryClient();
  const booksDefaults = getProfileConfig(activeTenantProfile).books;
  const sources = booksDefaults.importSources;

  const [source, setSource] = useState<BooksImportSource>(sources[0]);
  const [busy, setBusy] = useState(false);
  const [checked, setChecked] = useState<CheckedImport | null>(null);
  const [errorMessage, setErrorMessage] = useState<string | null>(null);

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
    reset();
    if (!isLiveServerConnected) {
      setErrorMessage("Connect to your company to import prior books.");
      return;
    }
    const files = Array.from(fileList);
    setBusy(true);
    try {
      const requestBody = {
        company: activeCompany,
        ...(source === "pcmars"
          ? { filename: files[0].name, csv_text: await files[0].text(), commit: false }
          : await quickBooksBody(files)),
      };
      const report: ImportReport = source === "pcmars"
        ? await bomcadApi.migratePcMars(activeTenant, requestBody)
        : await bomcadApi.migrateQuickbooks(activeTenant, requestBody);
      setChecked({ source, fileNames: files.map((f) => f.name), requestBody, report });
    } catch (err) {
      setErrorMessage(formatApiError(err).message || `Bomcad couldn't read that ${IMPORT_SOURCE_NAMES[source]} file.`);
      reportApiError(`Read the ${IMPORT_SOURCE_NAMES[source]} file`, err);
    } finally {
      setBusy(false);
    }
  };

  const report = checked?.report;
  const {
    imported, valid, repeated, sourceTrialBalanceVerified, rows, existing, debits, credits, difference, problems,
    transactions, accounts, customers, vendors,
  } = reviewBooksImport(report ?? {});
  const enterprises = report?.enterprises_discovered ?? [];
  const notes = report?.warnings ?? [];
  const years = new Set(rows.map((row) => row.date.slice(0, 4)));
  const year = years.size === 1 ? Number(rows[0].date.slice(0, 4)) : undefined;
  const pending = rows.filter((row) => !row.already_posted);
  const net = pending.length && pending.every((row) => row.bank_change != null)
    ? pending.reduce((sum, row) => sum + Math.round(parseDecimal(row.bank_change) * 100), 0) / 100
    : undefined;

  const handleImport = async () => {
    if (!checked || !valid || imported || repeated || !isLiveServerConnected) return;
    setBusy(true);
    setErrorMessage(null);
    try {
      const body = { ...checked.requestBody, commit: true };
      const result: ImportReport = checked.source === "pcmars"
        ? await bomcadApi.migratePcMars(activeTenant, body)
        : await bomcadApi.migrateQuickbooks(activeTenant, body);
      setChecked({ ...checked, report: result });
      if (!result.committed) {
        setErrorMessage("Nothing was imported. Check the file and try again.");
        return;
      }
      await refreshImportedBooks(queryClient, activeTenant);
      pushToast({ tone: "ok", title: `Imported your ${IMPORT_SOURCE_NAMES[checked.source]} books` });
      onImported?.();
    } catch (err) {
      setErrorMessage(formatApiError(err).message || "Bomcad couldn't finish the import.");
      reportApiError(`Import from ${IMPORT_SOURCE_NAMES[checked.source]}`, err);
    } finally {
      setBusy(false);
    }
  };

  const fileLabel = checked?.fileNames.join(", ") ?? "";
  const title = repeated ? fileLabel + " is already in your books"
    : imported ? "Imported " + fileLabel
    : valid ? "Ready to import " + fileLabel
    : "Check " + fileLabel;

  return (
    <DrawerModal
      open={open}
      onClose={handleClose}
      title={`Import from ${importSourcesLabel(sources)}`}
      variant="modal"
      width={rows.length > 0 ? "xl" : "lg"}
      testId="books-qb-import-modal"
      footer={
        imported || repeated ? (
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
                if (year) selectReportPeriod(activeTenant, year);
                queueNavHints({ "bomcad.books.reportsTab": booksDefaults.scheduleF ? "schedule-f" : "pnl" });
                navigate("books.reports");
              }}
            >
              See {year && year + " "}{booksDefaults.scheduleF ? "Schedule F" : "profit and loss"}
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
                disabled={busy || !valid || !isLiveServerConnected}
                onClick={() => void handleImport()}
                data-testid="books-qb-commit-btn"
              >
                {busy ? "Importing…" : existing ? "Import " + countOf(transactions - existing, "new transaction") : "Import"}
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
              {source === "pcmars" ? "Choose a PcMars transaction CSV" : "Choose your QuickBooks export"}
            </div>
            <div className="receipt-drop-detail">
              {source === "pcmars"
                ? "Include Date, Account and Amount or separate Debit and Credit columns. You can also include Check Number, Payee, Enterprise and Bushels."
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

        {checked && report && (
          <section className="card" data-testid="books-qb-dry-run-summary">
            <div className="card-header">
              <h2 className="card-title">{title}</h2>
            </div>
            {!valid && !problems.length && (
              <div className="card-body">
                {difference >= 0.005
                  ? "Debits and credits differ by " + formatMoney(difference) + "."
                  : transactions === 0 ? "No transactions were found." : "The totals don’t match the source."}
              </div>
            )}
            {valid && !imported && !repeated && !sourceTrialBalanceVerified && (
              <div className="banner banner-warn" data-testid="books-qb-no-source-tb">
                <AlertTriangle size={15} className="books-load-error-icon" />
                <div>
                  File debits and credits balance internally, but no independent source Trial Balance was supplied to verify ending account balances or rule out missing/overlapping exports.
                </div>
              </div>
            )}
            {rows.length > 0 && <PcMarsTransactions entries={rows} />}
            <dl className="books-figures">
              <div>
                <dt>{imported ? "Transactions posted" : "Transactions in file"}</dt>
                <dd className="num">{transactions}</dd>
              </div>
              {existing > 0 && (
                <div>
                  <dt>Already in your books</dt>
                  <dd className="num">{existing}</dd>
                </div>
              )}
              <div>
                <dt>Accounts matched</dt>
                <dd className="num">{accounts}</dd>
              </div>
              {checked.source === "pcmars" ? (
                <div>
                  <dt>Enterprises</dt>
                  <dd>{enterprises.length > 0 ? enterprises.join(", ") : "None"}</dd>
                </div>
              ) : (
                <div>
                  <dt>{imported ? "Customers and vendors added" : "Customers and vendors"}</dt>
                  <dd>
                    {countOf(customers, "customer")}, {countOf(vendors, "vendor")}
                  </dd>
                </div>
              )}
              <div>
                <dt>Debits in file</dt>
                <dd className="money">{formatMoney(debits)}</dd>
              </div>
              <div>
                <dt>Credits in file</dt>
                <dd className="money">{formatMoney(credits)}</dd>
              </div>
              {net !== undefined && valid && (
                <div className="is-total">
                  <dt>{imported ? "Net change posted" : "Net change to post"}</dt>
                  <dd className="money">{formatSignedMoney(net)}</dd>
                </div>
              )}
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
