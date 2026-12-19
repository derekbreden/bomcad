import { readFileSync } from "node:fs";
import { fireEvent, render, screen } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { saveFile } from "../../kept/save";
import { readTable, readTableFile } from "../../lib/table/table";
import { AssemblyCosting } from "./AssemblyCosting";
import { assemblyPlan, assemblySheet, buyList } from "./assemblySheet";

vi.mock("../../kept/save", () => ({ saveFile: vi.fn(async () => true) }));

function select(file: File) {
  fireEvent.change(screen.getByLabelText("Open Excel or CSV"), { target: { files: [file] } });
}

it("changes run size, saves the complete buying calculation and reopens the file for another batch", async () => {
  const first = render(<AssemblyCosting/>);
  select(new File([[
    "Sensor housing", "", "Part number,Item name,Qty per unit,Unit cost,Available",
    'ENC-07,"Enclosure, weatherproof",1,16.20,38', "PCBA-12,Board,1,32,14", "CLAMP-02,Clamp,1,$11.80,0",
  ].join("\n")], "Outdoor sensor.csv"));
  const size = await screen.findByLabelText("Batch size");
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buy$11.80");
  fireEvent.change(size, { target: { value: "50" } });
  expect(screen.getByRole("status")).toHaveTextContent("Materials$3,000.00Per unit$60.00Cost to buy$1,936.40");
  fireEvent.click(screen.getByRole("button", { name: "Save buy list" }));
  const [blob, name] = vi.mocked(saveFile).mock.calls[0];
  expect(name).toBe("Outdoor sensor - buy list for 50.csv");
  const file = new File([blob], name);
  const { rows } = await readTableFile(file);
  expect(rows.slice(1).map(row => row.slice(6, 10))).toEqual([
    ["50", "12", "194.40", "50"], ["50", "36", "1152.00", "50"], ["50", "50", "590.00", "50"],
  ]);
  expect(rows[1].slice(10)).toEqual(["3000.00", "1936.40"]);
  first.unmount();
  render(<AssemblyCosting/>);
  select(file);
  const restored = await screen.findByLabelText("Batch size");
  expect(restored).toHaveValue("50");
  fireEvent.change(restored, { target: { value: "20" } });
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buy$428.00");
  fireEvent.change(restored, { target: { value: "2.5" } });
  expect(screen.queryByText("Save buy list")).toBeNull();
});

it("withdraws the old buy list when the replacement file cannot be read", async () => {
  render(<AssemblyCosting/>);
  select(new File(["SKU,Qty,Price,Stock\nABC,2,3,0"], "Old.csv"));
  expect(await screen.findByRole("status")).toHaveTextContent("Materials$6.00");
  select(new File(["broken"], "New.xlsx"));
  expect(await screen.findByRole("alert")).toBeVisible();
  expect(screen.queryByRole("status")).toBeNull();
  expect(screen.queryByText("Save buy list")).toBeNull();
  expect(screen.queryByText("Old.csv")).toBeNull();
});

it("reads Excel item codes and prices and keeps unknown stock distinct from zero", async () => {
  render(<AssemblyCosting/>);
  select(new File([readFileSync("src/lib/table/fixtures/opening-stock.xlsx")], "Kits.xlsx"));
  expect(await screen.findByRole("status")).toHaveTextContent("Materials$62.50");
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buyCheck stock");
  expect(screen.getByText("0012").closest("tr")).toHaveTextContent("Amber rear light");
  fireEvent.click(screen.getByRole("button", { name: "Edit parts" }));
  const rows = screen.getByLabelText<HTMLTextAreaElement>("Parts with column headings");
  fireEvent.change(rows, { target: { value: rows.value.replace("0012", "0044").replace("13.5", "12.5") } });
  fireEvent.click(screen.getByRole("button", { name: "Check batch" }));
  expect(screen.getByText("0044")).toBeVisible();
  expect(screen.getByRole("status")).toHaveTextContent("Materials$58.50");
});

const plan = (text: string) => assemblyPlan(assemblySheet(readTable(text)));

it("uses shared stock once for a repeated part and keeps measured units and supplier codes", () => {
  const result = plan("SKU,Qty,Price,Stock,Unit\n@wire,2.5,.24,3,m\n@wire,1,.24,3,m").result!;
  expect(result.lines[0]).toMatchObject({ requiredQty: 3.5, moqRoundedOrderQty: 0.5, unit: "m" });
  expect(result.purchase).toBe(0.12);
  expect(readTable(buyList(result)).rows[1][0]).toBe("'@wire");
  expect(plan("SKU,Qty,Price,Stock\nX,1,2,3\n\nX,1,2,4").error).toMatch(/Row 4.*available/);
  expect(plan("SKU,Qty,Price\nX,1,2\nX,1,3").error).toMatch(/same unit and cost/);
});

it.each(["-2", "10x", "0.0000001", "1e4", "=B2*3", ""])("withholds a result for unclear cost %s", value => {
  expect(plan("SKU,Qty,Price\nA,1,3\nB,1," + value).error).toMatch(/Row 3.*unit cost/);
});

it("asks which price to use before showing a result", () => {
  const sheet = assemblySheet(readTable("Part,Qty,Price,Unit price\n0001,2,10,13.40"));
  expect(assemblyPlan(sheet).match).toBe(true);
  sheet.mapping.price = 3;
  expect(assemblyPlan(sheet).result?.materials).toBe(26.8);
});

const fifty = (source: string) => assemblyPlan({ ...assemblySheet(readTable(source)), build: "50" });

it("uses uncommitted stock and never deducts reservations from an explicit available balance", () => {
  const held = fifty("SKU,Qty,Price,On Hand,Reserved\nA,1,20,50,45").result!;
  expect(held.lines[0]).toMatchObject({ usableQty: 5, moqRoundedOrderQty: 45 });
  expect(held.purchase).toBe(900);
  expect(plan(buyList(held)).result?.purchase).toBe(900);
  const supplied = fifty("SKU,Qty,Price,On Hand,Reserved,Available\nA,1,20,50,45,4").result!;
  expect(supplied.purchase).toBe(920);
  expect(fifty("SKU,Qty,Price,On Hand,Reserved\nA,1,20,50,").result?.purchase).toBeNull();
});

it("shows which stock is free and prices the missing parts first, including after a service allocation changes", async () => {
  render(<AssemblyCosting/>);
  select(new File([[
    "Part No.,Qty per Kit,UOM,On Hand,Allocated to Service,Last Cost (USD/EA)",
    "Cap,1,EA,30,2,0.25", "Wheel,1,EA,28,6,7.85", "Bearing,2,EA,50,5,2.35",
  ].join("\n")], "Cart.csv"));
  fireEvent.change(await screen.findByLabelText("Batch size"), { target: { value: "24" } });
  expect(screen.getByText("On Hand − Allocated to Service")).toBeVisible();
  expect(screen.getByRole("status")).toHaveTextContent("Materials$307.20Per unit$12.80Cost to buy$22.75");
  const [, wheel, bearing, cap] = screen.getAllByRole("row");
  expect(wheel).toHaveTextContent("28 on hand − 6 reserved");
  expect(wheel.lastElementChild).toHaveTextContent("2$15.70");
  expect(bearing.lastElementChild).toHaveTextContent("3$7.05");
  expect(cap.lastElementChild).toHaveTextContent("0");
  fireEvent.click(screen.getByRole("button", { name: "Save buy list" }));
  const [blob, name] = vi.mocked(saveFile).mock.calls.at(-1)!;
  select(new File([blob], name));
  expect(await screen.findByLabelText("Batch size")).toHaveValue("24");
  expect(screen.getByText("28 on hand − 6 reserved")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Edit parts" }));
  const rows = screen.getByLabelText<HTMLTextAreaElement>("Parts with column headings");
  fireEvent.change(rows, { target: { value: rows.value.replace("\t28\t6", "\t28\t4") } });
  fireEvent.click(screen.getByRole("button", { name: "Check batch" }));
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buy$7.05");
});

it("opens with an interactive starter kit whose batch, per-unit quantities and reserved-stock toggle recalculate live", () => {
  render(<AssemblyCosting/>);
  expect(screen.getByLabelText("Batch size")).toHaveValue("24");
  expect(screen.getByRole("status")).toHaveTextContent("Materials$366.24Per unit$15.26Cost to buy$21.82Parts short3 of 6");

  const protect = screen.getByLabelText("Protect reserved stock");
  expect(protect).toBeChecked();
  fireEvent.click(protect);
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buy$5.36Parts short2 of 6");
  fireEvent.click(protect);
  expect(screen.getByRole("status")).toHaveTextContent("Cost to buy$21.82Parts short3 of 6");

  fireEvent.click(screen.getByRole("button", { name: "50" }));
  expect(screen.getByLabelText("Batch size")).toHaveValue("50");
  expect(screen.getByRole("status")).toHaveTextContent("Materials$763.00");

  const wheelQty = screen.getByLabelText("Qty per unit for W-1420");
  fireEvent.change(wheelQty, { target: { value: "2" } });
  expect(screen.getByRole("status")).toHaveTextContent("Materials$1,155.50");
});

it("checks shortages on a quantities-only stock CSV without requiring unit prices, then saves and reopens the buy list", async () => {
  const first = render(<AssemblyCosting/>);
  select(new File([[
    "Part number,Description,Qty per unit,On hand,Reserved",
    "W-1420,Guide wheel,1,28,6",
    "SP-1412,Spacer,1,19,0",
    "BR-608,Bearing,2,54,6",
  ].join("\n")], "Shop stock.csv"));
  const size = await screen.findByLabelText("Batch size");
  fireEvent.change(size, { target: { value: "24" } });
  expect(screen.queryByRole("alert")).toBeNull();
  expect(screen.getByRole("status")).toHaveTextContent("Parts short2 of 3Can build now19Units to buy7");
  expect(screen.getByRole("status")).not.toHaveTextContent("$");

  fireEvent.click(screen.getByLabelText("Protect reserved stock"));
  expect(screen.getByRole("status")).toHaveTextContent("Parts short1 of 3Can build now19Units to buy5");
  fireEvent.click(screen.getByLabelText("Protect reserved stock"));

  fireEvent.click(screen.getByRole("button", { name: "Save buy list" }));
  const [blob, name] = vi.mocked(saveFile).mock.calls.at(-1)!;
  expect(name).toBe("Shop stock - buy list for 24.csv");
  const saved = new File([blob], name);
  const { rows } = await readTableFile(saved);
  expect(rows[0]).not.toContain("Unit cost (USD)");
  first.unmount();

  render(<AssemblyCosting/>);
  select(saved);
  expect(await screen.findByLabelText("Batch size")).toHaveValue("24");
  expect(screen.getByRole("status")).toHaveTextContent("Parts short2 of 3Can build now19Units to buy7");
});

it("requires a choice between competing prices or reservation counts", () => {
  const sheet = assemblySheet(readTable([
    "Part,Quantity per set,Last cost (USD/EA),Unit price,On hand,Reserved for repairs,Allocated to jobs",
    "A,2,3,4,8,7,6",
  ].join("\n")));
  expect(assemblyPlan(sheet).error).toMatch(/Unit cost.*Reserved/);
  sheet.mapping.price = 2;
  expect(assemblyPlan(sheet).result).toBeUndefined();
  sheet.mapping.reserved = 5;
  expect(assemblyPlan(sheet).result?.purchase).toBe(3);
  expect(plan("Part,Qty,Last cost (EUR/EA)\nA,1,3").result).toBeUndefined();
});

it("orders a supplier minimum in whole packs and retains both constraints on the next batch", () => {
  const result = fifty("SKU,Qty,Price,Available,MOQ,Order Multiple\nA,1,20,47,20,10").result!;
  expect(result.lines[0]).toMatchObject({ shortageQty: 3, moqRoundedOrderQty: 20 });
  expect(result.purchase).toBe(400);
  const saved = assemblySheet(readTable(buyList(result)));
  expect(assemblyPlan(saved).result?.purchase).toBe(400);
  expect(assemblyPlan({ ...saved, build: "68" }).result?.purchase).toBe(600);
  expect(assemblyPlan({ ...saved, build: "47" }).result?.purchase).toBe(0);
  expect(fifty("SKU,Qty,Price,Available,MOQ\nA,1,20,47,ask").error).toContain("MOQ");
  expect(fifty("SKU,Qty,Price,Available,Order Multiple\nA,1,20,47,-1").error).toContain("Order multiple");
});

it("asks for a decimal point instead of interpreting a decimal comma as a thousands separator", () => {
  expect(fifty("SKU;Qty;Price;Available\nA;1;0,125;0").error).toContain("decimal point");
  expect(fifty("SKU;Qty;Price;Available\nA;1;0.125;0").result?.purchase).toBe(6.25);
});

it("withholds an invalid imported run and ties the saved purchase amount to the rounded order lines", () => {
  const source = "SKU,Qty,Price,Available,Build quantity\nA,1,0.005,0,2.5\nB,1,0.005,0,2.5";
  expect(plan(source).error).toContain("batch size");
  const priced = plan(source.replaceAll("2.5", "1")).result!;
  const saved = readTable(buyList(priced)).rows;
  expect(saved.slice(1).map(row => row[8])).toEqual(["0.01", "0.01"]);
  expect(saved[1][11]).toBe("0.02");
  expect(priced.purchase).toBe(0.02);
});

it("asks before using a cached Excel price, including zero, while ignoring unrelated formulas", () => {
  const table = readTable("Project\n\nSKU,Qty,Price,Available,Extended\nA,1,0,0,0");
  const sheet = assemblySheet({ ...table, formulaCells: new Set(["C4", "E4"]) });
  expect(assemblyPlan(sheet)).toMatchObject({ formula: "C4", value: "0" });
  expect(assemblyPlan(sheet).result).toBeUndefined();
  expect(assemblyPlan({ ...sheet, confirmed: true }).result?.purchase).toBe(0);
  expect(assemblyPlan({ ...sheet, formulaCells: new Set(["E4"]) }).result?.purchase).toBe(0);
});
