import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { todayIsoDate } from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import type { BomRecord, ItemRecord, PurchaseOrderRecord, SalesOrderRecord, WorkOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { dayAfter } from "../issues/visitDates";
import { repeatStudy } from "./repeatOffer";
import { changeIdentity } from "../issues/engineeringReview";
import { plantCalendar } from "./plantCalendar";
import { DeliveryCheck } from "./DeliveryCheck";
import { buildMaterials } from "./buildMaterials";
import { deliveryPlan, incomingMaterials, type Scenario } from "./deliveryPlan";
import type { MultiPlantPartDto } from "./InventoryRemnantsView";

const { slug: tenant, code: company } = sampleCompanies.hardware_d2c;
const plant = "SP-US01", root = "SP-UNIT-01", core = "SP-CORE-01", board = "SP-PCBA-01", clamp = "SP-CLAMP-01";
const today = "2026-12-15", friday = "2026-12-18";
const study: QuoteStudy = {
  tenant, company, bomId: "BOM-SP-UNIT-01", plant, partId: root, partName: "Ranch monitor", unit: "ea",
  effectiveDate: today, fromRevision: "A", toRevision: "B", quantity: 12, change: "Double the core",
  description: "Monitor with two sealed cores", currentMaterialCost: 675, materialCost: 1233,
  targetMargin: 30, unitPrice: "146.79",
  components: [{part_id: core, qty_required: "24", unit: "ea"}, {part_id: clamp, qty_required: "12", unit: "ea"}],
  evidence: {
    effectiveDate: today, currentPart: core, proposedPart: core, currentQty: "1", proposedQty: "2",
    unit: "ea", basis: "per assembly", reason: "", measurement: "", shortages: "", orderImpact: "",
    workOrders: [], salesOrders: [],
  },
};
const calendar = plantCalendar({calendar_code: "STD", country_iso2: "US"});
const scenario: Scenario = { calendar, today, plant, quantity: 12, shipDate: friday, useReserve: false };
const po: PurchaseOrderRecord = {
  id: "PO-220", company, plant_id: plant, status: "partially_received", order_date: today,
  vendor_id: "V-CIRCUIT", currency: "USD", expected_date: today, vendor_confirmed_date: friday,
  lines: [{ line_no: 1, item_id: board, description: "Board", unit_cost: "6", unit: "ea", qty_ordered: "24", qty_received: "3" }],
};

function data() {
  const client = new QueryClient();
  loadBrowserRecords(client);
  const read = <T,>(key: string[]) => structuredClone(client.getQueryDefaults(key).initialData as T);
  const master = <T,>(name: string) => read<{items: {data:T}[]}>(["master", tenant, name]).items.map(i => i.data);
  const items = master<ItemRecord>("items");
  const boms = master<BomRecord>("boms");
  const parts = read<{parts: MultiPlantPartDto[]}>(["ops-multi-plant-stock", tenant, company]).parts;
  const supply = (id: string) => parts.find(p => p.part_id === id)!.by_plant[0];
  const materials = (proposal = study) => buildMaterials(proposal, plant, items, boms, parts);
  return { client, items, boms, supply, materials };
}

afterEach(() => { cleanup(); vi.restoreAllMocks(); });

it("uses existing cores first, preserves older demand and does not ship the twelve original monitors", () => {
  const { materials, supply } = data();
  supply(core).available = "7";
  supply(core).open_demand_qty = "2";
  supply(board).open_demand_qty = "1";
  const plan = deliveryPlan(materials(), [], scenario);
  expect(plan.lines.find(p => p.item.id === core)).toMatchObject({required: 24, make: 19});
  expect(plan.shortages[0]).toMatchObject({required: 19, shortage: 17, earlier: 1, reserve: 15});
  expect(plan.possible).toBe(3);
  expect(plan.shopDays).toBeNull();
  expect(plan.ship).toBeUndefined();
  expect(plan.purchased).toBe("2027-01-06");
  expect(plan.shortages[0].buy).toMatchObject({quantity: 50, lead: 14});
  const withReserve = deliveryPlan(materials(), [], {...scenario, useReserve: true, shopDays: 2});
  expect(withReserve.possible).toBe(11);
  expect(withReserve.shortages[0].shortage).toBe(2);
  expect(withReserve.purchased).toBe("2027-01-08");
});

it("keeps supplier dates, receipt processing and assembly separate without counting a partially received order twice", () => {
  const { materials, supply, items } = data();
  supply(board).open_po_qty = "21";
  supply(board).net_atp = "24";
  items.find(i => i.id === board)!.plant_mrp![plant].gr_processing_days = 1;
  items.find(i => i.id === core)!.plant_mrp = { [plant]: { in_house_production_days: 2 } };
  items.find(i => i.id === root)!.plant_mrp = { [plant]: { in_house_production_days: 1 } };
  const input = materials();
  const receipts = incomingMaterials(input, company, plant, today, [po], [], []);
  expect(receipts).toMatchObject([{id: "PO-220", quantity: 21, date: friday, available: "2026-12-21"}]);
  const check = deliveryPlan(input, receipts, scenario);
  expect(check).toMatchObject({possible: 1, cutoff: today, ready: "2026-12-21", shopDays: 3, ship: "2026-12-24"});
  expect(check.purchased).toBeUndefined();
  expect(check.shortages[0].buy).toBeUndefined();
  expect(check.shortages[0].expedite).toMatchObject([{id: "PO-220", units: 21, by: "2026-12-14"}]);
  const later = deliveryPlan(input, receipts, {...scenario, shipDate: "2026-12-24"});
  expect(later.shortages).toHaveLength(0);
  expect(later.possible).toBe(12);
  expect(later.lines.find(p => p.item.id === board)?.inbound).toBe(21);
});

it("holds back undated, late, at-risk, draft, assigned and mismatched orders", () => {
  const { materials, supply } = data();
  supply(board).open_po_qty = "21";
  const input = materials();
  const held: PurchaseOrderRecord[] = [
    {...po, status: "draft"}, {...po, vendor_ack_status: "at_risk"},
    {...po, vendor_confirmed_date: undefined, expected_date: undefined},
    {...po, vendor_confirmed_date: "2026-11-01"}, {...po, plant_id: "ELSEWHERE"},
    {...po, company: "ALTERNATE"}, {...po, lines: [{...po.lines[0], work_order_id: "WO8"}]},
    {...po, lines: [{...po.lines[0], unit: "roll"}]},
  ];
  const receipts = (records: PurchaseOrderRecord[]) => incomingMaterials(input, company, plant, today, records, [], []);
  expect(receipts(held)).toEqual([]);
  expect(receipts([po, {...po, id: "EXCESS"}])).toEqual([]);
  expect(deliveryPlan(input, receipts(held), scenario).shortages[0].undated).toBe(21);
});

it("nets released unassigned cores and actual transfer quantities against nested demand", () => {
  const { materials, supply } = data();
  supply(core).open_wo_qty = "14";
  supply(core).in_transit_in = "7";
  const job: WorkOrderRecord = { id: "WO2", company, plant_id: plant, item_id: core, revision: "A",
    qty_ordered: "20", qty_completed: "5", qty_scrapped: "1", start_date: today, due_date: friday, status: "released" };
  const transfer = { sto_id: "T1", part_id: core, to_plant_id: plant, qty_in_transit: "7", due_date: friday };
  const input = materials();
  const receipts = incomingMaterials(input, company, plant, today, [],
    [job, {...job, sales_order_id: "SO6"}, {...job, status: "on_hold"}], [transfer]);
  expect(receipts.map(r => r.quantity)).toEqual([14, 7]);
  const check = deliveryPlan(input, receipts, scenario);
  expect(check.lines.find(p => p.item.id === core)).toMatchObject({required: 24, inbound: 21, make: 3});
  expect(check.lines.find(p => p.item.id === board)?.required).toBe(3);
  expect(check.ready).toBe(friday);
  expect(check.ship).toBeUndefined();
});

it("preserves fixed parts and scrap when resizing and refuses a changed basis", () => {
  const { boms, materials } = data();
  const lines = boms.find(b => b.parent_item_id === root)!.lines;
  lines.find(l => l.component_item_id === clamp)!.fixed_qty = true;
  lines.find(l => l.component_item_id === core)!.component_scrap_pct = "25";
  const fixed = { ...study, components: [{part_id: core, qty_required: "30", unit: "ea"}, {part_id: clamp, qty_required: "1", qty_fixed: "1", unit: "ea"}]};
  const parts = materials(fixed).plan(4).parts;
  expect(parts.find(p => p.item.id === clamp)?.required).toBe(1);
  expect(parts.find(p => p.item.id === core)?.required).toBe(10);
  expect(materials().canResize).toBe(false);
  expect(() => materials().plan(4)).toThrow(/engineering study/);
  expect(materials().plan(12).parts.find(p => p.item.id === clamp)?.required).toBe(12);
});

it("tries a smaller batch and safety stock in the browser without a write or change to the quote", () => {
  const {client} = data();
  const requests = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const submit = vi.fn();
  const proposal = structuredClone(study);
  render(<QueryClientProvider client={client}>
    <form onSubmit={submit}><DeliveryCheck study={proposal} tenant={tenant} company={company}
      live={false} requested={dayAfter(todayIsoDate(), 12)}/></form>
  </QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", {name: /Try options/}));
  expect(screen.getByText(/Parts for 1 of 12/)).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Shop days, total"), {target: {value: "2"}});
  fireEvent.click(screen.getByLabelText("Include safety stock"));
  expect(screen.getByText(/9 of 12 possible by/)).toBeInTheDocument();
  fireEvent.change(screen.getByLabelText("Try a batch"), {target: {value: "8"}});
  expect(screen.getByText(/Could ship/)).toBeInTheDocument();
  expect(screen.getByText("Uses 13 from reserve")).toBeInTheDocument();
  fireEvent.click(screen.getByRole("button", {name: "Reset to quote"}));
  expect(screen.getByLabelText("Try a batch")).toHaveValue("12");
  expect(submit).not.toHaveBeenCalled();
  expect(requests).not.toHaveBeenCalled();
  expect(proposal).toEqual(study);
});

it("uses the plant working week and closures for receiving, assembly and the last possible start", () => {
  expect(calendar.shift(friday, 2)).toBe("2026-12-22");
  expect(calendar.shift("2026-12-20", 2, -1)).toBe("2026-12-16");
  expect(calendar.shift("2026-12-24", 1)).toBe("2026-12-28");
  const saturday = plantCalendar({calendar_code: "US-6DAY", country_iso2: ""});
  expect(saturday.shift(friday, 2)).toBe("2026-12-21");
  expect(saturday.shift("2026-12-24", 1)).toBe("2026-12-26");
  const continuous = plantCalendar({calendar_code: "24X7", country_iso2: "US"});
  expect(continuous.shift("2026-12-24", 1)).toBe("2026-12-25");
  expect(continuous.shift(friday, 2)).toBe("2026-12-20");
});

it("rebuilds a changed order from the active BOM with distinct review evidence for every batch", () => {
  const { boms, items } = data();
  const old = { ...study, ticketId: "ECO-112", evidence: {...study.evidence!, salesOrders: ["SO-101"]} };
  const order: SalesOrderRecord = {
    id: "SO-109", company, plant_id: plant, customer_id: "C-RANCH", order_date: today, currency: "USD",
    lines: [{line_no: 10, item_id: "CUSTOM-SKU", unit: "ea", description: study.description, qty_ordered: "12",
      unit_price: "171.43", is_configured_mto: true, configuration_json: {study: old}}],
  };
  const again = (quantity: number, id: string) => repeatStudy(tenant, order, quantity, today, id, items, boms);
  const sized = again(8, "new");
  expect(sized).toMatchObject({quantity: 8, materialCost: 822, currentMaterialCost: 450, unitPrice: "",
    evidence: {repeatRequest: "new", salesOrders: [], workOrders: []}});
  expect(Number(sized.components.find(c => c.part_id === core)?.qty_required)).toBe(16);
  expect(sized.ticketId).toBeUndefined();
  expect(old.ticketId).toBe("ECO-112");
  expect(changeIdentity(again(12, "first"))).not.toBe(changeIdentity(again(12, "second")));
  expect(() => again(0, "none")).toThrow(/whole units/);
  boms.find(b => b.parent_item_id === root)!.revision = "C";
  expect(() => again(12, "invalid")).toThrow(/active bill/);
});

it("protects the boards needed by an earlier unstarted batch and nets the child work already issued", () => {
  const { materials, supply } = data();
  supply(core).open_demand_qty = "24";
  supply(clamp).open_demand_qty = "12";
  const forecast = () => deliveryPlan(materials(), [], {...scenario, quantity: 8});
  const mainboards = () => forecast().lines.find(p => p.item.id === board);
  expect(forecast()).toMatchObject({possible: 0, withReserve: 0, reserveHelps: true});
  expect(deliveryPlan(materials(), [], {...scenario, quantity: 8, useReserve: true}).shortages[0].shortage).toBe(22);
  expect(mainboards()).toMatchObject({required: 16, earlier: 24, earlierBuild: 24, shortage: 37});
  supply(core).open_wo_qty = "16";
  supply(board).open_demand_qty = "16";
  expect(mainboards()).toMatchObject({required: 16, earlier: 24, earlierBuild: 8, shortage: 37});
  supply(core).open_wo_qty = "24";
  supply(board).open_demand_qty = "24";
  expect(mainboards()).toMatchObject({required: 16, earlier: 24, earlierBuild: 0, shortage: 37});
  supply(core).available = "6";
  supply(core).open_wo_qty = "0";
  supply(board).open_demand_qty = "0";
  expect(mainboards()).toMatchObject({required: 16, earlier: 18, earlierBuild: 18, shortage: 31});
});
