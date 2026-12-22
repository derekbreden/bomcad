import { useEffect, useMemo, useRef, useState } from "react";
import {
  Calculator,
  ChevronRight,
  Download,
  FileSpreadsheet,
  FolderClock,
  FolderUp,
  Layers,
  LayoutGrid,
  Link2,
  ListChecks,
  PanelLeftClose,
  Plus,
  Receipt,
  Sparkles,
  Trash2,
} from "lucide-react";
import { formatMoney, formatShortDate } from "../../../lib/format";
import { workLink } from "../../../kept/link";
import { OpenInWorkspace } from "../../../kept/OpenInWorkspace";
import { saveFile } from "../../../kept/save";
import { OpenWorkFile, SavedWork } from "../../../kept/SavedWork";
import { ShareWork } from "../../../kept/ShareWork";
import { sheetPdf } from "../../../kept/sheet";
import { useKeptWork, useWorkDrop } from "../../../kept/useKeptWork";
import { newWork, sameFields, type KeptWork } from "../../../kept/work";
import { FilamentInspector } from "./FilamentInspector";
import { PartMappingDrawer } from "./PartMappingDrawer";
import { PrintHeroChart, type ChartMetric } from "./PrintHeroChart";
import { materialSpecFor } from "./printMaterials";
import {
  parse3mfBytes,
  parseDroppedFiles,
  type FileLike,
  type ParsedPartMappingRow,
  type ParsedSinglePrintFile,
} from "./printParsers";
import {
  applyFilenameMappings,
  blankPrintCostWorkspace,
  buildMappedPartRollups,
  buildSample3mfFile,
  buildSampleBambuFleetDrop,
  calculatePrintCost,
  formatDurationMinutes,
  mergeDropBatch,
  printCostShops,
  printRunsCsv,
  printShopSheet,
  singleSummaryFromParsed,
  summarizePolymerSpend,
  type PrintCostWorkspace,
  type PrintShopFilament,
  type SinglePrintInput,
} from "./printCostWork";
import { SinglePrintBench } from "./SinglePrintBench";
import "./printCost.css";

type PrintWork = KeptWork<PrintCostWorkspace>;
type ActiveSection = "calc" | "runs" | "filaments" | "parts" | "spend" | "saved";

const FLEET_ACCEPT = ".3mf,.gcode,.stl,.zip,.json,.csv,.tsv,.xlsx,.xlsm";
const SINGLE_ACCEPT = ".3mf,.gcode,.stl";

function isStaticDocsHost(): boolean {
  return typeof document !== "undefined" && document.documentElement.hasAttribute("data-tool-assets");
}

function fileInputToList(list: FileList | null): File[] {
  return list ? Array.from(list) : [];
}

function runStatusLabel(status: "completed" | "failed" | "estimated"): string {
  if (status === "completed") return "Completed";
  if (status === "failed") return "Failed";
  return "Sliced";
}

export interface PrintCostCalculatorProps {
  onShellChange?: (state: { hasFleet: boolean; title?: string }) => void;
}

export function PrintCostCalculator({ onShellChange }: PrintCostCalculatorProps = {}) {
  const kept = useKeptWork([printCostShops], printCostShops, () => newWork(printCostShops, blankPrintCostWorkspace()));
  const [section, setSection] = useState<ActiveSection>("calc");
  const [railExpanded, setRailExpanded] = useState(false);
  const [metric, setMetric] = useState<ChartMetric>("hours");
  const [printerFilter, setPrinterFilter] = useState("");
  const [selectedFilamentId, setSelectedFilamentId] = useState<string | null>(null);
  const [mappingOpen, setMappingOpen] = useState(false);
  const [notice, setNotice] = useState("");
  const [issue, setIssue] = useState("");
  const [draggingFiles, setDraggingFiles] = useState(false);
  const [thumbnailDataUrl, setThumbnailDataUrl] = useState<string | undefined>();
  const [share, setShare] = useState<{ work: PrintWork; link?: string }>();
  const [shareOpen, setShareOpen] = useState(false);
  const [pdfBusy, setPdfBusy] = useState(false);

  const singleInputRef = useRef<HTMLInputElement>(null);
  const fleetInputRef = useRef<HTMLInputElement>(null);
  const dragDepthRef = useRef(0);
  const queryHydratedRef = useRef(false);

  const work = kept.opened?.work;
  const currentRef = useRef<PrintWork | undefined>(work);
  currentRef.current = work;

  const workspace = work?.draft;
  const hasFleet = Boolean(workspace && (workspace.runs.length > 0 || workspace.filaments.length > 0));
  const allowServerFetch = !isStaticDocsHost();

  useEffect(() => {
    if (!workspace) return;
    onShellChange?.({ hasFleet, title: printCostShops.title(workspace) });
  }, [hasFleet, workspace, onShellChange]);

  useEffect(() => {
    if (queryHydratedRef.current || !workspace || hasFleet || workspace.single.door !== "start") return;
    queryHydratedRef.current = true;
    if (typeof window === "undefined" || !window.location.search) return;
    const params = new URLSearchParams(window.location.search);
    const grams = Number(params.get("g"));
    const hours = Number(params.get("h"));
    const mins = Number(params.get("m"));
    const price = Number(params.get("price"));
    const spool = Number(params.get("spool"));
    const mat = params.get("mat");
    const hasSeed = (Number.isFinite(grams) && grams > 0)
      || (Number.isFinite(hours) && hours > 0)
      || (Number.isFinite(mins) && mins > 0);
    if (!hasSeed) return;
    const patch: Partial<SinglePrintInput> = {
      door: "slicer",
      grams: Number.isFinite(grams) && grams > 0 ? grams : workspace.single.grams,
      hours: Number.isFinite(hours) && hours >= 0 ? Math.round(hours) : workspace.single.hours,
      mins: Number.isFinite(mins) && mins >= 0 ? Math.min(59, Math.round(mins)) : workspace.single.mins,
    };
    if (mat) {
      const spec = materialSpecFor(mat);
      patch.material = spec.code;
      patch.color = spec.color;
      patch.spoolPrice = spec.costPerKgUsd;
      patch.spoolGrams = spec.defaultSpoolGrams;
      patch.isSpecialtyPrice = !spec.primarySwatch;
    }
    if (Number.isFinite(price) && price >= 0) patch.spoolPrice = price;
    if (Number.isFinite(spool) && spool >= 100) patch.spoolGrams = Math.round(spool);
    updateSingle(patch);
  }, [hasFleet, workspace]);

  useEffect(() => {
    if (!work) return;
    let live = true;
    const timer = window.setTimeout(() => {
      void workLink(printCostShops, work).then(link => {
        if (live) setShare({ work, link });
      });
    }, 240);
    return () => {
      live = false;
      window.clearTimeout(timer);
    };
  }, [work]);

  function commitDraft(updater: (draft: PrintCostWorkspace) => PrintCostWorkspace) {
    const now = currentRef.current;
    if (!now) return;
    const candidate = updater(now.draft);
    const next = printCostShops.fields(candidate);
    if (!next || sameFields(next, now.draft)) return;
    const updated: PrintWork = { ...now, draft: next, updatedAt: new Date().toISOString() };
    currentRef.current = updated;
    void kept.keep(updated, now);
  }

  function updateSingle(patch: Partial<SinglePrintInput>) {
    commitDraft(ws => ({ ...ws, single: { ...ws.single, ...patch } }));
  }

  function applyParsedSingle(parsed: ParsedSinglePrintFile) {
    const spec = materialSpecFor(parsed.material);
    setThumbnailDataUrl(parsed.thumbnailDataUrl);
    updateSingle({
      door: "file",
      grams: parsed.weightGrams,
      hours: parsed.hours,
      mins: parsed.mins,
      material: spec.code,
      spoolPrice: parsed.suggestedPricePerKg,
      spoolGrams: parsed.suggestedSpoolGrams,
      color: parsed.color || spec.color,
      isSpecialtyPrice: !spec.primarySwatch,
      fileSummary: singleSummaryFromParsed(parsed),
    });
  }

  function adjustStlFill(factor: number) {
    if (!workspace?.single.fileSummary || workspace.single.fileSummary.kind !== "stl-estimate") return;
    const solidCm3 = workspace.single.fileSummary.solidCm3 ?? 0;
    if (solidCm3 <= 0) return;
    const spec = materialSpecFor(workspace.single.material);
    const grams = Math.max(1, Math.round(solidCm3 * factor * spec.densityGcm3));
    const totalMins = Math.max(10, Math.round((grams / 14) * 60));
    updateSingle({
      grams,
      hours: Math.floor(totalMins / 60),
      mins: totalMins % 60,
      fileSummary: {
        ...workspace.single.fileSummary,
        weightGrams: grams,
        durationMinutes: totalMins,
        stlFillFactor: factor,
      },
    });
  }

  async function openKeptOrUrl(input: File | string) {
    setIssue("");
    const result = await kept.open(input).catch(() => undefined);
    if (result) {
      setNotice("Opened saved 3D print ledger.");
      const loaded = result.work.draft;
      setSection(loaded.runs.length > 0 || loaded.filaments.length > 0 ? "runs" : "calc");
      return true;
    }
    return false;
  }

  async function ingestFiles(files: readonly File[], mode: "auto" | "single" | "fleet") {
    if (files.length === 0) return;
    setIssue("");
    setNotice("");

    if (files.length === 1 && /\.(pdf|bomcad)$/i.test(files[0].name)) {
      const opened = await openKeptOrUrl(files[0]);
      if (opened) return;
    }

    const batch = await parseDroppedFiles(files as readonly FileLike[]);
    const hasFleetPayload = batch.spools.length > 0
      || batch.runs.length > 1
      || (batch.runs.length === 1 && (mode === "fleet" || hasFleet || batch.runs[0].sourceKind !== "3mf" && batch.runs[0].sourceKind !== "gcode"));

    if (mode === "single" && batch.singlePreview && !hasFleetPayload) {
      applyParsedSingle(batch.singlePreview);
      setSection("calc");
      setNotice(`Loaded ${batch.singlePreview.filename}.`);
      return;
    }

    if (batch.runs.length === 0 && batch.spools.length === 0 && batch.singlePreview) {
      applyParsedSingle(batch.singlePreview);
      setSection("calc");
      setNotice(`Loaded ${batch.singlePreview.filename}.`);
      return;
    }

    if (batch.runs.length > 0 || batch.spools.length > 0) {
      commitDraft(ws => {
        const merged = mergeDropBatch(ws, batch);
        if (batch.singlePreview && !ws.single.fileSummary) {
          const spec = materialSpecFor(batch.singlePreview.material);
          merged.single = {
            ...merged.single,
            door: "file",
            grams: batch.singlePreview.weightGrams,
            hours: batch.singlePreview.hours,
            mins: batch.singlePreview.mins,
            material: spec.code,
            spoolPrice: batch.singlePreview.suggestedPricePerKg,
            spoolGrams: batch.singlePreview.suggestedSpoolGrams,
            color: batch.singlePreview.color || spec.color,
            isSpecialtyPrice: !spec.primarySwatch,
            fileSummary: singleSummaryFromParsed(batch.singlePreview),
          };
        }
        return merged;
      });
      if (batch.singlePreview?.thumbnailDataUrl) {
        setThumbnailDataUrl(batch.singlePreview.thumbnailDataUrl);
      }
      setSection("runs");
      setMetric("hours");
      if (typeof window.scrollTo === "function" && !/jsdom/i.test(navigator.userAgent)) {
        window.scrollTo({ top: 0, behavior: "smooth" });
      }
      const parts: string[] = [];
      if (batch.runs.length > 0) parts.push(`${batch.runs.length} ${batch.runs.length === 1 ? "print run" : "print runs"}`);
      if (batch.spools.length > 0) parts.push(`${batch.spools.length} ${batch.spools.length === 1 ? "spool" : "spools"}`);
      setNotice(`Imported ${parts.join(" and ")} locally in your browser.`);
      if (batch.warnings.length > 0) setIssue(batch.warnings[0]);
      return;
    }

    setIssue(batch.warnings[0] ?? "Drop a .gcode.3mf, .gcode, .stl, spools.json, print log CSV, or .zip archive.");
  }

  async function trySampleSingleFile() {
    setIssue("");
    const sample = buildSample3mfFile();
    const parsed = await parse3mfBytes(sample.bytes, sample.name);
    applyParsedSingle(parsed);
    setSection("calc");
    setNotice("Loaded sample Bambu Studio .gcode.3mf (read offline by the 3MF parser).");
  }

  function loadSampleFleetDrop() {
    setIssue("");
    const sample = buildSampleBambuFleetDrop();
    commitDraft(ws => ({
      ...sample,
      single: ws.single.door === "start" ? sample.single : ws.single,
    }));
    setPrinterFilter("");
    setSelectedFilamentId(null);
    setMetric("hours");
    setSection("runs");
    if (typeof window.scrollTo === "function" && !/jsdom/i.test(navigator.userAgent)) {
      window.scrollTo({ top: 0, behavior: "smooth" });
    }
    setNotice("Loaded 12 weeks of sample Bambu H2C print runs and 3 unpriced spools.");
  }

  function updateFilament(id: string, patch: Partial<PrintShopFilament>) {
    const hadAnyPrice = Boolean(workspace?.filaments.some(f => f.pricePerKg !== null && f.pricePerKg > 0));
    commitDraft(ws => ({
      ...ws,
      filaments: ws.filaments.map(f => (f.id === id ? { ...f, ...patch } : f)),
    }));
    if (!hadAnyPrice && patch.pricePerKg && patch.pricePerKg > 0) {
      setMetric("spend");
    }
  }

  function useFilamentInCalculator(fil: PrintShopFilament) {
    const spec = materialSpecFor(fil.material);
    const price = fil.pricePerKg && fil.pricePerKg > 0
      ? Number(((fil.pricePerKg * fil.spoolGrams) / 1000).toFixed(2))
      : spec.costPerKgUsd;
    updateSingle({
      door: workspace?.single.door === "start" ? "slicer" : workspace?.single.door ?? "slicer",
      material: fil.material,
      spoolPrice: price,
      spoolGrams: fil.spoolGrams,
      color: fil.color || spec.color,
      isSpecialtyPrice: !spec.primarySwatch,
      ...(workspace && workspace.single.grams <= 0 ? { grams: 127, hours: 5, mins: 20 } : {}),
    });
    setSelectedFilamentId(null);
    setSection("calc");
    setNotice(`Loaded ${fil.label} into the single-print calculator.`);
  }

  function applyMappings(rows: readonly ParsedPartMappingRow[]) {
    let matched = 0;
    commitDraft(ws => {
      const res = applyFilenameMappings(ws, rows);
      matched = res.matchedCount;
      return res.workspace;
    });
    setSection("parts");
    setNotice(`Mapped ${matched} print ${matched === 1 ? "run" : "runs"} to Parts & Routings.`);
  }

  async function exportPdf() {
    if (!work) return;
    setPdfBusy(true);
    setIssue("");
    try {
      const link = share?.work === work ? share.link : await workLink(printCostShops, work);
      const blob = await sheetPdf(printShopSheet(work), printCostShops, work, link);
      await saveFile(blob, `${work.id}-3d-print-ledger.pdf`);
    } catch {
      setIssue("Could not prepare the PDF summary.");
    } finally {
      setPdfBusy(false);
    }
  }

  async function exportRunsCsv() {
    if (!workspace) return;
    const csv = printRunsCsv(workspace);
    await saveFile(new Blob([csv], { type: "text/csv;charset=utf-8" }), `${work?.id ?? "PRT"}-print-runs.csv`);
  }

  const holdingWork = useWorkDrop(input => {
    if (typeof input === "string") void openKeptOrUrl(input);
    else void ingestFiles([input], "auto");
  });

  const filById = useMemo(
    () => new Map((workspace?.filaments ?? []).map(f => [f.id, f])),
    [workspace?.filaments],
  );
  const printerById = useMemo(
    () => new Map((workspace?.printers ?? []).map(p => [p.id, p])),
    [workspace?.printers],
  );
  const polymers = useMemo(
    () => (workspace ? summarizePolymerSpend(workspace) : []),
    [workspace],
  );
  const mappedParts = useMemo(
    () => (workspace ? buildMappedPartRollups(workspace) : []),
    [workspace],
  );

  if (!work || !workspace) {
    return <p className="tool-opening" role="status">Opening 3D printing cost calculator…</p>;
  }

  const unpricedCount = workspace.filaments.filter(f => f.pricePerKg === null || f.pricePerKg <= 0).length;
  const selectedFilament = selectedFilamentId
    ? workspace.filaments.find(f => f.id === selectedFilamentId) ?? null
    : null;
  const activeShareLink = share?.work === work ? share.link : undefined;
  const totalHours = workspace.runs.reduce((s, r) => s + r.durationMinutes, 0) / 60;
  const filteredRuns = printerFilter
    ? workspace.runs.filter(r => r.printerId === printerFilter)
    : workspace.runs;

  function onDragEnter(ev: React.DragEvent) {
    if (!ev.dataTransfer.types.includes("Files")) return;
    ev.preventDefault();
    dragDepthRef.current += 1;
    setDraggingFiles(true);
  }

  function onDragLeave(ev: React.DragEvent) {
    if (!ev.dataTransfer.types.includes("Files")) return;
    ev.preventDefault();
    dragDepthRef.current = Math.max(0, dragDepthRef.current - 1);
    if (dragDepthRef.current === 0) setDraggingFiles(false);
  }

  function onDropFiles(ev: React.DragEvent) {
    if (!ev.dataTransfer.files || ev.dataTransfer.files.length === 0) return;
    ev.preventDefault();
    dragDepthRef.current = 0;
    setDraggingFiles(false);
    void ingestFiles(Array.from(ev.dataTransfer.files), "auto");
  }

  const sectionLabel: Record<ActiveSection, string> = {
    calc: "3D Print Calculator",
    runs: "Print Runs",
    filaments: "Filaments",
    parts: "Parts & Routings",
    spend: "Material Spend",
    saved: "Saved Ledgers",
  };

  return (
    <div
      className={`pc-root${hasFleet ? " pc-has-fleet" : ""}${railExpanded ? " pc-rail-expanded" : ""}${holdingWork || draggingFiles ? " pc-dropping" : ""}`}
      onDragEnter={onDragEnter}
      onDragOver={ev => { if (ev.dataTransfer.types.includes("Files")) ev.preventDefault(); }}
      onDragLeave={onDragLeave}
      onDrop={onDropFiles}
    >
      <input
        ref={singleInputRef}
        type="file"
        accept={SINGLE_ACCEPT}
        hidden
        onChange={ev => {
          void ingestFiles(fileInputToList(ev.currentTarget.files), "single");
          ev.currentTarget.value = "";
        }}
      />
      <input
        ref={fleetInputRef}
        type="file"
        accept={FLEET_ACCEPT}
        multiple
        hidden
        onChange={ev => {
          void ingestFiles(fileInputToList(ev.currentTarget.files), "fleet");
          ev.currentTarget.value = "";
        }}
      />

      {draggingFiles && (
        <div className="pc-drop-overlay" role="status" aria-live="polite">
          <div className="pc-drop-card">
            <FolderUp size={26} />
            <strong>Drop print files, spools.json, or a CSV log</strong>
            <span>Reads .gcode.3mf, .gcode, .stl, .zip, Bambu spools.json, and print logs locally</span>
          </div>
        </div>
      )}

      {!hasFleet ? (
        <div className="pc-solo-shell">
          {issue && <p className="banner banner-error" role="alert">{issue}</p>}
          {notice && <p className="pc-notice-bar" role="status">{notice}</p>}

          {section === "saved" ? (
            <div className="pc-saved-wrap">
              <div className="pc-saved-top">
                <button type="button" className="btn" onClick={() => setSection("calc")}>
                  Back to calculator
                </button>
                <OpenWorkFile label="Open saved PDF" onOpen={file => void openKeptOrUrl(file)} />
              </div>
              <SavedWork
                kind={printCostShops}
                detail={saved => saved.runs.length > 0
                  ? `${saved.runs.length} runs · ${saved.filaments.length} filaments`
                  : `${saved.single.grams} g ${saved.single.material} · ${formatMoney(calculatePrintCost(saved.single).total)}`}
                state={saved => formatShortDate(saved.updatedAt.slice(0, 10), true)}
                onOpen={saved => {
                  kept.show(saved);
                  setSection(saved.draft.runs.length > 0 || saved.draft.filaments.length > 0 ? "runs" : "calc");
                }}
              />
            </div>
          ) : (
            <SinglePrintBench
              single={workspace.single}
              thumbnailDataUrl={thumbnailDataUrl}
              hasFleet={false}
              onUpdate={updateSingle}
              onChooseSingleFile={() => singleInputRef.current?.click()}
              onTrySampleSingleFile={() => void trySampleSingleFile()}
              onChooseFleetFiles={() => fleetInputRef.current?.click()}
              onTrySampleFleetDrop={loadSampleFleetDrop}
              onAdjustStlFill={adjustStlFill}
            />
          )}

          <div className="pc-solo-foot">
            <span>3D printing cost calculator · USD · runs locally; uploaded files stay on your device.</span>
            <div className="pc-solo-foot-links">
              <a href="https://howmuchshouldichargefor.com/3d-prints">Selling price &amp; quote</a>
              <a href="https://howmuchshouldichargefor.com/3d-print-time-calculator">Print time schedule</a>
              <button type="button" onClick={() => setSection(section === "saved" ? "calc" : "saved")}>
                {section === "saved" ? "Calculator" : "Saved work"}
              </button>
              <OpenWorkFile label="Open PDF" onOpen={file => void openKeptOrUrl(file)} />
            </div>
          </div>
        </div>
      ) : (
        <div className="pc-app-shell">
          <nav
            className={`pc-rail${railExpanded ? " expanded" : ""}`}
            aria-label="Print shop navigation"
          >
            <div className="pc-rail-head">
              <button
                type="button"
                className="pc-rail-brand"
                title={railExpanded ? "Collapse sidebar" : "Expand Bomcad sidebar"}
                onClick={() => setRailExpanded(v => !v)}
              >
                <span className="pc-mark" aria-hidden="true">B</span>
                {railExpanded && (
                  <span className="pc-brand-text">
                    <strong>{workspace.shopName}</strong>
                    <small>Local Bomcad ledger</small>
                  </span>
                )}
              </button>
              {railExpanded && (
                <button
                  type="button"
                  className="icon-btn"
                  aria-label="Collapse sidebar"
                  onClick={() => setRailExpanded(false)}
                >
                  <PanelLeftClose size={15} />
                </button>
              )}
            </div>

            <div className="pc-rail-items">
              <button
                type="button"
                className={`pc-rail-btn${section === "calc" ? " active" : ""}`}
                title="Single-print calculator"
                aria-current={section === "calc" ? "page" : undefined}
                onClick={() => setSection("calc")}
              >
                <Calculator size={17} />
                {railExpanded && <span>Print Calculator</span>}
              </button>

              <button
                type="button"
                className={`pc-rail-btn${section === "runs" ? " active" : ""}`}
                title={`Print Runs (${workspace.runs.length})`}
                aria-current={section === "runs" ? "page" : undefined}
                onClick={() => setSection("runs")}
              >
                <ListChecks size={17} />
                {railExpanded && <span>Print Runs</span>}
                <span className="pc-rail-badge mono">{workspace.runs.length}</span>
              </button>

              <button
                type="button"
                className={`pc-rail-btn${section === "filaments" ? " active" : ""}`}
                title={`Filaments (${workspace.filaments.length})`}
                aria-current={section === "filaments" ? "page" : undefined}
                onClick={() => setSection("filaments")}
              >
                <Layers size={17} />
                {railExpanded && <span>Filaments</span>}
                <span className={`pc-rail-badge mono${unpricedCount > 0 ? " warn" : ""}`}>
                  {unpricedCount > 0 ? `${unpricedCount}$?` : workspace.filaments.length}
                </span>
              </button>

              <button
                type="button"
                className={`pc-rail-btn${section === "parts" ? " active" : ""}`}
                title={`Parts & Routings (${mappedParts.length})`}
                aria-current={section === "parts" ? "page" : undefined}
                onClick={() => setSection("parts")}
              >
                <FileSpreadsheet size={17} />
                {railExpanded && <span>Parts &amp; Routings</span>}
                {mappedParts.length > 0 && (
                  <span className="pc-rail-badge mono">{mappedParts.length}</span>
                )}
              </button>

              {railExpanded && (
                <>
                  <div className="pc-rail-divider">Books &amp; Files</div>
                  <button
                    type="button"
                    className={`pc-rail-btn${section === "spend" ? " active" : ""}`}
                    aria-current={section === "spend" ? "page" : undefined}
                    onClick={() => setSection("spend")}
                  >
                    <Receipt size={17} />
                    <span>Material Spend</span>
                  </button>
                  <button
                    type="button"
                    className={`pc-rail-btn${section === "saved" ? " active" : ""}`}
                    aria-current={section === "saved" ? "page" : undefined}
                    onClick={() => setSection("saved")}
                  >
                    <FolderClock size={17} />
                    <span>Saved Ledgers</span>
                  </button>
                </>
              )}
            </div>

            <div className="pc-rail-foot">
              {railExpanded ? (
                <div className="pc-rail-expanded-foot">
                  <button type="button" className="btn btn-primary" disabled={pdfBusy} onClick={() => void exportPdf()}>
                    <Download size={14} /> {pdfBusy ? "Preparing…" : "Save PDF"}
                  </button>
                  <button type="button" className="btn" onClick={() => void exportRunsCsv()}>
                    Export CSV
                  </button>
                  <ShareWork
                    link={activeShareLink}
                    title={printCostShops.title(workspace)}
                    subtitle={`${workspace.runs.length} runs · ${totalHours.toFixed(1)} hrs`}
                    noun={printCostShops.noun}
                    code={false}
                    codeOpen={shareOpen}
                    onCodeOpen={setShareOpen}
                  />
                </div>
              ) : (
                <button
                  type="button"
                  className="pc-rail-btn pc-rail-expand"
                  title="All of Bomcad — expand sidebar & workspace tools"
                  aria-label="Expand Bomcad sidebar"
                  onClick={() => setRailExpanded(true)}
                >
                  <LayoutGrid size={17} />
                </button>
              )}
            </div>
          </nav>

          <div className="pc-main-col">
            <header className="pc-topbar">
              <div className="pc-crumbs">
                <button type="button" className="btn-link" onClick={() => setSection("calc")}>
                  3D Print Cost
                </button>
                <ChevronRight size={13} aria-hidden="true" />
                <strong>{sectionLabel[section]}</strong>
              </div>
              <div className="pc-top-actions">
                <button type="button" className="btn" onClick={() => fleetInputRef.current?.click()}>
                  <FolderUp size={14} /> Drop files
                </button>
                <button type="button" className="btn" onClick={() => setMappingOpen(true)}>
                  <FileSpreadsheet size={14} /> Map filenames
                </button>
                <button
                  type="button"
                  className="btn btn-ghost"
                  onClick={() => setRailExpanded(v => !v)}
                >
                  {railExpanded ? "Compact rail" : "All of Bomcad ↗"}
                </button>
              </div>
            </header>

            {issue && <p className="banner banner-error pc-inline-banner" role="alert">{issue}</p>}
            {notice && (
              <div className="pc-notice-bar pc-inline-banner" role="status">
                <span>{notice}</span>
                <button type="button" className="btn-link" onClick={() => setNotice("")}>Dismiss</button>
              </div>
            )}

            <div className={`pc-stage${selectedFilament ? " with-inspector" : ""}`}>
              <div className="pc-content-scroll">
                {section === "calc" && (
                  <SinglePrintBench
                    single={workspace.single}
                    thumbnailDataUrl={thumbnailDataUrl}
                    hasFleet={true}
                    onUpdate={updateSingle}
                    onChooseSingleFile={() => singleInputRef.current?.click()}
                    onTrySampleSingleFile={() => void trySampleSingleFile()}
                    onChooseFleetFiles={() => fleetInputRef.current?.click()}
                    onTrySampleFleetDrop={loadSampleFleetDrop}
                    onAdjustStlFill={adjustStlFill}
                  />
                )}

                {section === "runs" && (
                  <>
                    <PrintHeroChart
                      workspace={workspace}
                      metric={metric}
                      onMetricChange={setMetric}
                      printerFilter={printerFilter}
                      onPrinterFilterChange={setPrinterFilter}
                      selectedFilamentId={selectedFilamentId}
                      onSelectFilament={id => setSelectedFilamentId(id)}
                    />

                    <section className="pc-table-section" aria-label="Logged print runs">
                      <div className="pc-table-head">
                        <h2>Print runs ({filteredRuns.length})</h2>
                        <div className="pc-table-tools">
                          {mappedParts.length === 0 && (
                            <button type="button" className="btn btn-ghost" onClick={() => setMappingOpen(true)}>
                              <Sparkles size={13} /> Map filenames to parts (2-col CSV)
                            </button>
                          )}
                          <button type="button" className="btn btn-ghost" onClick={() => void exportRunsCsv()}>
                            Export CSV
                          </button>
                        </div>
                      </div>
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Date</th>
                              <th>Filename</th>
                              <th className="num">Duration</th>
                              <th>Filament</th>
                              <th className="num">Material cost</th>
                              <th>Part / Routing</th>
                              <th className="pc-col-status">Status</th>
                            </tr>
                          </thead>
                          <tbody>
                            {filteredRuns.map(run => {
                              const fil = filById.get(run.filamentId);
                              const priced = Boolean(fil && fil.pricePerKg && fil.pricePerKg > 0);
                              const matCost = priced && fil ? (run.grams / 1000) * (fil.pricePerKg ?? 0) : null;
                              return (
                                <tr key={run.id}>
                                  <td className="mono pc-date-cell">{formatShortDate(run.date, false)}</td>
                                  <td>
                                    <div className="pc-run-file mono">{run.filename}</div>
                                    <div className="pc-run-printer">{printerById.get(run.printerId)?.name ?? run.printerId}</div>
                                  </td>
                                  <td className="num mono pc-dur-cell">{formatDurationMinutes(run.durationMinutes)}</td>
                                  <td>
                                    {fil ? (
                                      <button
                                        type="button"
                                        className="pc-inline-fil"
                                        onClick={() => setSelectedFilamentId(fil.id)}
                                      >
                                        <span className="pc-swatch" style={{ background: fil.color }} />
                                        <span>{fil.label}</span>
                                        <span className="pc-fil-grams mono">{Math.round(run.grams)} g</span>
                                      </button>
                                    ) : (
                                      <span className="mono">{Math.round(run.grams)} g</span>
                                    )}
                                  </td>
                                  <td className="num">
                                    {matCost !== null ? (
                                      <button
                                        type="button"
                                        className="pc-cost-cell mono"
                                        onClick={() => fil && setSelectedFilamentId(fil.id)}
                                      >
                                        {formatMoney(matCost)}
                                      </button>
                                    ) : (
                                      <button
                                        type="button"
                                        className="pc-price-cta"
                                        onClick={() => fil && setSelectedFilamentId(fil.id)}
                                      >
                                        + $ / URL
                                      </button>
                                    )}
                                  </td>
                                  <td>
                                    {run.partId ? (
                                      <button
                                        type="button"
                                        className="pc-mapped-pill"
                                        onClick={() => setSection("parts")}
                                      >
                                        <strong className="mono">{run.partId}</strong>
                                        <span>{run.routingOp || "Op 10"}</span>
                                      </button>
                                    ) : (
                                      <button
                                        type="button"
                                        className="pc-map-cta"
                                        onClick={() => setMappingOpen(true)}
                                      >
                                        Map →
                                      </button>
                                    )}
                                  </td>
                                  <td className="pc-col-status">
                                    <span className={`pc-status ${run.status}`}>{runStatusLabel(run.status)}</span>
                                  </td>
                                </tr>
                              );
                            })}
                          </tbody>
                        </table>
                      </div>
                    </section>
                  </>
                )}

                {section === "filaments" && (
                  <section className="pc-table-section" aria-label="Imported filaments">
                    <div className="pc-table-head">
                      <div>
                        <h2>Filaments ({workspace.filaments.length})</h2>
                      </div>
                      <button type="button" className="btn" onClick={() => fleetInputRef.current?.click()}>
                        <FolderUp size={14} /> Import spools.json
                      </button>
                    </div>
                    <div className="table-wrap">
                      <table className="data-table">
                        <thead>
                          <tr>
                            <th>Filament</th>
                            <th>Polymer / Series</th>
                            <th className="num">Used</th>
                            <th className="num">Spool left</th>
                            <th className="num">Price / kg</th>
                            <th>Product URL</th>
                            <th />
                          </tr>
                        </thead>
                        <tbody>
                          {workspace.filaments.map(fil => {
                            const priced = fil.pricePerKg !== null && fil.pricePerKg > 0;
                            return (
                              <tr
                                key={fil.id}
                                className={selectedFilamentId === fil.id ? "active-row" : undefined}
                                onClick={() => setSelectedFilamentId(fil.id)}
                              >
                                <td>
                                  <div className="pc-fil-title-cell">
                                    <span className="pc-swatch" style={{ background: fil.color }} />
                                    <div>
                                      <strong>{fil.label}</strong>
                                      <div className="pc-sub-meta mono">
                                        {fil.id}{fil.amsSlot ? ` · ${fil.amsSlot}` : ""}
                                        <span className="pc-fil-mobile-price">
                                          {priced ? ` · ${formatMoney(fil.pricePerKg ?? 0)}/kg` : " · + $ / URL"}
                                        </span>
                                      </div>
                                    </div>
                                  </div>
                                </td>
                                <td>
                                  <div>{fil.material}</div>
                                  <div className="pc-sub-meta">{fil.series}</div>
                                </td>
                                <td className="num mono">{(fil.usedGrams / 1000).toFixed(2)} kg</td>
                                <td className="num mono">{fil.remainPercent}%</td>
                                <td className="num">
                                  {priced ? (
                                    <strong className="mono">{formatMoney(fil.pricePerKg ?? 0)}</strong>
                                  ) : (
                                    <span className="pc-price-cta">+ Add $</span>
                                  )}
                                </td>
                                <td>
                                  {fil.productName ? (
                                    <span className="pc-linked-mini"><Link2 size={12} /> {fil.productName}</span>
                                  ) : (
                                    <span className="pc-sub-meta">Paste URL in Inspector →</span>
                                  )}
                                </td>
                                <td className="num">
                                  <button
                                    type="button"
                                    className="btn btn-ghost"
                                    onClick={ev => {
                                      ev.stopPropagation();
                                      setSelectedFilamentId(fil.id);
                                    }}
                                  >
                                    Inspect
                                  </button>
                                </td>
                              </tr>
                            );
                          })}
                        </tbody>
                      </table>
                    </div>
                  </section>
                )}

                {section === "parts" && (
                  <section className="pc-table-section" aria-label="Mapped parts and routings">
                    <div className="pc-table-head">
                      <h2>Parts &amp; Routings ({mappedParts.length})</h2>
                      <button type="button" className="btn btn-primary" onClick={() => setMappingOpen(true)}>
                        <FileSpreadsheet size={14} /> Edit 2-column mapping
                      </button>
                    </div>
                    {mappedParts.length === 0 ? (
                      <div className="pc-empty-box">
                        <h3>Connect print filenames to Part numbers &amp; Routing setup times</h3>
                        <p>Upload a 2-column spreadsheet (<code>filename, part_id</code>) or paste rows from Excel to compute unit material + machine + setup cost per part.</p>
                        <button type="button" className="btn btn-primary" onClick={() => setMappingOpen(true)}>
                          <FileSpreadsheet size={14} /> Open filename mapper
                        </button>
                      </div>
                    ) : (
                      <div className="table-wrap">
                        <table className="data-table">
                          <thead>
                            <tr>
                              <th>Part</th>
                              <th>Routing operation</th>
                              <th className="num">Runs</th>
                              <th className="num">Avg run / Setup</th>
                              <th className="num">Material</th>
                              <th className="num">Machine + Setup</th>
                              <th className="num">Unit cost</th>
                            </tr>
                          </thead>
                          <tbody>
                            {mappedParts.map(part => (
                              <tr key={`${part.partId}-${part.routingOp}`}>
                                <td>
                                  <strong className="mono">{part.partId}</strong>
                                  <div className="pc-sub-meta">{part.partName}</div>
                                </td>
                                <td>
                                  <div>{part.routingOp}</div>
                                  <div className="pc-sub-meta">{part.printerName}</div>
                                </td>
                                <td className="num mono">{part.runCount}</td>
                                <td className="num mono">
                                  {formatDurationMinutes(part.avgRunMinutes)} / {part.setupMinutes}m
                                </td>
                                <td className="num mono">
                                  {formatMoney(part.materialCost)}
                                  {part.hasUnpricedFilament && <span className="pc-est-tag"> est</span>}
                                </td>
                                <td className="num mono">{formatMoney(part.machineAndSetupCost)}</td>
                                <td className="num mono"><strong>{formatMoney(part.unitCost)}</strong></td>
                              </tr>
                            ))}
                          </tbody>
                        </table>
                      </div>
                    )}
                  </section>
                )}

                {section === "spend" && (
                  <section className="pc-table-section" aria-label="Material spend breakdown">
                    <div className="pc-table-head">
                      <h2>Material spend by polymer</h2>
                      <button type="button" className="btn" onClick={() => setSection("filaments")}>
                        Edit filament prices
                      </button>
                    </div>
                    <div className="pc-spend-cards">
                      {polymers.map(poly => (
                        <div key={poly.material} className="pc-spend-card">
                          <span className="pc-spend-kicker">{poly.material}</span>
                          <strong className="mono">
                            {poly.priced ? `${formatMoney(poly.monthlyAvg)}/mo` : "Add $/kg"}
                          </strong>
                          <span>
                            {poly.priced
                              ? `${formatMoney(poly.weeklyAvg)}/wk · ${(poly.grams / 1000).toFixed(2)} kg logged`
                              : `${(poly.grams / 1000).toFixed(2)} kg logged · click a filament to price`}
                          </span>
                        </div>
                      ))}
                    </div>
                  </section>
                )}

                {section === "saved" && (
                  <section className="pc-table-section" aria-label="Saved print ledgers">
                    <div className="pc-table-head">
                      <h2>Saved ledgers on this device</h2>
                      <div className="pc-table-tools">
                        <button
                          type="button"
                          className="btn"
                          onClick={() => {
                            kept.show(newWork(printCostShops, blankPrintCostWorkspace()));
                            setSelectedFilamentId(null);
                            setRailExpanded(false);
                            setSection("calc");
                          }}
                        >
                          <Plus size={14} /> New blank calculator
                        </button>
                        <OpenWorkFile label="Open PDF" onOpen={file => void openKeptOrUrl(file)} />
                      </div>
                    </div>
                    <SavedWork
                      kind={printCostShops}
                      detail={saved => `${saved.runs.length} runs · ${saved.filaments.length} filaments`}
                      state={saved => formatShortDate(saved.updatedAt.slice(0, 10), true)}
                      onOpen={saved => {
                        kept.show(saved);
                        setSection(saved.draft.runs.length > 0 ? "runs" : "calc");
                      }}
                    />
                  </section>
                )}

                <footer className="pc-workspace-handoff">
                  <div>
                    <strong>Ready to keep this in a live Bomcad company?</strong>
                    <p>Carry {workspace.printers.length} printer{workspace.printers.length === 1 ? "" : "s"}, {workspace.filaments.length} filament{workspace.filaments.length === 1 ? "" : "s"}, and {mappedParts.length} mapped part{mappedParts.length === 1 ? "" : "s"} straight into Bomcad Shop &amp; Materials.</p>
                  </div>
                  <div className="pc-handoff-actions">
                    <OpenInWorkspace kind={printCostShops} work={work} />
                    <button
                      type="button"
                      className="btn btn-ghost"
                      onClick={() => {
                        kept.show(newWork(printCostShops, blankPrintCostWorkspace()));
                        setSelectedFilamentId(null);
                        setRailExpanded(false);
                        setSection("calc");
                        setNotice("");
                      }}
                    >
                      <Trash2 size={14} /> Start fresh
                    </button>
                  </div>
                </footer>
              </div>

              {selectedFilament && (
                <FilamentInspector
                  filament={selectedFilament}
                  allowServerFetch={allowServerFetch}
                  onClose={() => setSelectedFilamentId(null)}
                  onChange={updateFilament}
                  onUseInCalculator={useFilamentInCalculator}
                />
              )}
            </div>
          </div>
        </div>
      )}

      {mappingOpen && (
        <PartMappingDrawer
          open={mappingOpen}
          workspace={workspace}
          onClose={() => setMappingOpen(false)}
          onApply={applyMappings}
        />
      )}
    </div>
  );
}
