import { sampleCompanies } from "../../lib/studios";
import type { SampleLedger } from "./InventorySample";
import type { Job } from "../issues/work";
import type { QueryClient } from "@tanstack/react-query";
import { todayIsoDate } from "../../lib/format";
import type {
  BomRecord, CustomerRecord, ItemRecord, QuoteQtyBreakOption, SalesAtpRequest, SalesAtpResponse, SalesOrderBlocker, SalesOrderDiagnosticsResponse,
  SalesOrderRecord, SalesOrdersReadinessSummaryResponse,
} from "../../types/domain";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";
import { buildMaterials, type BuildPart, type PlantBalance } from "./buildMaterials";
import { acceptedShipDate, requestedShipDate, studyOf } from "./SalesStudy";
import { nonStock, type UnifiedQuoteRow } from "./SalesQuoteModel";
import { pickupHold } from "./counterCheckout";

interface Orders { items: { id: string; data: SalesOrderRecord; archived: boolean; version: number }[] }
export interface SampleSupply { parts: MultiPlantPartDto[]; builds?: Record<string, BuildPart[]> }

function original<T>(client: QueryClient, key: string[]) {
  return client.getQueryDefaults(key).initialData as T;
}

function sampleData<T>(client: QueryClient, key: string[]) {
  return client.getQueryData<T>(key) ?? original<T>(client, key);
}

function acceptChoice(raw: Record<string, unknown>, quantity?: string) {
  const options = raw.qty_options as QuoteQtyBreakOption[] | undefined;
  if (!options?.length) return;
  const matches = options.filter(o => o.qty === quantity);
  const batch = matches[0]?.batch;
  if (raw.status !== "sent" || matches.length !== 1 || !batch || batch.qty !== quantity ||
      batch.unit_price !== matches[0].unit_price || batch.line_total !== matches[0].total_price) {
    throw new Error("Choose the quantity the customer accepted from this quote.");
  }
  return {qty_options:options.map(o => ({...o, selected:o.qty === quantity})), lines:[structuredClone(batch)]};
}

function checkAccepted(client: QueryClient, tenant: string, company: string, quote: UnifiedQuoteRow, plant: string, requested: string) {
  const stored = client.getQueryData<{quotes:{id:string; status:string; customer_id:string; qty_options?:QuoteQtyBreakOption[];
    superseded_by_quote_id?:string; converted_so_id?:string; offer_key?:string}[]}>(["sales-quotes", tenant, company])?.quotes.find(q => q.id === quote.id);
  if (stored?.superseded_by_quote_id || stored?.converted_so_id || stored?.status === "expired") {
    throw Error("This offer has closed. Open the latest quote.");
  }
  const fixedDate = acceptedShipDate(quote);
  if ((quote.offerKey && stored?.offer_key !== quote.offerKey) || (fixedDate && fixedDate !== requested)) {
    throw Error("Use the exact quantity and terms the customer accepted.");
  }
  if (!quote.qtyOptions.length) return;
  const original = stored?.qty_options?.find(o => o.selected)?.batch;
  const selected = quote.qtyOptions.filter(o => o.selected);
  const choice = selected[0], batch = choice?.batch;
  const line = quote.lines[0];
  const study = studyOf(quote);
  const date = requestedShipDate(quote);
  if (stored?.status !== "approved" || stored.customer_id !== quote.customerId || !original ||
      selected.length !== 1 || !batch || quote.lines.length !== 1 || !line || !study ||
      JSON.stringify(original) !== JSON.stringify(batch) ||
      (quote.status !== "accepted" && quote.status !== "approved") || quote.convertedSoId ||
      choice.qty !== batch.qty || line.qty !== batch.qty || line.item_id !== batch.item_id ||
      line.unit_price !== batch.unit_price || line.description !== batch.description ||
      batch.line_total !== choice.totalPrice || choice.unitPrice !== line.unit_price ||
      study.quantity !== Number(choice.qty) || plant !== study.plant || (date && date !== requested) ||
      JSON.stringify(batch.configuration_json) !== JSON.stringify(line.configuration_json) ||
      JSON.stringify(batch.configured_bom_json) !== JSON.stringify(line.configured_bom_json)) {
    throw new Error("Create the order for the exact quantity and terms the customer accepted.");
  }
}

export function recordSampleQuote(client: QueryClient, tenant: string, company: string, id: string, status: string,
  order?: string, customerPo?: string, selectedQty?: string, expected?: string, buyer?: string) {
  if (expected) {
    const current = client.getQueryData<{quotes:Record<string,unknown>[]}>(["sales-quotes", tenant, company])?.quotes.find(q => q.id === id);
    if (!current || current.offer_key !== expected || (status === "approved" && current.status !== "sent") ||
        (status === "sent" && current.status !== "draft") || current.superseded_by_quote_id) {
      throw Error("The quote changed. Open the latest offer before recording this reply.");
    }
  }
  client.setQueryData<{quotes: Record<string, unknown>[] }>(["sales-quotes", tenant, company], (data) => data && ({
    ...data,
    quotes: data.quotes.map((q) => q.id !== id ? q : {
      ...q, ...(status === "approved" && acceptChoice(q, selectedQty)),
      status, lifecycle_status: status, converted_so_id: order, ...(customerPo && { customer_po: customerPo }),
      ...(buyer && { buyer_note:buyer }),
      ...(status === "sent" && { sent_by: "You", sent_by_me: true }),
    }),
  }));
}

export function sampleQuoteOrder(client: QueryClient, tenant: string, company: string, quote: UnifiedQuoteRow,
  plant: string, customerPo: string, parts: Record<number, string>, requestedDate: string) {
  checkAccepted(client, tenant, company, quote, plant, requestedDate);
  if (quote.customerPo && customerPo.trim() && quote.customerPo !== customerPo.trim()) {
    throw Error("Keep the PO supplied with the acceptance.");
  }
  const customer = sampleData<{items: {data: CustomerRecord}[]}>(client, ["master-customers-cpq", tenant])
    .items.find(({data}) => data.id === quote.customerId)?.data;
  const orders = sampleData<Orders>(client, ["master-sales-orders", tenant]);
  const date = todayIsoDate();
  let number = 1001 + orders.items.length;
  const next = () => `SO-${date.slice(0, 4)}-${number}`;
  while (orders.items.some((o) => o.id === next())) number++;
  const study = studyOf(quote);
  const variant = study && [study.partId, study.toRevision, quote.id].join("-");
  const order: SalesOrderRecord = {
    id: next(), company, customer_id: quote.customerId, customer_po: quote.customerPo || customerPo.trim() || undefined,
    order_date: date, requested_date: requestedDate, plant_id: plant, currency: "USD", status: "confirmed",
    payment_terms_days: quote.paymentDays ?? customer?.payment_terms_days ?? 30,
    bill_to: customer?.billing_address, ship_to: customer?.shipping_address,
    lines: quote.lines.map(({qty, ...line}, i) => ({
      ...line, qty_ordered: qty, qty_shipped: "0", requested_date: requestedDate,
      configuration_json: { ...line.configuration_json, quote_id: quote.id },
      item_id: (i === 0 && variant) || line.item_id || line.configured_sku || parts[line.line_no],
      configured_sku: i === 0 && variant ? variant : line.configured_sku,
    })),
  };
  saveSampleOrder(client, tenant, order);
  recordSampleQuote(client, tenant, company, quote.id, "converted", order.id);
  return order.id;
}

export function saveSampleOrder(client: QueryClient, tenant: string, order: SalesOrderRecord) {
  const key = ["master-sales-orders", tenant];
  const {items} = sampleData<Orders>(client, key);
  if (items.some((o) => o.id === order.id)) throw new Error("That order number is already in use.");
  const next = { items: [{ id: order.id, data: order, version: 1, archived: false }, ...items] };
  refreshSampleSupply(client, tenant, order.company, next);
  client.setQueryData(key, next);
}

interface PickupEdit {
  expected_version: number;
  requested_date: string;
  staff_note: string;
}

export function changeSampleHold(client: QueryClient, tenant: string, order: SalesOrderRecord, edit: PickupEdit | "release") {
  const key = ["master-sales-orders", tenant];
  const { items } = sampleData<Orders>(client, key);
  const entry = items.find(row => row.id === order.id && row.data.company === order.company);
  if (!entry || entry.archived || !pickupHold(entry.data) || entry.data.status !== "confirmed" ||
      entry.data.lines.some(line => Number(line.qty_shipped))) {
    throw new Error("Reopen this order to check whether it was collected.");
  }
  const data = { ...entry.data };
  if (edit !== "release") {
    if (entry.version !== edit.expected_version) throw new Error("This pickup changed. Review the latest details before editing it.");
    if (!edit.requested_date || edit.requested_date < data.order_date) throw new Error("Check the pickup date.");
    if (Array.from(edit.staff_note).length > 240) throw new Error("Enter a pickup note of up to 240 characters.");
    const line = data.lines[0];
    const hold = { tax_rate: pickupHold(data)?.taxRate, staff_note: edit.staff_note.trim() || undefined };
    data.requested_date = edit.requested_date;
    data.lines = [{ ...line, requested_date: edit.requested_date, configuration_json: { ...line.configuration_json, pickup_hold: hold } }];
  } else {
    data.status = "cancelled";
  }
  const next = { items: items.map(row => row === entry ? { ...row, data, version: row.version + 1 } : row) };
  refreshSampleSupply(client, tenant, order.company, next);
  client.setQueryData(key, next);
  if (edit === "release") client.setQueryData<SalesOrderDiagnosticsResponse>(["sales-order-diagnostics", tenant, order.id, order.company],
    old => old && { ...old, order: data, pickup: undefined, can_ship: false, blockers: [], error_count: 0, warning_count: 0 });
}

const decimal = (value: number) => String(Number(value.toFixed(6)));

function allocate(plant: PlantBalance | undefined, qty: number) {
  if (!plant || qty <= 0) return;
  plant.open_demand_qty = decimal(Number(plant.open_demand_qty) + qty);
  plant.net_atp = decimal(Number(plant.net_atp) - qty);
  plant.transferable_qty = decimal(Math.max(0, Number(plant.transferable_qty) - qty));
}

// The initial stock includes the original order. Allocate additional orders in
// entry order, so a later sale cannot use the same shelf balance a second time.
export function refreshSampleSupply(client: QueryClient, tenant: string, company: string, next?: Orders) {
  const ordersKey = ["master-sales-orders", tenant];
  const stockKey = ["ops-multi-plant-stock", tenant, company];
  const readyKey = ["sales-orders-readiness", tenant, company];
  const base = original<Orders>(client, ordersKey);
  if (!base) return;
  const orders = next ?? sampleData<Orders>(client, ordersKey);
  const entered = orders.items.filter(o => o.data.company === company && !base.items.some(b => b.id === o.id));
  if (!entered.length) return;
  const added = entered.filter(o => !o.archived && o.data.status !== "cancelled").reverse();
  const stock = sampleData<SampleSupply>(client, stockKey);
  const originalStock = original<SampleSupply>(client, stockKey);
  const parts: MultiPlantPartDto[] = stock.parts.map((row) => {
    const start = originalStock.parts.find((p) => p.part_id === row.part_id);
    return { ...row, by_plant: row.by_plant.map((p) => {
      const initial = start?.by_plant.find((b) => b.plant_id === p.plant_id);
      const change = Number(p.available) - Number(initial?.available ?? 0);
      return { ...p, customer_orders: [...(initial?.customer_orders ?? [])], open_demand_qty: initial?.open_demand_qty ?? "0",
        net_atp: decimal(Number(initial?.net_atp ?? 0) + change),
        transferable_qty: decimal(Math.max(0, Number(initial?.transferable_qty ?? 0) + change)) };
    }) };
  });
  const current = <T,>(name: string) => sampleData<{items: {data: T; archived?: boolean}[]}>(client, ["master", tenant, name])
    ?.items.filter(r => !r.archived).map(r => r.data) ?? [];
  const items = current<ItemRecord>("items");
  const boms = current<BomRecord>("boms");
  const visits = client.getQueriesData<Job[]>({ queryKey: ["service-jobs", tenant] })[0]?.[1] ?? [];
  const builds: Record<string, BuildPart[]> = {};
  const initial = original<SalesOrdersReadinessSummaryResponse>(client, readyKey);
  const summary = { ...initial, by_order: { ...initial.by_order } };
  const customers = sampleData<{items: {data: CustomerRecord}[]}>(client, ["master-customers-cpq", tenant]);
  const value = (o: SalesOrderRecord, open = true) => o.lines.reduce((sum, line) =>
    sum + (Number(line.qty_ordered) - (open ? Number(line.qty_shipped ?? 0) : 0)) * Number(line.unit_price), 0);
  const shop = tenant === sampleCompanies.smb_general.slug;
  const positions = shop ? sampleData<SampleLedger>(client, ["ledger-stock", tenant])?.positions : undefined;
  for (const { id, data: order, version } of added) {
    const blockers: SalesOrderBlocker[] = [];
    const customer = customers.items.find((c) => c.data.id === order.customer_id)?.data;
    const exposure = [...base.items, ...added].reduce((sum, item) =>
      sum + (item.data.customer_id === order.customer_id ? value(item.data) : 0), 0);
    const local = (part: string, plant = order.plant_id) =>
      parts.find(p => p.part_id === part)?.by_plant.find(p => p.plant_id === plant);
    const study = studyOf(order);
    if (study && order.status === "confirmed" && !items.some(item => item.id === order.lines[0].item_id)) {
      const plan = buildMaterials(study, order.plant_id, items, boms, parts).plan(study.quantity);
      builds[id] = plan.parts;
      for (const part of plan.parts) allocate(local(part.item.id), part.required - part.make);
    }
    const committed = ["confirmed", "in_production", "partially_shipped"].includes(order.status ?? "");
    const lines = order.lines.map((line) => {
      const override = line.configuration_json?.fulfillment_plant_id;
      const plant = local(line.item_id, typeof override === "string" && override.trim() ? override.trim() : order.plant_id);
      const qty = Math.max(0, Number(line.qty_ordered) - Number(line.qty_shipped ?? 0));
      const ahead = Number(plant?.open_demand_qty ?? 0);
      const available = Math.max(0, Number(plant?.available ?? 0) - ahead);
      const kind = items.find(item => item.id === line.item_id)?.kind;
      const short = nonStock(kind) ? "0" : decimal(Math.max(0, qty - available));
      if (plant && qty > 0 && !nonStock(kind) && committed) {
        allocate(plant, qty);
        const requested = line.requested_date ?? order.requested_date;
        const orders = plant.customer_orders ??= [];
        const same = orders.find(o => o.order_id === id && o.requested_date === requested);
        if (same) same.quantity = decimal(Number(same.quantity) + qty);
        else orders.push({ order_id: id, customer: customer?.name ?? order.customer_id, requested_date: requested, quantity: decimal(qty) });
      }
      const pending = qty > 0 && kind === "service" && visits.find(({visit}) => {
        const sold = visit.appointment?.sales_line;
        return sold?.order_id === id && sold.line_no === line.line_no && visit.status !== "completed";
      });
      if (pending) blockers.push({
        line_no: line.line_no, code: "SERVICE_VISIT", department: "Operations", severity: "error",
        title: `${line.description} · Job ${pending.visit.visit_id} is scheduled for ${pending.visit.visit_date}`,
        detail: `Complete the visit before recording delivery of line ${line.line_no}.`,
        suggested_action: "Open the job to check the appointment, crew and any open tickets.",
      });
      if (short !== "0") blockers.push({
        line_no: line.line_no, code: "STOCK_PARTIAL_SHORTAGE", department: "Operations", severity: "error",
        title: `${line.item_id} · ${short} ${line.unit} short`,
        detail: `Line ${line.line_no} needs ${line.qty_ordered} ${line.unit}. ${order.plant_id} has ${decimal(available)} after earlier orders.`,
        suggested_action: "Check another plant or receive more stock before promising delivery.",
      });
      return {
        ...line, part_id: line.item_id, qty_shipped: line.qty_shipped ?? "0", qty_open: decimal(qty),
        on_hand: plant?.unrestricted ?? "0", available: decimal(available), earlier_demand: decimal(ahead),
        shortfall: short, short_by_date: short,
        status: kind && nonStock(kind) ? kind : short === "0" ? "available" : available > 0 ? "partial" : "short",
      };
    });
    const diagnostics: SalesOrderDiagnosticsResponse = {
      company, order, line_availability: lines, blockers, error_count: blockers.length, warning_count: 0, can_ship: order.status !== "shipped" && !blockers.length,
      customer: { id: order.customer_id, name: customer?.name ?? order.customer_id, credit_hold: false, tax_exempt: customer?.tax_exempt,
        open_ar_estimate: "0", this_order_open_value: value(order).toFixed(2),
        other_open_so_backlog: (exposure - value(order)).toFixed(2), order_total: value(order, false).toFixed(2),
        total_exposure: exposure.toFixed(2) },
    };
    const [line] = order.lines;
    if (positions && order.status === "confirmed" && order.lines.length === 1 && diagnostics.can_ship &&
        !order.billing_block && !order.delivery_block && !Number(line.qty_shipped) && order.currency === "USD" &&
        Number(line.unit_price) > 0 && !line.wbs_id && !line.is_configured_mto && !line.configuration_json?.fulfillment_plant_id &&
        !nonStock(items.find(item => item.id === line.item_id)?.kind)) {
      const shelves = positions.filter(p =>
        p.plant === order.plant_id && p.part_id === line.item_id && p.bucket.kind === "unrestricted" &&
        p.base_unit === line.unit && Number(p.available) >= Number(line.qty_ordered),
      ).map(p => ({
        storage_location: p.storage_location, lot_id: p.lot_id || undefined,
        serial_no: p.serial_no || undefined, available: line.qty_ordered,
      }));
      if (shelves.length) diagnostics.pickup = { order_version: version, line_no: line.line_no, plant: order.plant_id, shelves };
    }
    client.setQueryData(["sales-order-diagnostics", tenant, id, company], diagnostics);
    if (order.status === "shipped") continue;
    summary.open_orders++;
    if (blockers.length) summary.needs_attention++;
    else summary.ready_to_ship++;
    summary.open_order_value = (Number(summary.open_order_value) + value(order)).toFixed(2);
    summary.by_order[id] = {
      can_ship: diagnostics.can_ship, error_count: blockers.length, warning_count: 0,
      top_blocker_code: blockers[0]?.code, top_blocker_department: blockers[0]?.department,
      top_blocker_title: blockers[0]?.title, blocker_departments: blockers.length ? ["Operations"] : [],
    };
  }
  client.setQueryData(readyKey, summary);
  client.setQueryData(stockKey, { ...stock, parts, builds });
}

export function checkSampleStock(client: QueryClient, tenant: string, request: SalesAtpRequest): SalesAtpResponse {
  const company = request.company!;
  const stock = sampleData<SampleSupply>(client, ["ops-multi-plant-stock", tenant, company]);
  const part = stock.parts.find((p) => p.part_id === request.part_id);
  const plant = request.requested_plant || part?.by_plant[0]?.plant_id || "";
  const order = request.sales_order_id && client.getQueryData<SalesOrderDiagnosticsResponse>(
    ["sales-order-diagnostics", tenant, request.sales_order_id, company]);
  const first = order && order.order.plant_id === plant && order.line_availability.find((l) =>
    l.item_id === request.part_id && (request.sales_order_line === undefined || l.line_no === request.sales_order_line));
  const stocks = (part?.by_plant ?? []).map((p) => {
    const earlier = first && p.plant_id === plant && "earlier_demand" in first
      ? Number(first.earlier_demand) : Number(p.open_demand_qty);
    const available = Math.max(0, Number(p.available) - earlier);
    return { plant: p.plant_id, on_hand: p.unrestricted, available: decimal(available), earlier_demand: decimal(earlier) };
  });
  const local = stocks.find((p) => p.plant === plant)?.available ?? "0";
  const requested = Number(request.qty_requested);
  const covered = Math.min(Number(local), requested);
  const today = todayIsoDate();
  return {
    company, part_id: request.part_id, requested_plant: plant, source_plant: plant,
    qty_requested: String(request.qty_requested), requested_date: request.requested_date ?? today, promised_date: today,
    promised_qty: decimal(covered), shortage_qty: decimal(requested - covered), local_available: local,
    can_promise_on_time: covered === requested && today <= (request.requested_date ?? today),
    fulfillment_path: "local", plant_stocks: stocks, cross_plant_legs: [], scheduled_receipts: [],
    rescue_sto_recommended: false,
    legs: covered > 0 ? [{ qty: decimal(covered), available_date: today, source_company: company, source_plant: plant, kind: {kind:"local_unrestricted"} }] : [],
  };
}
