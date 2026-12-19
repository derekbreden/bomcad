import { expect, it } from "vitest";
import type { ItemRecord } from "../../../types/domain";
import { findSupplier, orderRequest, ordersBySupplier, sharedSupplier, shortageStart, shownPrice, startingDraft } from "./orderDraft";

const supplier = (id: string, name: string) => ({ id, company: "US01", code: id, name, currency: "USD" });

it("starts a draft from what the asking screen knows, needed by its earliest date", () => {
  const draft = startingDraft({ supplier: "V-MILLER", plant: "P1", status: "draft", lines: [
    { item_id: "BLANK", qty: 4, unit: "EA", unit_cost: "9.400000", needed_by: "2026-12-30", work_order_id: "WO-7" },
    { item_id: "BAR", qty: 2, unit: "feet", needed_by: "2026-12-21", promised: "2026-12-19" },
  ] }, true);
  expect(draft).toMatchObject({ id: "", supplierId: "V-MILLER", plantId: "P1", status: "draft", neededBy: "2026-12-21" });
  expect(draft.lines.map((line) => [line.unit, line.unit_cost, line.work_order_id, line.vendor_promise_date]))
    .toEqual([["ea", "9.40", "WO-7", ""], ["ft", "", "", "2026-12-19"]]);
  expect(startingDraft({ status: "issued", lines: [] }, false).status).toBe("draft");
});

it("asks for the next number, the needed date, and the latest promised date as the expected delivery", () => {
  const draft = startingDraft({ plant: "P1", lines: [
    { item_id: "BLANK", qty: 4, unit_cost: "0.004250", needed_by: "2026-12-30", work_order_id: "WO-7", promised: "2026-12-24" },
    { item_id: "BAR", qty: 2, unit_cost: "12", needed_by: "2026-12-30", promised: "2026-12-26" },
  ] }, true);
  draft.lines.push({ ...draft.lines[0], item_id: "", description: "", work_order_id: "" });
  const request = orderRequest(draft, "V-MILLER", "US01", "USD");
  expect(request).not.toHaveProperty("id");
  expect(request).toMatchObject({ vendor_id: "V-MILLER", status: "issued", required_date: "2026-12-30", expected_date: "2026-12-26" });
  expect(request.lines).toEqual([
    expect.objectContaining({ line_no: 10, item_id: "BLANK", unit_cost: "0.00425", work_order_id: "WO-7", required_date: "2026-12-30" }),
    expect.objectContaining({ line_no: 20, item_id: "BAR", unit_cost: "12.00", vendor_promise_date: "2026-12-26" }),
  ]);
  expect(orderRequest({ ...draft, id: " PO-77 ", lines: draft.lines.slice(0, 1) }, "V-MILLER", "US01", "USD"))
    .toMatchObject({ id: "PO-77", expected_date: "2026-12-24" });
});

it("finds a supplier by id before name or code, and shows only known prices", () => {
  const suppliers = [supplier("MILLER", "Acme"), supplier("V-MILLER", "Miller Metals")];
  expect(findSupplier(suppliers, " miller metals ")?.id).toBe("V-MILLER");
  expect(findSupplier(suppliers, "miller")?.id).toBe("MILLER");
  expect(findSupplier(suppliers, "Miller Metal")).toBeUndefined();
  expect([shownPrice("12.500000"), shownPrice("0"), shownPrice(""), shownPrice("x")]).toEqual(["12.50", "", "", ""]);
});

const item = (id: string, mrp: Record<string, string>) => ({ id, sku: id, plant_mrp: Object.fromEntries(
  Object.entries(mrp).map(([plant, supplier]) => [plant, { preferred_vendor_id: supplier }])) }) as unknown as ItemRecord;

it("gives parts a supplier only when every part is usually bought from it", () => {
  const items = [item("ENCL", { P1: "V-A" }), item("BOARD", { P1: "V-B", P2: "V-A" }), item("CLAMP", {}), item("LID", { P2: "V-A" })];
  expect(sharedSupplier(["ENCL", "LID"], items, "P1")).toBe("V-A");
  expect(sharedSupplier(["ENCL", "BOARD"], items, "P1")).toBeUndefined();
  expect(sharedSupplier(["ENCL", "BOARD"], items, "P2")).toBe("V-A");
  expect(sharedSupplier(["ENCL", "CLAMP"], items, "P1")).toBeUndefined();
  const start = { plant: "P1", lines: ["CLAMP", "ENCL", "BOARD", "LID"].map((id) => ({ item_id: id, qty: 1 })) };
  expect(ordersBySupplier(start, items).map((order) => [order.supplier, order.lines.map((line) => line.item_id)]))
    .toEqual([["V-A", ["ENCL", "LID"]], ["V-B", ["BOARD"]], [undefined, ["CLAMP"]]]);
  expect(ordersBySupplier({ ...start, supplier: "V-C" }, items)).toHaveLength(1);
  expect(shortageStart(JSON.stringify([{ part_id: "ENCL", shortfall: "2", plant_id: "P1" }]))?.plant).toBe("P1");
});

it("carries subcontract and foreign-currency exchange rate only where applicable", () => {
  const draft = startingDraft({ plant: "P1", isSubcontract: true, fxRate: "1.085", lines: [
    { item_id: "CAST", qty: 10, unit_cost: "45" },
  ] }, true);
  const foreign = orderRequest(draft, "V-DE", "US01", "EUR", "USD");
  expect(foreign).toMatchObject({ is_subcontract: true, currency: "EUR", fx_rate_to_functional: "1.085" });
  const domestic = orderRequest(draft, "V-US", "US01", "USD", "USD");
  expect(domestic).toMatchObject({ is_subcontract: true, currency: "USD" });
  expect(domestic).not.toHaveProperty("fx_rate_to_functional");
});
