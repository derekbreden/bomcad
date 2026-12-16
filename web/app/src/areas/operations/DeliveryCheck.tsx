import { useState } from "react";
import { useQuery } from "@tanstack/react-query";
import { ArrowUpRight, CalendarClock, ChevronDown, ChevronRight } from "lucide-react";
import { bomcadApi } from "../../api/client";
import { countOf, formatShortDate, todayIsoDate } from "../../lib/format";
import type { BomRecord, ItemRecord, PlantRecord, PurchaseOrderRecord, WorkOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { buildMaterials } from "./buildMaterials";
import { deliveryPlan, incomingMaterials, type Transfer } from "./deliveryPlan";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { plantCalendar } from "./plantCalendar";
import { stockQty } from "./planningStock";
import "./deliveryCheck.css";

interface Props {
  study: QuoteStudy;
  tenant: string;
  company: string;
  live: boolean;
  requested?: string;
  plant?: string;
  onCheck?: (part: string, quantity: number, plant: string, byDate?: string) => void;
}

type Plan = ReturnType<typeof deliveryPlan>;
type Line = Plan["lines"][number];

const dayName = new Intl.DateTimeFormat("en-US", { weekday: "short", timeZone: "UTC" });
function weekday(date: string) {
  return dayName.format(new Date(date + "T00:00:00Z")) + ", " + short(date);
}
function short(date: string) {
  return formatShortDate(date, date.slice(0, 4) !== todayIsoDate().slice(0, 4));
}

function useCatalog<T>(tenant: string, kind: "plants" | "items" | "boms" | "purchase-orders" | "work-orders", live: boolean) {
  return useQuery({
    queryKey: ["master", tenant, kind], enabled: live, retry: false, staleTime: live ? 0 : Infinity,
    queryFn: () => bomcadApi.listMaster<T>(tenant, kind, { include_archived: false }),
    select: data => data.items.filter(r => !r.archived).map(r => r.data),
  });
}

function headline(plan: Plan, qty: number, target: string, today: string) {
  const { possible, cutoff, shopDays, ship } = plan;
  if (target && target < today) return "Requested date has passed";
  if (cutoff < today) return "Too little time for assembly";
  if (target && possible !== undefined && possible < qty && shopDays !== null) {
    return possible + " of " + qty + " possible by " + weekday(target);
  }
  if (possible !== qty) return (possible === undefined ? "Materials short" : "Parts for " + possible + " of " + qty) +
    (cutoff === today ? " today" : " by " + short(cutoff));
  if (shopDays == null || !ship) {
    if (plan.ready && plan.ready > today) return "Last parts due " + weekday(plan.ready) + " · shop time unknown";
    return "Parts cover all " + qty + " · check shop time";
  }
  return (ship === today ? "Could ship today" : "Could ship " + weekday(ship)) +
    (target ? target === ship ? " · no time to spare" : " · ahead of request" : "");
}

function partStatus(line: Line, useReserve: boolean) {
  if (line.shortage > 0) return stockQty(line.shortage) + " short";
  if (line.make > 0) return "Make " + stockQty(line.make);
  if (useReserve && line.draw > 0) return "Uses " + stockQty(line.draw) + " from reserve";
  return line.required + line.earlier + (useReserve ? 0 : line.reserve) > line.available ? "Due in" : "In stock";
}

function Part({ line, plant, onCheck, useReserve, cutoff }: {
  line: Line; plant: string; onCheck?: Props["onCheck"]; useReserve: boolean; cutoff: string;
}) {
  const {item, required, available, earlier, reserve, supply, undated, buy} = line;
  const unit = item.base_unit === "ea" ? "" : " " + item.base_unit;
  return <div className="delivery-part">
    <div className="delivery-row">
      <strong>{stockQty(required)}{unit} × {item.name || item.id}</strong>
      <strong className={line.shortage ? "delivery-late" : ""}>{partStatus(line, useReserve)}</strong>
    </div>
    <div>
      {onCheck ? <button type="button" className="btn-link" data-testid={"quote-stock-" + item.id}
        onClick={() => onCheck(item.id, required, plant, cutoff)}>{item.id}<ArrowUpRight aria-hidden size={12}/></button> : item.id}
      {" · " + stockQty(available)} available{earlier > 0 && " · " + stockQty(earlier) + " committed"}
      {reserve > 0 && " · " + stockQty(reserve) + " safety stock"}
    </div>
    {supply.map((a, index) => <div key={index}>{a.id} · {a.basis} · {stockQty(a.quantity)} due {short(a.date)}
      {a.available !== a.date && " · usable " + short(a.available)}</div>)}
    {undated > 0 && <div>{stockQty(undated)} incoming excluded · check date and allocation</div>}
    {line.expedite.map((a, index) => <div key={index} className="delivery-buy">
      {a.by >= todayIsoDate()
        ? "Ask for " + stockQty(a.units) + " from " + a.id + " by " + weekday(a.by) + "."
        : "Too late to move " + a.id + " up to " + weekday(a.by) + "."}
    </div>)}
    {line.uncovered > 0 && <div className="delivery-buy">
      {buy ? <>Source {stockQty(buy.quantity)}{unit}
        {buy.quantity > line.uncovered && " in supplier lots"}
        {buy.arrival && buy.lead ? " · " + countOf(buy.lead, "workday") +
          (buy.delay ? " + " + countOf(buy.delay, "day") + " receiving" : "") + " · usable around " + short(buy.arrival)
          : " · confirm supplier lead time"}
      </> : "Confirm a supply date with the shop."}
    </div>}
  </div>;
}

export function DeliveryCheck({ study, tenant, company, live, requested, plant = study.plant || "", onCheck }: Props) {
  const today = todayIsoDate();
  const plants = useCatalog<PlantRecord>(tenant, "plants", live);
  const calendar = plantCalendar(plants.data?.find(p => p.company === company && p.plant_id === plant));
  const items = useCatalog<ItemRecord>(tenant, "items", live);
  const boms = useCatalog<BomRecord>(tenant, "boms", live);
  const purchase = useCatalog<PurchaseOrderRecord>(tenant, "purchase-orders", live);
  const work = useCatalog<WorkOrderRecord>(tenant, "work-orders", live);
  const stock = useQuery({
    queryKey: ["ops-multi-plant-stock", tenant, company], enabled: live, retry: false, staleTime: live ? 0 : Infinity,
    queryFn: () => bomcadApi.getMultiPlantStock(tenant, { company }),
  });
  const [batch, setBatch] = useState(String(study.quantity));
  const [date, setDate] = useState<string>();
  const [days, setDays] = useState("");
  const [useReserve, setUseReserve] = useState(false);
  const [open, setOpen] = useState(false);
  const quantity = /^\d+$/.test(batch.trim()) ? Number(batch) : 0;
  const shipDate = date ?? requested ?? "";
  const trying = date !== undefined || quantity !== study.quantity || !!days || useReserve;
  const queries = [plants, items, boms, purchase, work, stock];
  const waiting = queries.some(q => q.isFetching);
  const refresh = () => { for (const query of queries) void query.refetch(); };
  let error = "";
  let plan: Plan | undefined;
  let canResize = false;
  if (!plant) error = "Choose the plant for this build.";
  else if (study.tenant !== tenant || study.company !== company || (study.plant && study.plant !== plant)) {
    error = "Check the company and plant on the engineering study.";
  } else if (!items.data || !boms.data || !Array.isArray(stock.data?.parts) || items.isError || boms.isError || stock.isError) {
    error = "Stock or component records unavailable.";
  } else {
    try {
      const material = buildMaterials(study, plant, items.data, boms.data, stock.data.parts as MultiPlantPartDto[]);
      canResize = material.canResize;
      const arrivals = incomingMaterials(material, company, plant, today,
        purchase.isError ? [] : purchase.data ?? [], work.isError ? [] : work.data ?? [],
        (stock.data.active_transfers ?? []) as Transfer[], calendar);
      plan = deliveryPlan(material, arrivals, { calendar, today, quantity, shipDate, plant, shopDays: days ? (/^\d+$/.test(days.trim()) ? Number(days) : NaN) : undefined, useReserve });
    } catch (e) {
      error = (e as Error).message;
    }
  }
  const cutoff = plan?.cutoff ?? today;
  const late = plan && (plan.shortages.length > 0 || plan.cutoff < today);
  const bottleneck = plan?.shortages[0];
  const summary = waiting ? "Checking materials…" : plan ? headline(plan, quantity, shipDate, today) : error;
  return <section className="delivery-check" aria-label="Delivery estimate" onKeyDown={event => {
    if (event.target instanceof HTMLInputElement && event.key === "Enter") event.preventDefault();
  }}>
    <button type="button" className="delivery-summary" aria-expanded={open} onClick={() => setOpen(!open)}>
      <CalendarClock size={17} aria-hidden/>
      <span>
        <small>{trying ? "What if" : "Delivery check"} · Rev {study.toRevision} · {quantity || "—"} {study.unit}
          {shipDate && " · " + short(shipDate)}</small>
        <strong className={late || error ? "delivery-late" : ""} aria-live="polite">{summary}</strong>
        {!waiting && plan && bottleneck && <small>{stockQty(bottleneck.shortage)} {bottleneck.item.id} short
          {plan.shortages.length > 1 && " · " + (plan.shortages.length - 1) + " more parts short"}
          {plan.cutoff >= today && " by " + short(plan.cutoff)}
          {plan.reserveHelps && plan.withReserve != null && plan.withReserve > (plan.possible ?? 0)
            ? " · " + plan.withReserve + " possible using safety stock" : ""}</small>}
      </span>
      <span className="delivery-try">{open ? "Close" : "Try options"}{open ? <ChevronDown size={15}/> : <ChevronRight size={15}/>}</span>
    </button>
    {open && <div className="delivery-detail">
      <div className="delivery-inputs">
        <label className="sq-field">Try a batch
          <input inputMode="numeric" className="input" value={batch} disabled={!canResize} onChange={event => setBatch(event.target.value)}/>
        </label>
        <label className="sq-field">Try a ship date
          <input type="date" className="input" value={shipDate} onChange={event => setDate(event.target.value)}/>
        </label>
        <label className="sq-field">Shop days, total
          <input inputMode="numeric" className="input" placeholder={String(plan?.shopDays ?? "Unknown")}
            value={days} onChange={event => setDays(event.target.value)}/>
        </label>
      </div>
      {!canResize && <small>Check the engineering study before resizing this batch.</small>}
      <div className="delivery-row">
        <span>Quote unchanged · {plant} · {calendar.label}</span>
        {trying && <button type="button" className="btn-link" onClick={() => {
          setDate(undefined); setBatch(String(study.quantity)); setDays(""); setUseReserve(false);
        }}>Reset to quote</button>}
        {live && <button type="button" disabled={waiting} className="btn-link" onClick={refresh}>Refresh stock</button>}
      </div>
      {(purchase.isError || work.isError) && <span className="delivery-late">Some incoming orders are unavailable and excluded.</span>}
      {plan && !waiting && <>
        <div className="delivery-timing">
          {plan.ready && <strong>Materials {plan.ready === today ? "available today" : "expected " + short(plan.ready)}. </strong>}
          {plan.ship && late && <>Earliest ship estimate {weekday(plan.ship)}. </>}
          {plan.purchased && <>With new purchases today, {plan.shopDays == null ? "materials" : "shipment"} around {short(plan.purchased)}. </>}
          {plan.shopDays == null
            ? "Allow time for subassemblies and final assembly. Shop time is unknown."
            : countOf(plan.shopDays, "workday") + " for the shop. Confirm capacity before promising."}
        </div>
        <div className="delivery-options">
          {plan.possible !== undefined && plan.possible > 0 && plan.possible < quantity &&
            <button type="button" className="btn btn-sm" onClick={() => setBatch(String(plan.possible))}>Try {study.unit === "ea" ? countOf(plan.possible, "unit") : plan.possible + " " + study.unit}</button>}
          {plan.ship && late && <button type="button" className="btn btn-sm" onClick={() => setDate(plan.ship)}>Try {weekday(plan.ship)}</button>}
          {(useReserve || plan.reserveHelps) && <label>
            <input type="checkbox" checked={useReserve} onChange={event => setUseReserve(event.target.checked)}/> Include safety stock
          </label>}
        </div>
        {[...plan.lines].sort((a, b) => Number(b.shortage > 0) - Number(a.shortage > 0)).map(line =>
          <Part key={line.item.id} line={line} plant={plant} onCheck={onCheck} useReserve={useReserve} cutoff={cutoff}/>)}
      </>}
    </div>}
  </section>;
}
