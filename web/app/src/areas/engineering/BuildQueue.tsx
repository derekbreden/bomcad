import { useMemo, useState } from "react";
import { ArrowDown, ArrowUp, Plus, Trash2 } from "lucide-react";
import { DrawerModal } from "../../components/DrawerModal";
import { inBrowserSample } from "../../lib/browserSample";
import { formatMoney, formatShortDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import { useQuery } from "@tanstack/react-query";
import type { CompanyRecord, VendorRecord } from "../../types/domain";
import { bomcadApi } from "../../api/client";
import { useAppState } from "../../state/AppStateContext";
import { exportRowsToCsv, printLedgerTable } from "../books/components/booksExportUtils";
import { planQueue, queueBoms, type BuildRequest, type QueueSource, type Receipts } from "./allocateBuilds";
import { CompareSuppliers } from "./CompareSuppliers";
import { supplierHeaders, supplierCell } from "./supplierOffers";
import "./buildQueue.css";

type Saved = { requests: BuildRequest[]; split: boolean };
const amount = (value: number) => value.toLocaleString("en-US", { maximumFractionDigits: 4 });

function savedPlan(key: string, first: BuildRequest, example: boolean): Saved {
  try {
    const saved = (inBrowserSample ? sessionStorage : localStorage).getItem(key);
    if (saved) {
      const data = JSON.parse(saved) as Saved;
      if (Array.isArray(data.requests) && data.requests.length && data.requests.every(r =>
        typeof r.name === "string" && typeof r.bomId === "string" && Number.isInteger(r.quantity))) return data;
    }
  } catch { /* Storage can be unavailable. */ }
  return { requests: example ? [
    { bomId: "BOM-SP-UNIT-01", quantity: 3, name: "Oak Valley" },
    { bomId: "BOM-SP-CORE-01", quantity: 2, name: "Emergency repair" },
  ] : [first], split: true };
}

export function BuildQueue({ source, first, close, vendors }: {
  source: QueueSource; first: BuildRequest; close: () => void; vendors: VendorRecord[];
}) {
  const { activeTenant, activeTenantObj, authUser, pushToast, liveAuthenticated } = useAppState();
  const { plant, company, date } = source;
  const companies = useQuery({
    queryKey: ["master", activeTenant, "companies"],
    queryFn: () => bomcadApi.listMaster<CompanyRecord>(activeTenant, "companies", { include_archived: false }),
    enabled: liveAuthenticated && !inBrowserSample, retry: false,
  });
  const currency = inBrowserSample ? "USD" : companies.data?.items.find(c => !c.archived && c.data.company_code === company)?.data.base_currency;
  const price = (cost: number) => currency ? formatMoney(cost, currency) : cost.toFixed(2);
  const key = JSON.stringify(["bomcad.builds", activeTenant, company, authUser?.email ?? "", plant]);
  const [saved, setSaved] = useState(() => savedPlan(key, first,
    inBrowserSample && company === sampleCompanies.hardware_d2c.code && new URLSearchParams(window.location.search).get("start") === "builds"));
  const { requests, split } = saved;
  const [receipts, assume] = useState<Receipts>({});
  const [unsaved, warn] = useState(false);
  const testing = Object.values(receipts).some(v => v !== 0);
  const choices = queueBoms(source);
  const names = new Map(source.items.filter(i => i.company === company).map(i => [i.id, i.name]));
  const result = useMemo(() => {
    try { return planQueue(source, requests, receipts, split); }
    catch (error) { return error instanceof Error ? error.message : "Check this build list."; }
  }, [source, requests, receipts, split]);
  const plan = typeof result === "string" ? null : result;
  const ready = plan?.rows.filter(row => row.quantity === row.ready).length ?? 0;
  const buy = plan?.shortages.filter(part => part.buy) ?? [];
  const requestKey = JSON.stringify(["bomcad.supplier", key, currency,
    buy.map(({ item, order }) => [item.id, item.name, item.base_unit, order])]);
  const total = buy.length && buy.every(line => line.estimate != null) ?
    buy.reduce((sum, line) => sum + line.estimate!, 0) / 100 : null;
  function save(rows: BuildRequest[], partial = split) {
    const next = { requests: rows, split: partial };
    setSaved(next);
    try {
      (inBrowserSample ? sessionStorage : localStorage).setItem(key, JSON.stringify(next));
      warn(false);
    } catch { warn(true); }
  }
  function change(i: number, patch: Partial<BuildRequest>) {
    save(requests.map((row, index) => index === i ? { ...row, ...patch } : row));
  }
  function move(index: number, by: number) {
    const rows = requests.slice();
    rows.splice(index + by, 0, ...rows.splice(index, 1));
    save(rows);
  }
  function supplierList() {
    if (!currency || testing) return;
    exportRowsToCsv("Parts-to-quote.csv", supplierHeaders(currency),
      buy.map(line => [supplierCell(line.item.id), supplierCell(line.item.name), line.order, supplierCell(line.item.base_unit), "", ""]));
  }
  const location = (activeTenantObj?.legal_name ?? activeTenant) + " · " + plant + " · " + formatShortDate(date, true);
  function print() {
    if (!plan) return;
    const printed = printLedgerTable({
      title: "Pick list",
      subtitle: location + " · Materials only · Stock remains unreserved",
      headers: ["Job", "Assembly", "Requested", "Can start", "Pick or make for this job"],
      rows: plan.rows.map(row => [row.label, row.bom.parent_item_id + " · " + row.bom.revision,
        String(row.quantity), String(row.ready), row.used.flatMap(p => [
          p.required > p.make && "Pick " + amount(p.required - p.make) + " " + p.item.base_unit + " " + p.item.id,
          p.make > 0 && "Make " + amount(p.make) + " " + p.item.base_unit + " " + p.item.id,
        ]).filter(Boolean).join(" · ") || "Waiting for parts"]),
      rightAlignCols: [2, 3],
    });
    if (!printed) pushToast({ tone: "error", title: "Couldn’t open the print view." });
  }
  return <DrawerModal title="Plan several builds" subtitle={location} open onClose={close}
    variant="drawer" width="xl" footer={<div className="drawer-actions-row">
      <button type="button" className="btn" onClick={close}>Close</button>
      {buy.length > 0 && !testing && currency && <button type="button" className="btn" onClick={supplierList}>Supplier CSV</button>}
      <button type="button" className="btn btn-primary" onClick={print} disabled={!plan || testing}>Print pick list</button>
    </div>}>
    <section className="build-queue">
      <div className="queue-top">
        <div aria-live="polite">
          <strong>{testing ? "With deliveries" : "From stock"} · {plan ? ready + " of " + requests.length + " fully covered" : "Check jobs"}</strong>
          <small>Materials only · Earlier commitments and safety stock protected</small>
        </div>
        <label><input type="checkbox" checked={split} onChange={e => save(requests, e.target.checked)} /> Allow partial builds</label>
      </div>
      {testing && <div className="queue-trial">Testing deliveries · Stock stays unchanged
        <button type="button" className="btn-link" onClick={() => assume({})}>Back to stock</button></div>}
      {unsaved && <p role="alert">The job list is only available while this drawer is open.</p>}
      {typeof result === "string" && <p role="alert">{result}</p>}
      <ol>
        {requests.map((r, i) => {
          const row = plan?.rows[i];
          const title = r.name || "Batch " + (i + 1);
          return <li key={i}>
            <div className="queue-job">
              <b>{i + 1}</b>
              <input className="input" value={r.name} aria-label={"Job " + (i + 1)} maxLength={72}
                placeholder={"Batch " + (i + 1)} onChange={e => change(i, { name: e.target.value })}/>
              <div className="queue-order">
                <button type="button" className="btn" disabled={!i} aria-label={"Move " + title + " up"} title="Give this job priority" onClick={() => move(i, -1)}><ArrowUp size={14}/></button>
                <button type="button" className="btn" disabled={i === requests.length - 1} aria-label={"Move " + title + " down"} onClick={() => move(i, 1)}><ArrowDown size={14}/></button>
                <button type="button" className="btn" disabled={requests.length === 1} aria-label={"Remove " + title}
                  onClick={() => save(requests.filter((_, index) => index !== i))}><Trash2 size={14}/></button>
              </div>
            </div>
            <div className="queue-product">
              <select className="select" aria-label={"Assembly " + (i + 1)} value={r.bomId} onChange={e => change(i, { bomId: e.target.value })}>
                {!choices.some(c => c.id === r.bomId) && <option value={r.bomId} disabled>{r.bomId} · unavailable</option>}
                {choices.map(b => <option key={b.id} value={b.id}>{names.get(b.parent_item_id)} · {b.parent_item_id} · Rev {b.revision}</option>)}
              </select>
              <input className="input" type="number" inputMode="numeric" aria-label={"Units " + (i + 1)}
                min="1" max="1000000" value={r.quantity || ""} onChange={e => change(i, { quantity: Number(e.target.value) })}/>
            </div>
            {row && <div className="queue-bar" aria-hidden="true"><i style={{ width: (100 * row.ready / row.quantity) + "%" }} /></div>}
            {row && <div className="queue-answer">
              <strong className={row.ready < row.quantity ? "short" : ""}>{amount(row.ready)} of {amount(row.quantity)} can start</strong>
              {row.missing.length > 0 && <span>Short {row.missing.map(p => amount(p.replenish) + " " + p.item.name).join(", ")}</span>}
            </div>}
          </li>;
        })}
      </ol>
      <button type="button" className="btn" onClick={() => save([...requests, { ...first, quantity: 1 }])}><Plus size={14}/> Add job</button>
      {plan && <>
        <div className="queue-parts">
          <h3>Parts for the full list</h3>
          {plan.shortages.length === 0 && <span>All jobs covered{testing ? " with these deliveries" : " from stock"}.</span>}
          {plan.shortages.map(line => <div className="queue-part" key={line.item.id}>
            <div><strong>{line.item.name}</strong>
              <small>{line.item.id} · {line.orders.join(", ")}</small></div>
            <div>{line.buy ? "Buy " : "Source "}{amount(line.order)} {line.item.base_unit}
              <small>{amount(line.short)} short{line.estimate != null && " · Est. " + price(line.estimate / 100)}</small>
            </div>
            <button type="button" className="btn" onClick={() => assume({ ...receipts,
              [line.item.id]: (receipts[line.item.id] ?? 0) + line.order })}>Try receipt</button>
          </div>)}
          {total != null && <strong>Estimated purchases · {price(total)} at standard cost</strong>}
          {buy.length > 0 && !testing && currency && <CompareSuppliers key={requestKey} storageKey={requestKey}
            parts={buy} vendors={vendors} plant={plant} currency={currency} />}
        </div>
        <div className="queue-parts">
          <h3>How the jobs share stock</h3>
          {plan.usage.filter(u => u.taken || u.free || u.inbound || receipts[u.item.id] || u.jobs.length > 1).map(u =>
            <div key={u.item.id} className="queue-part">
              <div><strong>{u.item.name}</strong><small>{u.item.id} · {u.jobs.join(", ")}</small></div>
              <div>{amount(u.free)} available · {amount(u.taken)} to pick
                {u.inbound > 0 && <small>{amount(u.inbound)} due in</small>}</div>
              <label>Try adding<input type="number" className="input" min="0" step="any" inputMode="decimal"
                aria-label={"Try adding " + u.item.id} value={receipts[u.item.id] || ""} placeholder="0"
                onChange={e => assume({ ...receipts, [u.item.id]: Number(e.target.value) })}/></label>
            </div>)}
        </div>
      </>}
    </section>
  </DrawerModal>;
}
