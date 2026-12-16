import { afterEach, expect, it, vi } from "vitest";
import { useEffect } from "react";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { useQueryClient } from "@tanstack/react-query";
import { jsonResp, renderLive } from "../../test/liveView";
import { resolveRouteTarget } from "../../lib/routing";
import { emitNavHints } from "../../lib/navHints";
import { todayIsoDate } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { BusinessProfile } from "../../types/domain";
import { MaterialsBomView } from "./MaterialsBomView";
import { ChangesEcoView } from "./ChangesEcoView";
import { nextRevisionLabel } from "./ecoDraft";
import { quoteStudyKey, type QuoteStudy } from "./quoteStudy";
import { restoreKey } from "../issues/StudyReview";

afterEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

function Engineering({ returned }: { returned?: QuoteStudy }) {
  const { destination, activeTenant } = useAppState();
  const client = useQueryClient();
  useEffect(() => {
    if (returned) client.setQueryData(restoreKey(activeTenant, returned.company, returned.bomId), returned);
  }, [client, returned, activeTenant]);
  if (destination === "ops.quotes") {
    const study = client.getQueryData<QuoteStudy>(quoteStudyKey(activeTenant, "US01"));
    return <output aria-label="Received in Sales">{JSON.stringify(study)}</output>;
  }
  return destination === "eng.eco" ? <ChangesEcoView /> : <MaterialsBomView />;
}

function setup({ edit = true, price = "2.50", missingOrders = false, sales = false, list = "19.75",
  profile = "enterprise_mfg" as BusinessProfile } = {}, returned?: QuoteStudy) {
  const writes: unknown[] = [];
  const ticket = returned && { key: returned.ticketId, company: returned.company, status: "returned",
    custom_fields: { change_study: returned } };
  const item = (id: string, cost: string) => ({ id, data: {
    id, name: id, company: "US01", base_unit: "ea", kind: "purchased", standard_unit_cost_6dp: cost,
    default_sell_price: id === "UNIT" ? list : undefined,
  } });
  const bom = (id: string, component: string, qty: string) => ({ id, data: {
    id, parent_item_id: id, company: "US01", revision: "C", plant_id: "A1", base_qty: "1",
    lines: [{ component_item_id: component, unit: "ea", qty_per: qty }],
  } });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (init?.method && init.method !== "GET") {
      const body = JSON.parse(String(init.body));
      writes.push(body);
      return ok({ eco: body });
    }
    if (path.endsWith("/master/items")) return ok({ items: [
      item("CORE", price), item("CLIP", "0.20"), item("UNIT", "95"), item("DOWEL", "3.00"),
    ] });
    if (path.endsWith("/master/boms")) return ok({ items: [bom("UNIT", "CORE", "2"), bom("CORE", "CLIP", "4")] });
    if (path.endsWith("/issues/projects")) return ok([]);
    if (path.endsWith("/issues")) return ok({ items: ticket ? [ticket] : [], total: ticket ? 1 : 0 });
    if (path.endsWith("/issues/ENG-1")) return ok({ issue: ticket });
    if (path.endsWith("/ops/multi-plant-stock")) return ok({ parts: [
      { part_id: "CORE", by_plant: [{ plant_id: "A1", net_atp: "25" }] },
      { part_id: "CLIP", by_plant: [{ plant_id: "A1", net_atp: "92" }] },
    ] });
    if (path.endsWith("/where-used")) {
      if (missingOrders) return jsonResp({}, 403);
      const parent = (bom_id: string, so: string, wo: string) => ({
        bom_id, depth: 1, parent_part_id: bom_id, open_sales_orders: 1, open_work_orders: 1,
        open_sales_order_ids: [so], open_work_order_ids: [wo],
      });
      return ok({ parents: path.endsWith("/UNIT/where-used") ? [parent("SET", "SO1", "WO2")] :
        [parent("UNIT", "SO1", "WO1"), parent("UNRELATED", "SO3", "WO3")] });
    }
    return ok({});
  });
  renderLive("fabrication", profile, <Engineering returned={returned} />, {
    capabilities: { can_edit_engineering_master: edit, can_write_sales: sales },
  });
  return writes;
}

const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });

it("recalculates the entire assembly, limits affected orders to this branch, and carries one proposed change into a draft", async () => {
  const writes = setup();
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  change("Study batch", "10");
  fireEvent.click(within(drawer).getByRole("button", { name: "Increase proposed quantity by one" }));
  expect(drawer).toHaveTextContent("$50.00");
  expect(drawer).toHaveTextContent("$75.00");
  expect(drawer).toHaveTextContent("+$25.00");
  expect(drawer).toHaveTextContent("Short 5");
  expect(drawer).toHaveTextContent("Short 28");
  expect(await within(drawer).findByText("WO2")).toBeVisible();
  expect(within(drawer).getAllByText("SO1")).toHaveLength(1);
  expect(drawer).toHaveTextContent("WO1");
  expect(drawer).not.toHaveTextContent(/SO3|WO3/);
  fireEvent.click(within(drawer).getByRole("button", { name: "Draft ECO" }));
  expect(await screen.findByLabelText("From Revision")).toHaveValue("C");
  expect(screen.getByLabelText("To Revision")).toHaveValue("D");
  expect(screen.getByLabelText("Manufacturing Process")).toHaveValue("assembly");
  expect(screen.getByLabelText("Part ID")).toHaveValue("UNIT");
  expect(screen.getByLabelText("Component Part ID")).toHaveValue("CORE");
  expect(writes).toHaveLength(0);
  fireEvent.click(screen.getByRole("button", { name: "Create ECO" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({
    part_id: "UNIT", from_rev: "C", to_rev: "D", process_kind: "assembly",
    reason: expect.stringContaining("+$25.00"),
    bom_changes: [expect.objectContaining({ action: "change_qty", part_id: "CORE", qty_per: "3", unit: "ea" })],
  });
  expect(writes[0]).toMatchObject({ reason: expect.stringContaining("CLIP · Short 28") });
});

it.each([["C", "D"], ["Z", "AA"], ["AZ", "BA"], ["AA", "AB"], ["009", "010"], ["R-07", "R-08"]])(
  "suggests the next revision after %s", (current, next) => {
    expect(nextRevisionLabel(current)).toBe(next);
  },
);

it.each(["", "&example=bracket"])("keeps workspace study defaults and unknown costs on the change link (%s)", async suffix => {
  const { destination, navHints } = resolveRouteTarget("#engineering/materials?tab=change" + suffix);
  expect(destination).toBe("eng.materials");
  emitNavHints(navHints!);
  const writes = setup({ edit: false, price: "", missingOrders: true, profile: "hardware_d2c" });
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  expect(within(drawer).getByLabelText("Study batch")).toHaveValue(1);
  expect(within(drawer).getByLabelText("Current component")).toHaveDisplayValue("CORE");
  change("Proposed quantity", "3");
  expect(drawer).toHaveTextContent("Cost pending");
  expect(drawer).not.toHaveTextContent("$0.00");
  expect(await within(drawer).findByText(/Couldn’t check open orders/)).toBeVisible();
  expect(within(drawer).queryByRole("button", { name: "Draft ECO" })).toBeNull();
  expect(within(drawer).queryByRole("button", { name: "Draft quote" })).toBeNull();
  fireEvent.click(within(drawer).getByRole("button", { name: "Close" }));
  expect(screen.getByLabelText("Build quantity")).toHaveValue(1);
  expect(writes).toHaveLength(0);
});

it("lets Sales price a revision, keeps internal notes private and transfers the exact proposed batch without a write", async () => {
  const writes = setup({ edit: false, sales: true });
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  change("Study batch", "10");
  change("Proposed quantity", "3");
  expect(screen.getByLabelText("Unit price")).toHaveValue("19.75");
  expect(drawer).toHaveTextContent("$197.50");
  change("Target margin (%)", "30");
  expect(screen.getByLabelText("Unit price")).toHaveValue("10.72");
  expect(drawer).toHaveTextContent("$107.20");
  change("Proposed quantity", "4");
  expect(screen.getByLabelText("Unit price")).toHaveValue("14.29");
  change("Reason for the change", "Private fabrication note");
  expect((screen.getByLabelText("Customer description") as HTMLTextAreaElement).value).toContain("CORE");
  change("Customer description", "Ranch monitor with four sealed cores");
  const draft = within(drawer).getByRole("button", { name: "Draft quote" });
  await waitFor(() => expect(draft).toBeEnabled());
  fireEvent.click(draft);
  const received = JSON.parse((await screen.findByLabelText("Received in Sales")).textContent || "null");
  expect(received).toMatchObject({
    tenant: "fabrication", company: "US01", bomId: "UNIT", plant: "A1", partId: "UNIT", unit: "ea",
    fromRevision: "C", toRevision: "D", quantity: 10, unitPrice: "14.29",
    targetMargin: 30, currentMaterialCost: 50, materialCost: 100,
    components: [{ part_id: "CORE", qty_required: "40", unit: "ea" }],
    description: "Ranch monitor with four sealed cores",
    change: expect.stringContaining("2 → 4"),
    evidence: { reason: "Private fabrication note", proposedQty: "4", workOrders: ["WO1", "WO2"] },
  });
  expect(writes).toHaveLength(0);
});

it("allows an explicit sell price while an unknown cost keeps the material margin pending", async () => {
  setup({ sales: true, price: "", list: "" });
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  change("Proposed quantity", "3");
  const draft = screen.getByRole("button", { name: "Draft quote" });
  expect(draft).toBeDisabled();
  expect(screen.getByLabelText("Target margin (%)")).toBeDisabled();
  expect(screen.getByLabelText("Unit price")).toHaveValue("");
  expect(screen.getByText("Margin pending")).toBeVisible();
  change("Unit price", "14.25");
  await waitFor(() => expect(draft).toBeEnabled());
  fireEvent.click(draft);
  const received = JSON.parse((await screen.findByLabelText("Received in Sales")).textContent || "null");
  expect(received).toMatchObject({ materialCost: null, unitPrice: "14.25", targetMargin: null });
  expect(received.description).not.toMatch(/private|WO1|SO1|\$/i);
});

it.each(["price", "part", "batch"])("reopens a returned study and keeps the ticket only for the reviewed change (%s)", async edit => {
  const effectiveDate = todayIsoDate();
  setup({ sales: true }, {
    tenant: "fabrication", company: "US01", bomId: "UNIT", plant: "A1", partId: "UNIT", partName: "UNIT", unit: "ea",
    effectiveDate, fromRevision: "C", toRevision: "E", quantity: 2, unitPrice: "10.72", targetMargin: 30,
    currentMaterialCost: 10, materialCost: 15, components: [{ part_id: "CORE", qty_required: "6", unit: "ea" }],
    change: "Revise CORE · 2 → 3 ea per assembly", description: "UNIT · Proposed revision E · CORE (3 per assembly)",
    ticketId: "ENG-1", evidence: {
      effectiveDate, currentPart: "CORE", proposedPart: "CORE", currentQty: "2", proposedQty: "3", unit: "ea",
      basis: "per assembly", reason: "Protect the sensor", measurement: "", shortages: "",
      orderImpact: "2 work orders · 1 sales order", workOrders: ["WO1", "WO2"], salesOrders: ["SO1"],
    },
  });
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  expect(screen.getByLabelText("Study batch")).toHaveValue(2);
  expect(screen.getByLabelText("New revision")).toHaveValue("E");
  expect(screen.getByLabelText("Proposed quantity")).toHaveValue(3);
  expect(screen.getByLabelText("Reason for the change")).toHaveValue("Protect the sensor");
  expect(screen.getByLabelText("Target margin (%)")).toHaveValue("30");
  expect(await screen.findByRole("button", { name: "ENG-1" })).toBeVisible();
  if (edit === "price") change("Unit price", "12.25");
  if (edit === "part") change("Proposed quantity", "4");
  if (edit === "batch") {
    fireEvent.click(screen.getByRole("button", { name: "Compare batches" }));
    change("Batch option 2", "12");
    change("Fixed cost per batch", "36");
    expect(screen.queryByRole("button", { name: "Draft quote" })).toBeNull();
    fireEvent.click(screen.getByRole("button", { name: "Use 12" }));
    expect(screen.getByLabelText("Study batch")).toHaveValue(12);
    expect(screen.queryByRole("button", {name: "ENG-1"})).toBeNull();
  }
  fireEvent.click(screen.getByRole("button", { name: "Draft quote" }));
  const study = JSON.parse((await screen.findByLabelText("Received in Sales")).textContent || "null");
  if (edit === "price") expect(study).toMatchObject({ ticketId: "ENG-1", unitPrice: "12.25", targetMargin: null });
  else if (edit === "batch") {
    expect(study.ticketId).toBeUndefined();
    expect(study).toMatchObject({ quantity: 12, materialCost: 90, currentMaterialCost: 60, unitPrice: "15.00",
      targetMargin: 30, additionalBatchCost: "36.00", components: [{ part_id: "CORE", qty_required: "36", unit: "ea" }],
      evidence: { reason: "Protect the sensor", shortages: expect.stringContaining("CLIP · Short 52") } });
    expect(study.description).not.toMatch(/36|15\.00|Protect the sensor/);
  } else {
    expect(study.ticketId).toBeUndefined();
    expect(study).toMatchObject({ description: "UNIT · Proposed revision E · CORE (4 per assembly)", unitPrice: "14.29" });
  }
});

it("requires a real change and previews a replacement at its own price without carrying over the old part's children", async () => {
  const writes = setup();
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  const drawer = await screen.findByRole("dialog", { name: "Preview change" });
  const save = within(drawer).getByRole("button", { name: "Draft ECO" });
  expect(save).toBeDisabled();
  change("Proposed component", "DOWEL");
  expect(drawer).toHaveTextContent("$6.00");
  expect(drawer).toHaveTextContent("+$1.00");
  change("Proposed quantity", "0");
  expect(save).toBeDisabled();
  change("Proposed quantity", "4");
  fireEvent.click(save);
  fireEvent.click(await screen.findByRole("button", { name: "Create ECO" }));
  await waitFor(() => expect(writes).toHaveLength(1));
  expect(writes[0]).toMatchObject({ bom_changes: [expect.objectContaining({
    action: "replace_part", part_id: "CORE", replacement_part_id: "DOWEL", qty_per: "4",
  })] });
});

it("accepts a manual price while every unknown material and unavailable stock count stays explicit", async () => {
  const writes = setup({ sales: true, price: "", list: "" });
  fireEvent.click(await screen.findByRole("button", { name: "Preview change" }));
  change("Proposed quantity", "3");
  fireEvent.click(screen.getByRole("button", { name: "Compare batches" }));
  const comparison = screen.getByRole("region", {name: "Batch comparison"});
  expect(comparison).toHaveTextContent("Missing material cost · CORE");
  expect(comparison).toHaveTextContent("Stock unknown at A1");
  expect(comparison).not.toHaveTextContent(/Stock covers|\$0.00|NaN/);
  expect(screen.getByLabelText("Target margin (%)")).toBeDisabled();
  change("Batch option 1", "50.25");
  expect(comparison).toHaveTextContent("Use 1 to 100,000 whole units");
  change("Batch option 1", "50");
  change("Unit price", "20.75");
  expect(comparison).toHaveTextContent("$1,037.50");
  fireEvent.click(screen.getByRole("button", {name:"Use 50"}));
  expect(screen.getByLabelText("Study batch")).toHaveValue(50);
  expect(screen.getByText("Margin pending")).toBeVisible();
  const draft = screen.getByRole("button", {name:"Draft quote"});
  await waitFor(() => expect(draft).toBeEnabled());
  fireEvent.click(draft);
  const received = JSON.parse((await screen.findByLabelText("Received in Sales")).textContent || "null");
  expect(received).toMatchObject({ quantity: 50, materialCost: null, unitPrice: "20.75", targetMargin: null });
  expect(writes).toHaveLength(0);
});

it("sends each compared price and the corresponding bill of materials to one quote", async () => {
  const writes = setup({ edit: false, sales: true });
  fireEvent.click(await screen.findByRole("button", {name:"Preview change"}));
  change("Proposed quantity", "3");
  change("Target margin (%)", "25");
  change("Customer description", "Meter with three sealed cores");
  fireEvent.click(screen.getByRole("button", {name:"Compare batches"}));
  change("Fixed cost per batch", "30");
  change("Batch option 1", "12");
  change("Batch option 2", "20");
  change("Batch option 3", "12");
  const transfer = await screen.findByRole("button", {name:"Offer these quantities"});
  expect(transfer).toBeDisabled();
  change("Batch option 3", "50");
  await waitFor(() => expect(transfer).toBeEnabled());
  fireEvent.click(transfer);
  const received = JSON.parse((await screen.findByLabelText("Received in Sales")).textContent || "null");
  expect(received.batches).toMatchObject([
    {quantity:12, unitPrice:"13.34", materialCost:90, components:[{part_id:"CORE",qty_required:"36"}]},
    {quantity:20, unitPrice:"12.00", materialCost:150, components:[{part_id:"CORE",qty_required:"60"}]},
    {quantity:50, unitPrice:"10.80", materialCost:375, components:[{part_id:"CORE",qty_required:"150"}]},
  ]);
  expect(writes).toHaveLength(0);
});
