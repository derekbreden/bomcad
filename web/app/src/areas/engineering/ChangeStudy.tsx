import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Download, GitBranch } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RecordLink } from "../../components/RecordLink";
import { countOf, formatMoney, formatSignedMoney, triggerBlobDownload } from "../../lib/format";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import type { BomLineRecord, BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, effectiveOn, materialCost, stillValid, type BomExplosionLine, type BuildData } from "./buildPlan";
import { nextRevisionLabel, proposalKey, type ChangeProposal } from "./ecoDraft";
import { findCadFileForPart, isCadModelFilename, isEngineeringVaultFile } from "./partFiles";
import { LinkedModelSpacing } from "./ModelSpacing";
import "./changeStudy.css";

type Props = {
  bom: BomRecord;
  data: BuildData;
  selected?: string;
  components: BomLineRecord[];
  buildQty: number;
  canDraft: boolean;
  onClose: () => void;
  onDraft: () => void;
};

export function changeableLines(bom: BomRecord, date: string) {
  return bom.lines.filter(line => !line.is_by_product && effectiveOn(line, date) && Number(line.qty_per) > 0);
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

function changes(current: BomExplosionLine[], proposed: BomExplosionLine[]) {
  const before = new Map(current.map(row => [row.key, row]));
  const after = new Map(proposed.map(row => [row.key, row]));
  return [...new Set([...before.keys(), ...after.keys()])].flatMap(key => {
    const was = before.get(key);
    const now = after.get(key);
    if (was?.requiredQty === now?.requiredQty) return [];
    const line = now ?? was!;
    return [{
      line, before: was?.requiredQty ?? 0, after: now?.requiredQty ?? 0,
      status: !now ? "Removed" : !now.stock ? "Stock unknown" : now.shortageQty > 0 ? "Short " + now.shortageQty : "Covered",
    }];
  });
}

const describe = (id: string, data: BuildData) => {
  const name = data.itemById.get(id)?.name;
  return name && name !== id ? id + " · " + name : id;
};

export function ChangeStudy({ bom, selected, data, components, buildQty, canDraft, onClose, onDraft }: Props) {
  const { activeTenant, activeTenantObj, liveAuthenticated } = useAppState();
  const client = useQueryClient();
  const [source, setSource] = useState(() => Math.max(0, components.findIndex(line => line.component_item_id === selected)));
  const original = components[source] ?? components[0];
  const part = original.component_item_id;
  const [substitute, setSubstitute] = useState("");
  const [enteredQty, setEnteredQty] = useState<string>();
  const [batch, setBatch] = useState(String(buildQty));
  const [revision, setRevision] = useState(nextRevisionLabel(bom.revision || ""));
  const [measurement, setMeasurement] = useState<string | null>("");
  const [note, setNote] = useState("");
  const alternatives = useMemo(() => replacements(bom, original, data), [bom, original, data]);
  const target = alternatives.find(item => item.id === substitute)?.id ?? part;
  const qty = enteredQty ?? String(original.qty_per);
  const newQty = Number(qty);
  const requested = Number(batch);
  const validBatch = Number.isSafeInteger(requested) && requested >= 1 && requested <= 100000;
  const validQty = /^\d*\.?\d{0,6}$/.test(qty) && newQty > 0 && newQty <= 1000000;
  const valid = validBatch && validQty;
  const replaced = target !== part;
  const changed = replaced || newQty !== Number(original.qty_per);
  const ambiguous = bom.lines.filter(line => line.component_item_id === part && stillValid(line, data.date)).length > 1;
  const current = useMemo(() => buildPlan(bom, validBatch ? requested : buildQty, data).lines, [bom, validBatch, requested, buildQty, data]);
  const projected = useMemo(() => valid && changed ? buildPlan({
    ...bom, lines: bom.lines.map(line => line === original
      ? { ...line, component_item_id: target, qty_per: qty } : line),
  }, requested, data).lines : current, [valid, changed, bom, original, target, qty, requested, data, current]);
  const currentCost = materialCost(current);
  const revisedCost = materialCost(projected);
  const delta = currentCost !== null && revisedCost !== null ? formatSignedMoney(revisedCost - currentCost) : "Cost pending";
  const impact = useOrderImpact(bom, part);
  const lines = useMemo(() => changes(current, projected), [current, projected]);
  const revisionOk = Boolean(revision.trim()) && revision.trim().toLowerCase() !== bom.revision?.trim().toLowerCase();
  const canUseStudy = valid && revisionOk && measurement !== null && (changed || !!measurement || !!note.trim()) && !impact.loading;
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
  const basis = original.fixed_qty ? "per batch" : Number(bom.base_qty) === 1 ? "per assembly" : "per " + bom.base_qty + " assemblies";
  const change = changed ? (replaced ? "Replace " + part + " with " + target : "Revise " + part)
    + " · " + original.qty_per + " → " + qty + " " + original.unit + " " + basis : "";
  const heading = bom.parent_item_id + " · Rev " + (bom.revision || "—") + " → " + revision.trim();
  const pricing = "Materials for " + countOf(requested, "unit") + " · " + cost(currentCost) + " → " + cost(revisedCost)
    + (currentCost === null || revisedCost === null ? "" : " (" + delta + ")");
  const orderList = [impact.message, ...impact.work, ...impact.sales].join(" · ");
  const shortages = lines.filter(row => row.after > 0 && row.status !== "Covered")
    .map(row => row.line.id + " · " + row.status).join(", ");
  const summary = [note.trim(), change, measurement, pricing, orderList].filter(Boolean);
  const location = [bom.plant_id, bom.alt_bom ? "Alt " + bom.alt_bom : "", data.date].filter(Boolean).join(" · ");

  function saveBrief() {
    const text = [
      activeTenantObj?.legal_name, "Proposed engineering change", heading, location, "",
      ...summary, "",
      ...lines.map(row => [row.line.id, row.line.plantId, row.before + " → " + row.after + " " + row.line.unit, row.status].join(" · ")),
    ].join("\n");
    triggerBlobDownload(new Blob([text], { type: "text/plain;charset=utf-8" }),
      "Change-" + bom.parent_item_id.replace(/[^a-z0-9_-]/gi, "-") + ".txt");
  }

  function draftEco() {
    if (!canDraft || !canUseStudy || (ambiguous && changed)) return;
    const study: ChangeProposal = {
      title: changed ? change : "Revise " + bom.parent_item_id,
      reason: [location, ...summary, shortages].filter(Boolean).join(". "),
      effectiveDate: data.date,
      toRevision: revision.trim(),
      redline: changed ? {
        action: replaced ? "replace_part" : "change_qty", part_id: part, replacement_part_id: replaced ? target : "",
        qty_per: qty, unit: original.unit, note: change,
      } : undefined,
    };
    client.setQueryData(proposalKey(activeTenant, bom.company, bom.parent_item_id, bom.revision ?? ""), study);
    onDraft();
  }

  return (
    <DrawerModal open title="Preview change" subtitle={[describe(bom.parent_item_id, data), location].join(" · ")}
      width="lg" onClose={onClose} footer={<>
        <button type="button" className="btn" disabled={!canUseStudy} onClick={saveBrief}>
          <Download size={14} /> Save brief
        </button>
        {inBrowserSample && <a className="btn btn-primary" target="_blank" rel="noreferrer" href="../?studio=bom&start=change#get">Use my own parts</a>}
        {canDraft && <button type="button" className="btn btn-primary" disabled={!canUseStudy || (ambiguous && changed)}
          onClick={draftEco}><GitBranch size={14} /> Draft ECO</button>}
      </>}>
      <div className="change-study">
        <div className="study-fields">
          <label>Batch size
            <input className="input" type="number" aria-label="Study batch" min="1" max="100000" step="1"
              value={batch} onChange={event => setBatch(event.target.value)} />
          </label>
          <label>Current revision
            <strong>{bom.revision || "Unassigned"}</strong>
          </label>
          <label>New revision
            <input className="input" aria-label="New revision" value={revision} onChange={event => setRevision(event.target.value)} />
          </label>
        </div>
        <div className="study-components">
          <label>Current component
            <select className="select" aria-label="Current component" value={source}
              onChange={event => { setSource(Number(event.target.value)); setEnteredQty(undefined); setSubstitute(""); }}>
              {components.map((line, index) => <option key={index} value={index}>
                {describe(line.component_item_id, data)}
                {line.operation_seq ? " · Op " + line.operation_seq : ""}
              </option>)}
            </select>
          </label>
          <label>Quantity {basis}
            <strong>{original.qty_per} {original.unit}</strong>
          </label>
          <label>Proposed component
            <select className="select" aria-label="Proposed component" value={target}
              onChange={event => setSubstitute(event.target.value)}>
              <option value={part}>{describe(part, data)}</option>
              {alternatives.map(item => <option key={item.id} value={item.id}>{describe(item.id, data)}</option>)}
            </select>
          </label>
          <div className="study-quantity">
            <label htmlFor="study-qty">Proposed quantity</label>
            <input className="input" id="study-qty" type="number" step="any" min="0" value={qty}
              onChange={event => setEnteredQty(event.target.value)} />
            <button type="button" className="btn" aria-label="Increase proposed quantity by one" disabled={newQty + 1 > 1000000}
              onClick={() => setEnteredQty(String(Number((newQty + 1).toFixed(6))))}>+1</button>
          </div>
        </div>
        {!validBatch && <p role="alert">Choose 1 to 100,000 whole assemblies.</p>}
        {!validQty && <p role="alert">Enter a positive quantity up to 1,000,000 with at most six decimal places.</p>}
        {!revisionOk && <p role="alert">Give the proposed revision a different name.</p>}
        {ambiguous && changed && <p role="alert">This component appears on several lines. Review the affected operations before drafting an ECO.</p>}
        {valid && <section aria-live="polite">
          <div className="study-costs">
            <div>Current materials<strong>{cost(currentCost)}</strong></div>
            <div>Proposed materials<strong>{cost(revisedCost)}</strong></div>
            <div>Change for {countOf(requested, "unit")}<strong>{delta}</strong></div>
          </div>
          {lines.length > 0 && <table className="study-table">
            <thead><tr><th>Part</th><th>Now</th><th>After</th><th>Supply</th></tr></thead>
            <tbody>{lines.map(({ line, before, after, status }) =>
              <tr key={line.key}>
                <th>{line.id}<small>{[line.plantId, line.unit].filter(Boolean).join(" · ")}</small></th>
                <td>{before}</td><td>{after}</td>
                <td className={after && line.shortageQty ? "study-short" : ""}>
                  {status}
                  {after > 0 && line.shortageQty > 0 && line.stock && line.makeOrBuy === "Buy"
                    && <small>Buy {line.moqRoundedOrderQty}</small>}
                </td>
              </tr>)}</tbody>
          </table>}
        </section>}
        <section>
          <h3>Open orders to review</h3>
          <p>{impact.message}</p>
          <div className="study-orders">
            {impact.work.map(id => <RecordLink key={"work" + id} kind="work_order" id={id} onOpen={onClose} />)}
            {impact.sales.map(id => <RecordLink key={"sale" + id} kind="sales_order" id={id} onOpen={onClose} />)}
          </div>
        </section>
        {model && <LinkedModelSpacing key={model.file_id} file={model} onChange={setMeasurement} />}
        <label>Reason for the change
          <textarea className="input" rows={2} value={note} onChange={event => setNote(event.target.value)} />
        </label>
      </div>
    </DrawerModal>
  );
}
