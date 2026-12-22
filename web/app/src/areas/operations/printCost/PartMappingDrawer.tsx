import { useMemo, useRef, useState } from "react";
import { Download, FileSpreadsheet, Sparkles, Upload } from "lucide-react";
import { DrawerModal } from "../../../components/DrawerModal";
import { saveFile } from "../../../kept/save";
import { spreadsheetFiles } from "../../../lib/table/table";
import { parsePartMappingInput, type ParsedPartMappingRow } from "./printParsers";
import {
  mappingTemplateCsv,
  SAMPLE_MAPPING_ROWS,
  type PrintCostWorkspace,
} from "./printCostWork";

interface PartMappingDrawerProps {
  open: boolean;
  workspace: PrintCostWorkspace;
  onClose: () => void;
  onApply: (rows: readonly ParsedPartMappingRow[]) => void;
}

export function PartMappingDrawer({
  open,
  workspace,
  onClose,
  onApply,
}: PartMappingDrawerProps) {
  const fileRef = useRef<HTMLInputElement>(null);
  const [pasteText, setPasteText] = useState("");
  const [error, setError] = useState("");
  const [draftRows, setDraftRows] = useState<ParsedPartMappingRow[]>(() => {
    const uniqueFiles = Array.from(new Set(workspace.runs.map(r => r.filename)));
    const existing = new Map(workspace.mappings.map(m => [m.pattern.toLowerCase(), m]));
    return uniqueFiles.slice(0, 20).map(file => {
      const hit = existing.get(file.toLowerCase());
      return {
        pattern: file,
        partId: hit?.partId ?? "",
        partName: hit?.partName ?? "",
        routingOp: hit?.routingOp ?? "Op 10 · Print (Run)",
        setupMinutes: hit?.setupMinutes ?? 10,
      };
    });
  });

  const isSampleFleet = useMemo(
    () => workspace.runs.some(r => r.sourceKind === "sample"),
    [workspace.runs],
  );

  const validDraftCount = draftRows.filter(r => r.pattern.trim() && r.partId.trim()).length;

  async function handleFilePick(file: File | undefined) {
    if (!file) return;
    setError("");
    try {
      const parsed = await parsePartMappingInput(file);
      if (parsed.length === 0) {
        setError("No filename and part columns found. Include at least two columns: filename, part_id.");
        return;
      }
      setDraftRows(parsed);
    } catch (err) {
      setError(err instanceof Error ? err.message : "Could not read that mapping sheet.");
    }
  }

  async function handleParsePaste() {
    if (!pasteText.trim()) return;
    setError("");
    try {
      const parsed = await parsePartMappingInput(pasteText);
      if (parsed.length === 0) {
        setError("Paste at least two columns separated by tabs or commas (filename, part_id).");
        return;
      }
      setDraftRows(parsed);
      setPasteText("");
    } catch (err) {
      setError(err instanceof Error ? err.message : "Check the pasted columns and try again.");
    }
  }

  function updateRow(index: number, patch: Partial<ParsedPartMappingRow>) {
    setDraftRows(rows => rows.map((r, i) => (i === index ? { ...r, ...patch } : r)));
  }

  function applyNow() {
    const ready = draftRows.filter(r => r.pattern.trim() && r.partId.trim());
    if (ready.length === 0) {
      setError("Enter at least one Part ID beside a filename, or drop a 2-column CSV.");
      return;
    }
    onApply(ready);
    onClose();
  }

  async function downloadTemplate() {
    const csv = mappingTemplateCsv(workspace);
    await saveFile(new Blob([csv], { type: "text/csv;charset=utf-8" }), "bomcad-filename-to-part-map.csv");
  }

  return (
    <DrawerModal
      open={open}
      title="Map filenames to Parts & Routings"
      subtitle="Drop a 2-column spreadsheet (filename → part) or fill in rows below to connect print runs to BOM costs and setup time."
      width="lg"
      onClose={onClose}
      footer={
        <>
          <button type="button" className="btn" onClick={onClose}>Cancel</button>
          <button type="button" className="btn btn-primary" onClick={applyNow}>
            Apply {validDraftCount} {validDraftCount === 1 ? "mapping" : "mappings"}
          </button>
        </>
      }
    >
      <div className="pc-map-drawer">
        <div className="pc-map-actions">
          <input
            ref={fileRef}
            type="file"
            accept={spreadsheetFiles}
            hidden
            onChange={e => {
              void handleFilePick(e.currentTarget.files?.[0]);
              e.currentTarget.value = "";
            }}
          />
          <button type="button" className="btn" onClick={() => fileRef.current?.click()}>
            <Upload size={14} /> Upload CSV / Excel
          </button>
          <button type="button" className="btn" onClick={() => void downloadTemplate()}>
            <Download size={14} /> Download template (.csv)
          </button>
          {isSampleFleet && (
            <button
              type="button"
              className="btn btn-ghost"
              onClick={() => {
                setDraftRows([...SAMPLE_MAPPING_ROWS]);
                setError("");
              }}
            >
              <Sparkles size={14} /> Fill sample mapping
            </button>
          )}
        </div>

        <div className="pc-map-paste">
          <label htmlFor="pc-map-paste-input">
            <FileSpreadsheet size={13} /> Or paste 2 columns from Excel / Google Sheets (<code>filename, part_id[, routing_op, setup_min]</code>)
          </label>
          <div className="pc-map-paste-row">
            <textarea
              id="pc-map-paste-input"
              className="textarea"
              rows={3}
              placeholder={"foam-shell-mark2.gcode.3mf\tHSM-0018\tOp 10 · Print (Run)\t15"}
              value={pasteText}
              onChange={e => setPasteText(e.currentTarget.value)}
            />
            <button type="button" className="btn" disabled={!pasteText.trim()} onClick={() => void handleParsePaste()}>
              Read pasted rows
            </button>
          </div>
        </div>

        {error && <p className="banner banner-error" role="alert">{error}</p>}

        <div className="table-wrap pc-map-table-wrap">
          <table className="data-table pc-map-table">
            <thead>
              <tr>
                <th>Filename or pattern</th>
                <th>Part ID</th>
                <th>Part name</th>
                <th>Routing operation</th>
                <th style={{ width: 92 }}>Setup (m)</th>
              </tr>
            </thead>
            <tbody>
              {draftRows.map((row, idx) => (
                <tr key={`${row.pattern}-${idx}`}>
                  <td data-label="Filename or pattern">
                    <input
                      type="text"
                      className="input mono"
                      aria-label={`Filename row ${idx + 1}`}
                      value={row.pattern}
                      onChange={e => updateRow(idx, { pattern: e.currentTarget.value })}
                    />
                  </td>
                  <td data-label="Part ID">
                    <input
                      type="text"
                      className="input mono"
                      aria-label={`Part ID row ${idx + 1}`}
                      placeholder="HSM-0018"
                      value={row.partId}
                      onChange={e => updateRow(idx, { partId: e.currentTarget.value })}
                    />
                  </td>
                  <td data-label="Part name">
                    <input
                      type="text"
                      className="input"
                      aria-label={`Part name row ${idx + 1}`}
                      placeholder="Insulation shell"
                      value={row.partName}
                      onChange={e => updateRow(idx, { partName: e.currentTarget.value })}
                    />
                  </td>
                  <td data-label="Routing operation">
                    <input
                      type="text"
                      className="input"
                      aria-label={`Routing op row ${idx + 1}`}
                      value={row.routingOp}
                      onChange={e => updateRow(idx, { routingOp: e.currentTarget.value })}
                    />
                  </td>
                  <td data-label="Setup (m)">
                    <input
                      type="number"
                      className="input mono"
                      min="0"
                      max="1440"
                      aria-label={`Setup minutes row ${idx + 1}`}
                      value={row.setupMinutes}
                      onChange={e => updateRow(idx, { setupMinutes: Math.max(0, Number(e.currentTarget.value) || 0) })}
                    />
                  </td>
                </tr>
              ))}
            </tbody>
          </table>
        </div>
      </div>
    </DrawerModal>
  );
}
