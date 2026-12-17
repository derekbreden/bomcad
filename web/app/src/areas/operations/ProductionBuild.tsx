import { useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import { Check, Hammer } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { invalidateProduction } from "../../api/invalidateWorkOrders";
import { remainingUnits } from "./productionReceipt";
import { RecordLink } from "../../components/RecordLink";
import { inBrowserSample } from "../../lib/browserSample";
import { countOf, formatMoney, formatShortDate, formatSignedMoney, todayIsoDate } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  BomRecord, ItemRecord, SalesOrderRecord, VendorRecord, WorkOrderComponentAvailability, WorkOrderRecord,
} from "../../types/domain";

type SalesOrderLine = SalesOrderRecord["lines"][number];
import { effectiveOn } from "../engineering/buildPlan";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { MaterialTrace } from "./MaterialTrace";
import { BuyMaterial, CountMaterial, MadeFrom, ReceivePurchase, type Post, type ShelfPosition } from "./OrderMaterials";
import { ShopLayout } from "./ShopLayout";
import "./orderBuild.css";

const open = (job: WorkOrderRecord) => !["closed", "completed", "cancelled"].includes(job.status ?? "");

async function loadJobs(tenant: string, order: SalesOrderRecord, line: SalesOrderLine) {
  const jobs = await bomcadApi.listWorkOrders(tenant, {company: order.company, plant: order.plant_id});
  const linked = jobs.work_orders.filter(job => job.sales_order_id === order.id && job.status !== "cancelled") as unknown as WorkOrderRecord[];
  const twins = order.lines.filter(row => row.item_id === line.item_id);
  const parent = linked.filter(job => job.item_id === line.item_id)
    .sort((a, b) => a.id.localeCompare(b.id))[twins.indexOf(line)];
  if (!parent) return null;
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

function matchesStudy(parent: WorkOrderRecord, order: SalesOrderRecord, study: QuoteStudy) {
  return parent.item_id !== study.partId && parent.item_id === order.lines[0].configured_sku &&
    parent.revision === study.toRevision && Number(parent.qty_ordered) === study.quantity &&
    study.components.length === parent.components?.length && study.components.every(c => parent.components?.some(p =>
      p.part_id === c.part_id && Number(p.qty_required) === Number(c.qty_required)
      && Number(p.qty_fixed ?? 0) === Number(c.qty_fixed ?? 0) && p.unit === c.unit));
}

function Production({ order, line, study }: { order: SalesOrderRecord; line: SalesOrderLine; study?: QuoteStudy }) {
  const { activeTenant: tenant } = useAppState();
  const caps = useCapabilities();
  const client = useQueryClient();
  const [busy, setBusy] = useState(false);
  const [problem, setProblem] = useState("");
  const [place, setPlace] = useState<string>();
  const { company, plant_id: plant } = order;
  const work = useQuery({
    queryKey: ["ops-work-orders", tenant, company, plant, order.id, line.line_no],
    queryFn: () => loadJobs(tenant, order, line), retry: false,
  });
  const items = useQuery({
    queryKey: ["master", tenant, "items"],
    queryFn: () => bomcadApi.listMaster<ItemRecord>(tenant, "items", { include_archived: false }), retry: false,
  });
  const boms = useQuery({
    queryKey: ["master", tenant, "boms"],
    queryFn: () => bomcadApi.listMaster<BomRecord>(tenant, "boms", { include_archived: false }), retry: false,
  });
  const vendors = useQuery({
    queryKey: ["master", tenant, "vendors"],
    queryFn: () => bomcadApi.listMaster<VendorRecord>(tenant, "vendors", { include_archived: false }), retry: false,
  });
  const stock = useQuery({
    queryKey: ["ledger-stock", tenant, company, plant],
    queryFn: () => bomcadApi.getStockLedger(tenant, { company, plant }), retry: false,
  });
  const failure = work.error || items.error || boms.error || stock.error || vendors.error;
  if (failure) return study ? <p role="alert">{formatApiError(failure).message}</p> : null;
  if (work.isPending || items.isPending || boms.isPending || stock.isPending || vendors.isPending) {
    return study ? <p role="status">Checking production…</p> : null;
  }
  if (!work.data) return study ? <p>No production order for {line.item_id}.</p> : null;
  const { parent, job, path, linked, availability } = work.data;
  const catalog = items.data.items.filter(row => row.data.company === company).map(row => row.data);
  const item = (id: string) => catalog.find(row => row.id === id);
  const suppliers = vendors.data.items.filter(row => !row.archived && row.data.company === company).map(row => row.data);
  const positions = (stock.data.positions ?? []) as ShelfPosition[];
  const location = place ?? positions.find(p => p.plant === plant)?.storage_location ?? "";
  const actionDate = todayIsoDate();
  const canRelease = !caps.is_agent && caps.can_release_production;
  const canPlan = !caps.is_agent && caps.can_write_draft && (canRelease || caps.can_edit_planning_params);
  const canPost = !caps.is_agent && caps.can_post_stock;
  const canBuy = !caps.is_agent && caps.can_approve_po;
  const canDescribe = !caps.is_agent && caps.can_edit_engineering_master && canRelease;
  const received = Number(job.qty_completed ?? 0);
  const remaining = remainingUnits(Number(job.qty_ordered), received, Number(job.qty_scrapped ?? 0), Number(job.qty_remake ?? 0));
  const units = countOf(remaining, "unit");
  const planned = job.status === "planned";
  const done = !open(parent);
  const matched = !study || matchesStudy(parent, order, study);
  const name = job.id === parent.id ? study?.partName ?? item(job.item_id)?.name ?? line.description : item(job.item_id)?.name || job.item_id;
  const unknown = !study && availability?.components.length === 0;
  const post: Post = async action => {
    if (busy) return;
    setBusy(true);
    setProblem("");
    try {
      await action();
    } catch (err) {
      setProblem(formatApiError(err).message);
    } finally {
      await Promise.all([
        invalidateProduction(client, tenant),
        ...["items", "boms", "vendors", "purchase-orders"].map(kind =>
          client.invalidateQueries({ queryKey: ["master", tenant, kind] })),
        client.invalidateQueries({ queryKey: ["master-items-sales", tenant] }),
      ]);
      setBusy(false);
    }
  };
  const actual = Number(parent.actual_material_cost);
  const status = [
    received > 0 ? `${received} received · ${units} left` : study ? units : null,
    name, job.status?.replaceAll("_", " "),
    !study && received === 0 && job.start_date ? "starts " + formatShortDate(job.start_date) : null,
  ].filter(Boolean).join(" · ");
  return <section className="order-build" aria-label="Build for this order">
    <div className="build-heading">
      <h3>{done ? <><Check size={16} /> {countOf(Number(parent.qty_completed), "unit")} built</> :
        <><Hammer size={16} /> {study ? "Build revision " + study.toRevision : "Build " + countOf(Number(parent.qty_ordered), "unit")}</>}</h3>
      <span>{path.map((wo, index) => <span key={wo.id}>{index > 0 && " → "}
        <RecordLink kind="work_order" id={wo.id} /></span>)}</span>
    </div>
    {study && matched && <ShopLayout order={order} study={study} jobId={parent.id}/>}
    {!matched ? <p role="alert">Check the work order against the reviewed revision, batch and parts.</p> :
      done ? <><p role="status">{parent.item_id} · {formatMoney(actual)} materials
        {study?.materialCost != null && " · " + formatSignedMoney(actual - study.materialCost) + " vs. estimate"}</p>
        {study && <MaterialTrace study={study} actual={actual} currency={order.currency} plant={plant} root={parent.id} jobs={linked} />}
      </> :
      <fieldset className="production-action" disabled={busy || work.isFetching}>
        <p>{status}</p>
        {unknown ? canDescribe
          ? <MadeFrom job={job} name={name} unit={line.unit} items={catalog} location={location}
              boms={boms.data.items.map(row => row.data)} positions={positions} post={post} />
          : <p>Bill of materials needed.</p> : <>
        <div className="build-lines">
          {availability?.components.map(part => {
            const record = item(part.part_id);
            const missing = Number(part.shortfall);
            const stocked = positions.some(p => p.part_id === part.part_id);
            const options = boms.data.items.filter(({ data }) => data.parent_item_id === part.part_id &&
              data.company === company && data.plant_id === plant && effectiveOn(data, actionDate)).map(row => row.data);
            return <div className="build-part" key={job.id + part.part_id + missing}>
              <div className="build-part-info">
                <div><strong>{part.description || part.part_id}</strong>
                  <span>{part.qty_remaining} needed · {part.available} available</span></div>
                <span className={missing > 0 ? "build-short" : "build-covered"}>{missing > 0 ? missing + " short" : "Covered"}</span>
              </div>
              {missing > 0 && (part.next_po_id
                ? <ReceivePurchase part={{ ...part, next_po_id: part.next_po_id }} job={job} vendors={suppliers}
                    location={location} canPost={canPost} post={post} />
                : options.length > 0 ? canPlan
                  ? <PlanMaterial job={job} part={part} options={options} post={post} />
                  : <p>Production planning needed.</p>
                : <>
                  {!stocked && canPost && record && <CountMaterial item={record} job={job} location={location} post={post} />}
                  {canBuy && record
                    ? <BuyMaterial key={record.id + missing} part={part} item={record} job={job} vendors={suppliers}
                        currency={order.currency} post={post} />
                    : <p>Purchase needed.</p>}
                </>)}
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
                <input className="input" value={location || "MAIN"} onChange={event => setPlace(event.target.value)} />
              </label>
              <button type="button" className="btn btn-primary" disabled={remaining <= 0} onClick={() => post(() =>
                bomcadApi.completeWorkOrder(tenant, job.id, {
                  company, good_qty: String(remaining), storage_location: (location || "MAIN").trim(), lot_id: job.id,
                  backflush_remaining: true, close_when_complete: true, completion_date: actionDate,
                }))}>Complete {units}</button>
            </div>
          </> : <p>Stock posting needed.</p>)}
        </>}
      </fieldset>}
    {problem && <p role="alert">{problem}</p>}
  </section>;
}

/** The builds behind an order, one for each line it makes: what each needs, what is short and how
 * each part reaches the shelf. */
export function ProductionBuild({ order }: { order: SalesOrderRecord }) {
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  const study = order.lines[0]?.configuration_json?.study as QuoteStudy | undefined;
  if (inBrowserSample || !liveAuthenticated || order.company !== activeCompany || !order.lines.length) return null;
  if (study && (activeTenant !== study.tenant || study.company !== activeCompany)) return null;
  return <>{order.lines.map((line, index) => <Production key={order.id + "-" + line.line_no} order={order} line={line}
    study={index === 0 ? study : undefined} />)}</>;
}
