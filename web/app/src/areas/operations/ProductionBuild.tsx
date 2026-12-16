import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Hammer } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { invalidateProduction } from "../../api/invalidateWorkOrders";
import { remainingUnits } from "./productionReceipt";
import { RecordLink } from "../../components/RecordLink";
import { inBrowserSample } from "../../lib/browserSample";
import { countOf, formatMoney, formatSignedMoney, todayIsoDate } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomRecord, ItemRecord, SalesOrderRecord, WorkOrderComponentAvailability, WorkOrderRecord,
} from "../../types/domain";
import { effectiveOn, materialQty } from "../engineering/buildPlan";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { validCost } from "./orderBuild";
import { MaterialTrace } from "./MaterialTrace";
import { ShopLayout } from "./ShopLayout";
import "./orderBuild.css";

type Post = (action: () => Promise<unknown>) => void;
const open = (job: WorkOrderRecord) => !["closed", "completed", "cancelled"].includes(job.status ?? "");

async function loadJobs(tenant: string, order: SalesOrderRecord) {
  const jobs = await bomcadApi.listWorkOrders(tenant, {company: order.company, plant: order.plant_id});
  const linked = jobs.work_orders.filter(job => job.sales_order_id === order.id && job.status !== "cancelled") as unknown as WorkOrderRecord[];
  const parent = linked.find(job => job.item_id === order.lines[0].item_id);
  if (!parent) return;
  const path = [parent];
  let job = parent;
  for (;;) {
    const next = linked.find(child => open(child) && !path.includes(child) &&
      job.components?.some(part => part.part_id === child.item_id));
    if (!next || !open(job)) break;
    path.push(next);
    job = next;
  }
  const availability = open(job) ? await bomcadApi.getWorkOrderAvailability(tenant, job.id, order.company) : undefined;
  return { parent, path, linked, job, availability };
}

function ReceiveMaterial({ part, item, job, location, post }: {
  part: WorkOrderComponentAvailability;
  item: ItemRecord;
  job: WorkOrderRecord;
  location: string;
  post: Post;
}) {
  const { activeTenant } = useAppState();
  const reserve = part.unit === item.base_unit ? Number(item.plant_mrp?.[job.plant_id]?.safety_stock ?? 0) : 0;
  const short = Number(part.shortfall);
  const [quantity, setQuantity] = useState(String(materialQty(short + reserve)));
  const [reference, setReference] = useState("");
  const [lot, setLot] = useState("");
  const [bin, setBin] = useState(location);
  const cost = Number(item.standard_unit_cost_6dp);
  const [price, setPrice] = useState(cost > 0 ? cost.toFixed(6).replace(/(\.\d\d\d*?)0+$/, "$1") : "");
  const [expanded, setExpanded] = useState(false);
  if (part.next_po_id) return <p>
    {part.incoming_qty} incoming · <RecordLink kind="purchase_order" id={part.next_po_id} />
  </p>;
  if (!expanded) return <button type="button" className="btn-link" onClick={() => setExpanded(true)}>
    Receive {item.name}
  </button>;
  const valid = validCost(price) && validCost(quantity) && !!bin.trim() && !!reference.trim();
  return <div className="build-receipt">
    {reserve > 0 && <label className="build-reserve">
      <input type="checkbox" checked={Number(quantity) >= short + reserve}
        onChange={e => setQuantity(String(materialQty(short + (e.target.checked ? reserve : 0))))} />
      Keep {reserve} in safety stock
    </label>}
    <div className="production-entry">
      <label>Quantity received ({part.unit})
        <input className="input" inputMode="decimal" value={quantity} onChange={e => setQuantity(e.target.value)} />
      </label>
      <label>Unit cost
        <input className="input" inputMode="decimal" value={price} onChange={e => setPrice(e.target.value)} />
      </label>
      <label>Storage location
        <input className="input" value={bin} onChange={e => setBin(e.target.value)} />
      </label>
      <label>Lot (optional)
        <input className="input" value={lot} onChange={e => setLot(e.target.value)} />
      </label>
      <label>Supplier reference
        <input className="input" value={reference} onChange={e => setReference(e.target.value)} />
      </label>
    </div>
    <div className="build-buy">
      <span>{validCost(price) && validCost(quantity) && formatMoney(Number(quantity) * Number(price))}</span>
      <button type="button" className="btn btn-primary" disabled={!valid} onClick={() => post(() =>
        bomcadApi.postStockMovement(activeTenant, {
          company: job.company, plant: job.plant_id, movement_type: "101", storage_location: bin.trim(),
          part_id: part.part_id, unit: part.unit, qty: quantity, unit_cost: price, posting_date: todayIsoDate(),
          reference: reference.trim(), lot_id: lot.trim() || undefined, reason: "Materials for " + job.id,
        }))}>Receive {quantity}</button>
    </div>
  </div>;
}

function PlanMaterial({ job, part, options, post }: {
  job: WorkOrderRecord;
  part: WorkOrderComponentAvailability;
  options: BomRecord[];
  post: Post;
}) {
  const { activeTenant } = useAppState();
  const [selection, setSelection] = useState("");
  const bom = options.length === 1 ? options[0] : options.find(option => option.id === selection);
  const start = todayIsoDate();
  return <div className="build-buy plan-material">
    {options.length > 1 && <label>Bill of materials
      <select className="select" value={selection} onChange={event => setSelection(event.target.value)}>
        <option value="">Choose a revision</option>
        {options.map(row => <option key={row.id} value={row.id}>
          {row.revision} · {row.alt_bom || row.id}
        </option>)}
      </select>
    </label>}
    <button type="button" className="btn btn-sm" disabled={!bom} onClick={() => bom && post(() =>
      bomcadApi.createWorkOrder(activeTenant, {
        company: job.company, plant_id: job.plant_id, sales_order_id: job.sales_order_id,
        item_id: part.part_id, bom_id: bom.id, revision: bom.revision,
        qty_ordered: part.shortfall, start_date: start,
        due_date: job.due_date < start ? start : job.due_date, auto_release: false,
      }))}>Plan {Number(part.shortfall)} × {part.part_id}</button>
  </div>;
}

function Production({ order, study }: { order: SalesOrderRecord; study: QuoteStudy }) {
  const { activeTenant: tenant } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [place, setPlace] = useState<string>();
  const { company, plant_id: plant } = order;
  const work = useQuery({
    queryKey: ["ops-work-orders", tenant, company, plant, order.id],
    queryFn: async () => await loadJobs(tenant, order) ?? null, retry: false,
  });
  const items = useQuery({
    queryKey: ["master", tenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(tenant, "items", { include_archived: false }), retry: false,
  });
  const boms = useQuery({
    queryKey: ["master", tenant, "boms"],
    queryFn: () => bomcadApi.listMaster<BomRecord>(tenant, "boms", { include_archived: false }), retry: false,
  });
  const stock = useQuery({
    queryKey: ["ledger-stock", tenant, company, plant],
    queryFn: () => bomcadApi.getStockLedger(tenant, { company, plant }), retry: false,
  });
  const failure = work.error || items.error || boms.error || stock.error;
  if (failure) return <p role="alert">{formatApiError(failure).message}</p>;
  if (work.isPending || items.isPending || boms.isPending || stock.isPending) return <p role="status">Checking production…</p>;
  if (!work.data) return <p>No production order for {order.lines[0].item_id}.</p>;
  const { parent, job, path, linked, availability } = work.data;
  const item = (id: string) => items.data?.items.find(row => row.id === id && row.data.company === company)?.data;
  const positions = stock.data?.positions as { plant: string; storage_location: string }[] | undefined;
  const location = place ?? positions?.find(p => p.plant === plant)?.storage_location ?? "";
  const actionDate = todayIsoDate();
  const canRelease = !caps.is_agent && caps.can_release_production;
  const canPlan = !caps.is_agent && caps.can_write_draft && (canRelease || caps.can_edit_planning_params);
  const canPost = !caps.is_agent && caps.can_post_stock;
  const received = Number(job.qty_completed ?? 0);
  const remaining = remainingUnits(Number(job.qty_ordered), received, Number(job.qty_scrapped ?? 0), Number(job.qty_remake ?? 0));
  const units = countOf(remaining, "unit");
  const planned = job.status === "planned";
  const done = !open(parent);
  const matched = parent.item_id !== study.partId && parent.item_id === order.lines[0].configured_sku &&
    parent.revision === study.toRevision && Number(parent.qty_ordered) === study.quantity &&
    study.components.length === parent.components?.length && study.components.every(c => parent.components?.some(p =>
      p.part_id === c.part_id && Number(p.qty_required) === Number(c.qty_required)
      && Number(p.qty_fixed ?? 0) === Number(c.qty_fixed ?? 0) && p.unit === c.unit));
  const post: Post = async action => {
    if (busy) return;
    setBusy(true);
    setProblem("");
    try {
      await action();
    } catch (err) {
      setProblem(formatApiError(err).message);
    } finally {
      await invalidateProduction(client, tenant);
      setBusy(false);
    }
  };
  const actual = Number(parent.actual_material_cost);
  return <section className="order-build" aria-label="Build for this order">
    <div className="build-heading">
      <h3>{done ? <><Check size={16} /> {countOf(Number(parent.qty_completed), "unit")} built</> :
        <><Hammer size={16} /> Build revision {study.toRevision}</>}</h3>
      <span>{path.map((wo, index) => <span key={wo.id}>{index > 0 && " → "}
        <RecordLink kind="work_order" id={wo.id} /></span>)}</span>
    </div>
    {matched && <ShopLayout order={order} study={study} jobId={parent.id}/>}
    {!matched ? <p role="alert">Check the work order against the reviewed revision, batch and parts.</p> :
      done ? <><p role="status">{parent.item_id} · {formatMoney(actual)} materials
        {study.materialCost !== null && " · " + formatSignedMoney(actual - study.materialCost) + " vs. estimate"}</p>
        <MaterialTrace study={study} actual={actual} currency={order.currency} plant={plant} root={parent.id} jobs={linked} />
      </> :
      <fieldset className="production-action" disabled={busy || work.isFetching}>
        <p>{received > 0 ? `${received} received · ${units} left` : units} · {job.id === parent.id ? study.partName : item(job.item_id)?.name || job.item_id} · {job.status?.replaceAll("_", " ")}</p>
        <div className="build-lines">
          {availability?.components.map(part => {
            const record = item(part.part_id);
            const missing = Number(part.shortfall);
            const options = boms.data?.items.filter(({ data }) => data.parent_item_id === part.part_id &&
              data.company === company && data.plant_id === plant && effectiveOn(data, actionDate)).map(row => row.data) ?? [];
            return <div className="build-part" key={job.id + part.part_id + missing}>
              <div className="build-part-info">
                <div><strong>{part.description || part.part_id}</strong>
                  <span>{part.qty_remaining} needed · {part.available} available</span></div>
                <span className={missing > 0 ? "build-short" : "build-covered"}>{missing > 0 ? missing + " short" : "Covered"}</span>
              </div>
              {missing > 0 && (options.length > 0 ? canPlan
                ? <PlanMaterial job={job} part={part} options={options} post={post} />
                : <p>Production planning needed.</p>
                : canPost && record ? <ReceiveMaterial part={part} item={record} job={job} location={location} post={post} />
                : <p>Stock receipt needed.</p>)}
            </div>;
          })}
        </div>
        {availability?.all_available && (planned ? canRelease ?
          <button type="button" className="btn btn-primary" onClick={() => post(() =>
            bomcadApi.releaseWorkOrder(tenant, job.id, { company }))}>Release work order</button> : <p>Production release needed.</p>
          : job.status === "on_hold" ? <p>Work order on hold.</p> : canPost ? <>
            <p>Issue the remaining parts and receive {units} into lot {job.id}.</p>
            <div className="build-buy">
              <label>Storage location
                <input className="input" value={location} onChange={event => setPlace(event.target.value)} />
              </label>
              <button type="button" className="btn btn-primary" disabled={!location.trim() || remaining <= 0} onClick={() => post(() =>
                bomcadApi.completeWorkOrder(tenant, job.id, {
                  company, good_qty: String(remaining), storage_location: location.trim(), lot_id: job.id,
                  backflush_remaining: true, close_when_complete: true, completion_date: actionDate,
                }))}>Complete {units}</button>
            </div>
          </> : <p>Stock posting needed.</p>)}
      </fieldset>}
    {problem && <p role="alert">{problem}</p>}
  </section>;
}

export function ProductionBuild({ order }: { order: SalesOrderRecord }) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  const study = order.lines[0]?.configuration_json?.study as QuoteStudy | undefined;
  if (inBrowserSample || !liveAuthenticated || !study || activeTenant !== study.tenant ||
      order.company !== activeCompany || study.company !== activeCompany) return null;
  return <Production key={order.id} order={order} study={study} />;
}
