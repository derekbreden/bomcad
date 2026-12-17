import { useEffect, useCallback, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { ArrowRight, Columns3, Download, GitBranch } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink } from "../../components/RecordLink";
import { countOf, formatMoney, formatSignedMoney, triggerBlobDownload } from "../../lib/format";
import sunpulse from "../../data/sunpulse.json";
import { inBrowserSample } from "../../lib/browserSample";
import { emitNavHints } from "../../lib/navHints";
import { useAppState } from "../../state/AppStateContext";
import type { BomLineRecord, BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, effectiveOn, materialBasis, materialCost, stillValid, type BomExplosionLine, type BuildData } from "./buildPlan";
import { nextRevisionLabel, proposalKey, type ChangeProposal } from "./ecoDraft";
import { findCadFileForPart, isCadModelFilename, isEngineeringVaultFile } from "./partFiles";
import type { LayoutRecord } from "./layoutRecord";
import { PlateBrief } from "./plate/PlateFiles";
import { PlateStudio, plateLine } from "./plate/PlateStudio";
import { cuttingProblem, plateKey, size, summarize, title, type PlateProposal } from "./plate/drawing";
import { LinkedModelSpacing } from "./ModelSpacing";
import { materialCatalog, type BuildPart } from "../operations/buildMaterials";
import { BatchComparison } from "./BatchComparison";
import { batchPlan, initialSizes, type BatchSources } from "./batchOptions";
import { batchPrice, batchSize, quoteStudyKey, type PriceChoice, type QuoteStudy } from "./quoteStudy";
import { StudyPricing } from "./StudyPricing";
import { SupplierQuotePreview } from "./SupplierQuotePreview";
import { changeIdentity, StudyReview, useRestoredStudy } from "../issues/StudyReview";
import { fitProblem } from "../issues/engineeringReview";
import type { MachineTime } from "./machineTime";
import "./changeStudy.css";

const supplierQuote = "#supplier-quote";

export const monitorMountExample = {
  bom: "BOM-SP-UNIT-01",
  component: "SP-CLAMP-01",
  solid: "SP-CLAMP-01 Mount",
  units: 20,
};

type Props = {
  bom: BomRecord;
  data: BuildData;
  sources: BatchSources;
  selected?: string;
  initialMovingSolid?: string;
  components: BomLineRecord[];
  buildQty: number;
  canDraft: boolean;
  canQuote: boolean;
  onClose: () => void;
  onDraft: () => void;
};

export function changeableLines(bom: BomRecord, date: string) {
  return bom.lines.filter(line => !line.is_by_product && !line.is_optional && effectiveOn(line, date) && Number(line.qty_per) > 0);
}

function replacements(bom: BomRecord, line: BomLineRecord, data: BuildData) {
  const blocked = new Set(bom.lines.filter(row => stillValid(row, data.date)).map(row => row.component_item_id));
  blocked.add(bom.parent_item_id);
  const ancestors = new Set([bom.parent_item_id]);
  for (const id of ancestors) {
    for (const parent of data.bomByParent.values()) {
      if (parent.lines.some(row => row.component_item_id === id && stillValid(row, data.date))) ancestors.add(parent.parent_item_id);
    }
  }
  const choices: ItemRecord[] = [];
  for (const [key, item] of data.itemById) {
    if (key !== item.id || blocked.has(key) || ancestors.has(key)) continue;
    if (item.company && item.company !== bom.company) continue;
    if (item.base_unit?.toLowerCase() === line.unit?.toLowerCase()) choices.push(item);
  }
  return choices.sort((a, b) => a.id.localeCompare(b.id));
}

function useParents(id: string, company: string) {
  const { activeTenant, liveAuthenticated } = useAppState();
  return useQuery({
    queryKey: ["item-where-used", activeTenant, id, company],
    queryFn: () => bomcadApi.getItemWhereUsed(activeTenant, id, company),
    enabled: liveAuthenticated,
    retry: false,
  });
}

function useOrderImpact(bom: BomRecord, component: string) {
  const uses = useParents(component, bom.company);
  const higher = useParents(bom.parent_item_id, bom.company);
  const current = uses.data?.parents?.find(row => row.bom_id === bom.id && row.depth === 1);
  const rows = current && higher.data?.parents ? [current, ...higher.data.parents] : [];
  const work = [...new Set(rows.flatMap(row => row.open_work_order_ids ?? []))];
  const sales = [...new Set(rows.flatMap(row => row.open_sales_order_ids ?? []))];
  const incomplete = rows.filter(row => row.open_work_orders > (row.open_work_order_ids?.length ?? 0) ||
    row.open_sales_orders > (row.open_sales_order_ids?.length ?? 0));
  const loading = uses.isLoading || higher.isLoading;
  const failed = !rows.length || uses.isError || higher.isError;
  const message = loading ? "Checking open orders…" : failed ? "Couldn’t check open orders for this assembly."
    : incomplete.length ? "Some order references are unavailable. " + [...new Set(incomplete.map(row =>
      row.parent_part_id + " · " + countOf(row.open_work_orders, "work order") + " · " + countOf(row.open_sales_orders, "sales order"),
    ))].join(". ")
    : work.length + sales.length === 0 ? "No open work or sales orders for this assembly or its parents."
    : countOf(work.length, "work order") + " · " + countOf(sales.length, "sales order");
  return { message, work, sales, loading };
}

function cost(value: number | null) {
  return value === null ? "Cost pending" : formatMoney(value);
}

function changes(current: BomExplosionLine[], proposed: BomExplosionLine[], selection?: Map<string, BuildPart>) {
  const before = new Map(current.map(row => [row.key, row]));
  const after = new Map(proposed.map(row => [row.key, row]));
  return [...new Set([...before.keys(), ...after.keys()])].flatMap(key => {
    const was = before.get(key);
    const now = after.get(key);
    const line = now ?? was!;
    const part = now && selection?.get(now.id);
    if (was?.requiredQty === now?.requiredQty && !part?.replenish) return [];
    const short = selection ? part?.shortage ?? 0 : line.shortageQty;
    const keep = part && part.replenish > part.shortage ? part.replenish : 0;
    const status = !now ? "Removed" : selection && !part ? "In assembly" :
      !selection && !now.stock ? "Stock unknown" : part?.make ? "Make " + part.make :
      short > 0 ? "Short " + short : keep ? "Uses reserve" : "Covered";
    return [{
      line, before: was?.requiredQty ?? 0, after: now?.requiredQty ?? 0,
      status, keep, detail: status + (keep ? " · " + keep + " to keep reserve" : ""), short: !!now && (short > 0 || keep > 0),
    }];
  });
}

const describe = (id: string, data: BuildData) => {
  const name = data.itemById.get(id)?.name;
  return name && name !== id ? id + " · " + name : id;
};

export function ChangeStudy({ bom, selected, initialMovingSolid, data: input, sources, components, buildQty, canDraft, canQuote, onClose, onDraft }: Props) {
  const { activeTenant, activeTenantObj, liveAuthenticated, navigate } = useAppState();
  const client = useQueryClient();
  const data = useMemo(() => {
    const catalog = materialCatalog(bom.company, bom.plant_id, input.date, sources.items, sources.boms);
    return { ...input, itemById: catalog.items, bomByParent: catalog.children };
  }, [input, sources.items, sources.boms, bom.company, bom.plant_id]);
  const returned = useRestoredStudy(activeTenant, bom.company, bom.id);
  const [proposal] = useState(() => client.getQueryData<PlateProposal>(plateKey(activeTenant, bom.company, bom.id)));
  useEffect(() => {
    client.removeQueries({ queryKey: plateKey(activeTenant, bom.company, bom.id) });
  }, [client, activeTenant, bom.company, bom.id]);
  const restored = !proposal && returned && returned.fromRevision === bom.revision &&
    components.some(line => line.component_item_id === returned.currentPart) ? returned : undefined;
  const [source, setSource] = useState(() => Math.max(0,
    components.findIndex(line => line.component_item_id === (restored?.currentPart ?? proposal?.component ?? selected))));
  const original = components[source] ?? components[0];
  const part = original.component_item_id;
  const [substitute, setSubstitute] = useState(restored?.proposedPart ?? "");
  const [quoteMode, setQuoteMode] = useState(false);
  const [enteredQty, setEnteredQty] = useState(restored?.proposedQty);
  const [batch, setBatch] = useState(String(restored?.quantity ?? proposal?.quantity ?? buildQty));
  const [comparing, setComparing] = useState(false);
  const [sizes, setSizes] = useState<string[]>();
  const [time, setTime] = useState<MachineTime | undefined>(restored?.machineTime);
  const [allowance, setAllowance] = useState(restored?.machineTime?.fixedCost ?? restored?.additionalBatchCost ?? "");
  const feedback = restored?.feedback;
  const [revision, setRevision] = useState(feedback && restored ? nextRevisionLabel(restored.toRevision) :
    restored?.toRevision ?? nextRevisionLabel(bom.revision || ""));
  const [drawing, setDrawing] = useState(proposal ? { plate: proposal.plate, component: proposal.component }
    : restored?.plate ? { plate: restored.plate, component: restored.currentPart } : undefined);
  const plate = drawing?.plate;
  const [editingPlate, editPlate] = useState(() => !!restored?.openPlate && !!restored?.plate);
  const [measurement, setReading] = useState<string | null>(restored?.measurement ?? "");
  const [layout, setLayout] = useState(restored?.layout);
  const setMeasurement = useCallback((text: string | null, record?: LayoutRecord) => {
    setReading(text);
    setLayout(record);
  }, []);
  const [note, setNote] = useState(restored?.reason ?? "");
  const [price, setPrice] = useState<PriceChoice | undefined>(() => {
    if (restored?.targetMargin != null) return { by: "margin", value: String(restored.targetMargin) };
    return restored?.unitPrice ? { by: "unit", value: restored.unitPrice } : undefined;
  });
  const [ticket, setTicket] = useState<{ identity: string; id: string }>();
  const alternatives = useMemo(() => replacements(bom, original, data), [bom, original, data]);
  const target = alternatives.find(item => item.id === substitute)?.id ?? part;
  const qty = enteredQty ?? String(original.qty_per);
  const newQty = Number(qty);
  const requested = batchSize(batch) ?? 0;
  const validBatch = requested > 0;
  const validQty = (original.fixed_qty ? /^\d*\.?\d{0,4}$/ : /^\d*\.?\d{0,6}$/).test(qty) && newQty > 0 && newQty <= 1000000;
  const unavailable = !!substitute && target !== substitute;
  const valid = validBatch && validQty && !unavailable;
  const replaced = target !== part;
  const changed = replaced || newQty !== Number(original.qty_per);
  const ambiguous = bom.lines.filter(line => line.component_item_id === part && stillValid(line, data.date)).length > 1;
  const current = useMemo(() => buildPlan(bom, validBatch ? requested : buildQty, data), [bom, validBatch, requested, buildQty, data]);
  const projected = useMemo(() => valid && changed ? buildPlan({
    ...bom, lines: bom.lines.map(line => line === original
      ? { ...line, component_item_id: target, qty_per: qty } : line),
  }, requested, data) : current, [valid, changed, bom, original, target, qty, requested, data, current]);
  const currentCost = materialCost(current.lines);
  const revisedCost = materialCost(projected.lines);
  const delta = currentCost !== null && revisedCost !== null ? formatSignedMoney(revisedCost - currentCost) : "Cost pending";
  const impact = useOrderImpact(bom, part);
  const basis = original.fixed_qty ? "per batch" : Number(bom.base_qty) === 1 ? "per assembly" : "per " + bom.base_qty + " assemblies";
  const sizing = useMemo(() => ({
    company: bom.company, bomId: bom.id, plant: bom.plant_id, fromRevision: bom.revision, partId: bom.parent_item_id,
    quantity: requested || buildQty, effectiveDate: data.date, components: projected.components,
    evidence: { basis, currentPart: part, proposedPart: target, currentQty: String(original.qty_per), proposedQty: qty, unit: original.unit },
  }), [bom, requested, buildQty, data.date, projected, part, target, original, qty, basis]);
  const plan = useMemo(() => batchPlan(sizing, sources), [sizing, sources]);
  const selection = useMemo(() => valid ? plan.selected() : undefined, [valid, plan]);
  const lines = useMemo(() => changes(current.lines, projected.lines, selection), [current, projected, selection]);
  const revisionOk = Boolean(revision.trim()) && revision.trim().toLowerCase() !== bom.revision?.trim().toLowerCase() &&
    !(feedback && revision.trim().toLowerCase() === restored?.toRevision.trim().toLowerCase());
  const allowPlate = !changed && !ambiguous && plateLine(bom, original, data.date);
  const plateProblem = plate && (cuttingProblem(plate) || (!allowPlate || !plate.material ||
    drawing?.component !== part ? "Choose one matching plate blank per assembly." : undefined));
  const proposed = changed || !!measurement || !!note.trim() || !!plate;
  const canUseStudy = valid && !plateProblem && revisionOk && measurement !== null && proposed && !impact.loading;
  const files = useQuery({
    queryKey: ["tenant-files", activeTenant],
    queryFn: () => bomcadApi.listTenantFiles(activeTenant),
    enabled: liveAuthenticated,
    retry: false,
  });
  const model = findCadFileForPart({
    id: bom.parent_item_id, revision: bom.revision, cadFileName: data.itemById.get(bom.parent_item_id)?.cad_file,
  }, (files.data?.files ?? []).filter(file => (!file.company || file.company === bom.company) &&
    isEngineeringVaultFile(file) && isCadModelFilename(file.filename)));
  const pair = model?.sha256 === sunpulse.files.files[0].sha256 && bom.id === "BOM-SP-UNIT-01" &&
    Number(bom.base_qty) === 1 && !original.fixed_qty && part === "SP-CORE-01" && !replaced &&
    Number(original.qty_per) === 1 && newQty === 2 && !unavailable;
  const change = plate ? "Machine " + part + " · " + title(plate) : changed ? (replaced ? "Replace " + part + " with " + target : "Revise " + part)
    + " · " + original.qty_per + " → " + qty + " " + original.unit + " " + basis : "";
  const heading = bom.parent_item_id + " · Rev " + (bom.revision || "—") + " → " + revision.trim();
  const pricing = "Materials for " + countOf(requested, "unit") + " · " + cost(currentCost) + " → " + cost(revisedCost)
    + (currentCost === null || revisedCost === null ? "" : " (" + delta + ")");
  const orderList = [impact.message, ...impact.work, ...impact.sales].join(" · ");
  const shortages = lines.filter(row => row.short || row.status === "Stock unknown")
    .map(row => row.line.id + " · " + row.detail).join(", ");
  const summary = [note.trim(), change, plate && summarize(plate), measurement, pricing, orderList].filter(Boolean);
  const location = [bom.plant_id, bom.alt_bom ? "Alt " + bom.alt_bom : "", data.date].filter(Boolean).join(" · ");
  const assembly = data.itemById.get(bom.parent_item_id);
  const partName = assembly?.name?.trim() || bom.parent_item_id;
  const name = data.itemById.get(target)?.name?.trim() || target;
  const qtyLabel = original.unit?.toLowerCase() === "ea" ? qty : qty + " " + original.unit;
  const suggested = [partName, "Proposed revision " + revision.trim(),
    plate && ["Drawing " + title(plate), size(plate), plate.material].join(" · "),
    changed && name + " (" + qtyLabel + " " + basis + ")"].filter(Boolean).join(" · ");
  const [wording, setWording] = useState(() => restored?.description === suggested ? undefined : restored?.description);
  const terms = batchPrice(revisedCost, requested, canQuote ? allowance : "", canQuote ? assembly?.default_sell_price : undefined, price, canQuote ? time : undefined);
  const fields = canQuote ? { pricing: terms, costKnown: revisedCost !== null, choice: price, onPrice: setPrice,
    allowance, onAllowance: setAllowance, quantity: requested, time, onTime: setTime } : undefined;
  const study: QuoteStudy = {
    ...sizing, tenant: activeTenant, partName, unit: assembly?.base_unit || "ea", toRevision: revision.trim(),
    change: change || (measurement ? "Check model clearance" : heading),
    description: (wording ?? suggested).trim(),
    currentMaterialCost: currentCost, materialCost: revisedCost, targetMargin: terms.targetMargin,
    materialBasis: materialBasis(projected.lines),
    unitPrice: terms.unitPrice,
    ...(terms.machine ? { machineTime: terms.machine.estimate } : {}),
    ...(terms.extra || terms.machine ? { additionalBatchCost: terms.extra!.toFixed(2) } : {}),
    evidence: {
      revisionOf: restored?.revisionOf, repeatRequest: restored?.repeatRequest,
      ...sizing.evidence, effectiveDate: data.date, reason: note.trim(), measurement: measurement ?? "", layout, plate,
      shortages, orderImpact: impact.message, workOrders: impact.work, salesOrders: impact.sales,
    },
  };
  const identity = changeIdentity(study);
  const setTicketId = useCallback((id?: string) => {
    setTicket(current => id ? (current?.id === id && current.identity === identity ? current : { id, identity }) : undefined);
  }, [identity]);
  const needsFit = !!feedback && !!restored?.layout?.pair && pair && (!layout?.pair || !!fitProblem(study));
  const showOptions = valid && !(ambiguous && changed) && comparing;
  const ready = canUseStudy && !(ambiguous && changed) && !needsFit;
  const canTransfer = ready && !!study.description && !!study.unitPrice && terms.extra !== null;
  function selectBatch(value: string) {
    setBatch(value);
    setComparing(false);
  }

  function draftQuote(batches?: QuoteStudy[]) {
    if (!canQuote || !canTransfer) return;
    client.setQueryData(quoteStudyKey(activeTenant, bom.company), batches ? { batches } :
      ticket?.identity === identity ? { ...study, ticketId: ticket.id } : study);
    emitNavHints({ "bomcad.quotes.start": "change" });
    navigate("ops.quotes");
  }

  function saveBrief() {
    const text = [
      activeTenantObj?.legal_name, "Proposed engineering change", heading, location, "",
      ...summary, "",
      ...(canQuote && terms.total !== null && terms.extra !== null ? [
        ...(terms.machine ? ["Machining · " + terms.machine.minutes + " min · " + formatMoney(terms.machine.charge)] : []),
        ...(Number(allowance) ? ["Fixed cost per batch · " + formatMoney(allowance)] : []),
        study.description, countOf(requested, "unit") + " × " + formatMoney(study.unitPrice) + " = " + formatMoney(terms.total),
        terms.margin === null ? "Margin pending" : (terms.extra ? "After costs · " : "After materials · ") + terms.margin.toFixed(1) + "%", "",
      ] : []),
      ...lines.map(row => [row.line.id, row.line.plantId, row.before + " → " + row.after + " " + row.line.unit,
        row.detail].join(" · ")),
    ].join("\n");
    triggerBlobDownload(new Blob([text], { type: "text/plain;charset=utf-8" }),
      "Change-" + bom.parent_item_id.replace(/[^a-z0-9_-]/gi, "-") + ".txt");
  }

  function draftEco() {
    if (!canDraft || !ready || plate) return;
    const proposal: ChangeProposal = {
      title: changed ? change : "Revise " + bom.parent_item_id,
      reason: [location, ...summary, shortages].filter(Boolean).join(". "),
      effectiveDate: data.date,
      toRevision: revision.trim(),
      redline: changed ? {
        action: replaced ? "replace_part" : "change_qty", part_id: part, replacement_part_id: replaced ? target : "",
        qty_per: qty, unit: original.unit, note: change,
      } : undefined,
    };
    client.setQueryData(proposalKey(activeTenant, bom.company, bom.parent_item_id, bom.revision ?? ""), proposal);
    onDraft();
  }

  const openBracket = !quoteMode && !pair && part === selected && !changed ? initialMovingSolid : undefined;
  const clearance = model && !plate ? <LinkedModelSpacing key={[model.file_id, source, target, qty].join("/")} file={model}
    pair={pair} initialMovingSolid={openBracket}
    recorded={measurement || undefined} saved={layout} onChange={setMeasurement} /> : null;
  const briefWithMaterials = !!(openBracket && clearance);
  const briefAction = <button type="button" className="btn study-save" disabled={!canUseStudy} onClick={saveBrief}
    title="Save brief" aria-label="Save brief">
    <Download size={14} /><span>Save brief</span>
  </button>;

  return (
    <DrawerModal open title="Preview change" subtitle={[describe(bom.parent_item_id, data), location].join(" · ")}
      width="lg" onClose={onClose} footer={quoteMode ? undefined : showOptions ? <>
        <button className="btn" type="button" onClick={() => setComparing(false)}>Keep {countOf(requested, "unit")}</button>
      </> : <>
        {!briefWithMaterials && briefAction}
        {inBrowserSample && <a className="btn" target="_blank" rel="noreferrer" href="../?studio=bom&start=change#get">Use my own parts</a>}
        {canDraft && !plate && <button type="button" className={canQuote ? "btn" : "btn btn-primary"} disabled={!ready}
          onClick={draftEco}><GitBranch size={14} /> Draft ECO</button>}
        {canQuote && !feedback && <button type="button" className="btn btn-primary study-quote" disabled={!canTransfer}
          onClick={() => draftQuote()}>Draft quote <ArrowRight size={14} /></button>}
        {feedback && <button type="button" className="btn btn-primary" onClick={() =>
          document.getElementById("study-decision")?.scrollIntoView({block:"end"})}>
          {needsFit ? "Check fit" : "Review changes"} <ArrowRight size={14}/></button>}
      </>}>
      <div className="change-study">
        {!proposal && returned && !restored && <p role="alert">The BOM or original component changed. Review the current revision before proposing another change.</p>}
        {feedback && restored && <section className="review-return" aria-label="Requested correction">
          <strong>{restored.ticketId} · Rev {restored.toRevision} · {feedback.by}</strong>
          <p>{feedback.note}</p>
          {restored.measurement && <small>{restored.measurement}</small>}
        </section>}
        <div className="study-fields">
          <label>Batch size
            <input className="input" type="number" aria-label="Study batch" min="1" max="100000" step="1"
              value={batch} onChange={event => { selectBatch(event.target.value); setSizes(undefined); }} />
          </label>
          <label>Current revision
            <strong>{bom.revision || "Unassigned"}</strong>
          </label>
          <label>New revision
            <input className="input" aria-label="New revision" value={revision} onChange={event => setRevision(event.target.value)} />
          </label>
        </div>
        {openBracket && clearance}
        <div className="study-components">
          <label>Current component
            <select className="select" aria-label="Current component" value={source} disabled={!!plate}
              onChange={event => {
                setSource(Number(event.target.value)); setEnteredQty(undefined); setSubstitute(""); setMeasurement(""); setQuoteMode(false);
              }}>
              {components.map((line, index) => <option key={index} value={index}>
                {describe(line.component_item_id, data)}{line.fixed_qty ? " · Per batch" : ""}
                {line.operation_seq ? " · Op " + line.operation_seq : ""}
              </option>)}
            </select>
          </label>
          <label>Quantity {basis}
            <strong>{original.qty_per} {original.unit}{original.fixed_qty ? " including waste" : ""}</strong>
          </label>
          <label>Proposed component
            <select className="select" aria-label="Proposed component" disabled={!!plate} value={quoteMode ? supplierQuote : unavailable ? "" : target}
              onChange={event => {
                if (event.target.value === supplierQuote) {
                  setQuoteMode(true);
                  setComparing(false);
                  return;
                }
                setQuoteMode(false);
                setSubstitute(event.target.value);
                setMeasurement("");
              }}>
              {unavailable && <option disabled value="">Choose a component</option>}
              <option value={part}>{describe(part, data)}</option>
              {alternatives.map(item => <option key={item.id} value={item.id}>{describe(item.id, data)}</option>)}
              {inBrowserSample && !ambiguous && <option value={supplierQuote}>Enter a supplier quote…</option>}
            </select>
          </label>
          <div className="study-quantity">
            <label htmlFor="study-qty">Proposed quantity</label>
            <input className="input" id="study-qty" disabled={!!plate} type="number" step="any" min="0" value={qty}
              onChange={event => { setEnteredQty(event.target.value); setMeasurement(""); }} />
            <button type="button" className="btn" aria-label="Increase proposed quantity by one" disabled={!!plate || newQty + 1 > 1000000}
              onClick={() => { setEnteredQty(String(Number((newQty + 1).toFixed(6)))); setMeasurement(""); }}>+1</button>
          </div>
        </div>
        {quoteMode && <>
          {!validBatch && <p role="alert">Choose 1 to 100,000 whole assemblies.</p>}
          {!validQty && <p role="alert">Enter a positive proposed quantity.</p>}
          <SupplierQuotePreview bom={bom} replacedLine={original} units={requested} proposedQty={qty}
            quantityReady={validBatch && validQty} data={data} currentCost={currentCost} />
        </>}
        {!quoteMode && <>
        {plate && validBatch && <PlateBrief plate={plate} job={{ qty: requested, label: heading + " · " + part }}/>}
        {(allowPlate || plate) && !layout && !measurement && <div className="plate-line">
          <button type="button" className="btn-link" disabled={!validBatch} onClick={() => editPlate(true)}>
            {plate ? "Edit plate" : "Design a mounting plate"}</button>
          {plate && <button type="button" className="btn-link" onClick={() => {
            setDrawing(undefined); setWording(undefined);
          }}>Remove drawing</button>}
        </div>}
        {editingPlate && <PlateStudio initial={plate} quantity={requested}
          onClose={() => editPlate(false)} onApply={value => {
            setDrawing({ plate: value, component: drawing?.component ?? part }); setWording(undefined); editPlate(false);
          }}/>}
        {plateProblem && <p role="alert">{plateProblem}</p>}
        {!validBatch && <p role="alert">Choose 1 to 100,000 whole assemblies.</p>}
        {unavailable && <p role="alert">{substitute} is no longer an available replacement. Choose another component.</p>}
        {!validQty && <p role="alert">Enter a positive quantity up to 1,000,000 with at most {original.fixed_qty ? "four" : "six"} decimal places.</p>}
        {!revisionOk && <p role="alert">Give the proposed revision a different name.</p>}
        {ambiguous && changed && <p role="alert">This component appears on several lines. Review the affected operations before drafting an ECO.</p>}
        {valid && !(ambiguous && changed) && <div className="study-model-heading">
          <h3>{comparing ? "Batch sizes" : "Materials"} · {countOf(requested, "unit")}</h3>
          <button type="button" className="btn-link" aria-expanded={comparing}
            onClick={() => { setSizes(sizes ?? initialSizes(requested)); setComparing(!comparing); }}>
            <Columns3 size={14} />{comparing ? "Close comparison" : "Compare batches"}
          </button>
        </div>}
        {showOptions && sizes &&
          <BatchComparison study={study} plan={plan} entries={sizes} onChange={setSizes}
            onSelect={n => selectBatch(String(n))} fields={fields}
            offer={canQuote && canTransfer && !feedback ? draftQuote : undefined} />}
        {valid && !showOptions && <section aria-live="polite">
          <div className="study-costs">
            <div>Current materials<strong>{cost(currentCost)}</strong></div>
            <div>Proposed materials<strong>{cost(revisedCost)}</strong></div>
            <div>Change for {countOf(requested, "unit")}<strong>{delta}</strong></div>
          </div>
          {lines.length > 0 && <table className="study-table">
            <thead><tr><th>Part</th><th>Now</th><th>After</th><th>{selection ? "Supply today" : "Projected supply"}</th></tr></thead>
            <tbody>{lines.map(({ line, before, after, status, short, keep }) =>
              <tr key={line.key}>
                <th>{line.id}<small>{[line.plantId, line.unit].filter(Boolean).join(" · ")}</small></th>
                <td>{before}</td><td>{after}</td>
                <td className={short ? "study-short" : ""}>
                  {status}
                  {keep > 0 && <small>{keep} to keep reserve</small>}
                  {!selection && short && line.stock && line.makeOrBuy === "Buy"
                    && <small>Buy {line.moqRoundedOrderQty}</small>}
                </td>
              </tr>)}</tbody>
          </table>}
        </section>}
        {briefWithMaterials && !showOptions && <div className="study-brief-actions">{briefAction}</div>}
        {!showOptions && fields && valid && proposed && <StudyPricing {...fields} showSetup={!!plate}
          suggested={suggested} description={wording ?? suggested} onDescription={setWording} />}
        <section>
          <h3>Open orders to review</h3>
          <p>{impact.message}</p>
          <div className="study-orders">
            {impact.work.map(id => <RecordLink key={"work" + id} kind="work_order" id={id} onOpen={onClose} />)}
            {impact.sales.map(id => <RecordLink key={"sale" + id} kind="sales_order" id={id} onOpen={onClose} />)}
          </div>
        </section>
        {!model && measurement &&
          <p>Recorded clearance · {measurement} <button type="button" className="btn-link" onClick={() => setMeasurement("")}>Remove</button></p>}
        {!openBracket && clearance}
        <label>Reason for the change
          <textarea className="input" rows={2} value={note} onChange={event => setNote(event.target.value)} />
        </label>
        {!showOptions && <div id="study-decision">
          {needsFit && measurement !== null && <p role="alert">Check clearance at the clamp centers before resubmitting.</p>}
          <StudyReview study={study} enabled={ready} onOpen={onClose} onTicket={setTicketId} previousTicket={restored?.ticketId} />
        </div>}
        </>}
      </div>
    </DrawerModal>
  );
}
