import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, cleanup, fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import * as format from "../../lib/format";
import { sampleCompanies } from "../../lib/studios";
import { AppStateProvider } from "../../state/AppStateContext";
import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, materialCost, type BuildData } from "./buildPlan";
import { MaterialsBomView } from "./MaterialsBomView";
import { SupplierQuotePreview } from "./SupplierQuotePreview";

vi.mock("../../lib/browserSample", async original => ({
  ...await original<typeof import("../../lib/browserSample")>(), inBrowserSample: true,
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

function cells(section: ReturnType<typeof within>, row: RegExp) {
  return within(section.getByRole("row", { name: row })).getAllByRole("cell").map(cell => cell.textContent);
}

it("compares and saves a supplier quote without changing the released BOM or catalog", async () => {
  const requests = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const download = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  const { slug } = sampleCompanies.hardware_d2c;
  window.history.replaceState(null, "", "/try/?studio=bom&sample=" + slug);
  const client = new QueryClient();
  loadBrowserRecords(client);
  render(<QueryClientProvider client={client}><AppStateProvider><MaterialsBomView /></AppStateProvider></QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "50" }));
  expect(await screen.findByText("$2,812.50")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Preview change" }));
  const drawer = within(screen.getByRole("dialog", { name: "Preview change" }));
  const current = drawer.getByLabelText<HTMLSelectElement>("Current component");
  const proposed = drawer.getByLabelText<HTMLSelectElement>("Proposed component");
  const clamp = within(current).getByRole<HTMLOptionElement>("option", { name: /SP-CLAMP-01/ });
  fireEvent.change(current, { target: { value: clamp.value } });
  const options = Array.from(proposed.options, option => option.value);
  const entered = within(proposed).getByRole<HTMLOptionElement>("option", { name: "Enter a supplier quote…" });
  fireEvent.change(proposed, { target: { value: entered.value } });
  fireEvent.change(drawer.getByLabelText("Part number"), { target: { value: "SP-CLAMP-02" } });
  const price = drawer.getByLabelText("Quoted unit price (USD)");
  fireEvent.change(price, { target: { value: "12.40" } });
  expect(drawer.queryByRole("region", { name: "Quote comparison" })).toBeNull();
  expect(drawer.queryByRole("button", { name: "Done" })).toBeNull();
  const compare = drawer.getByRole("button", { name: "Compare quote" });
  fireEvent.click(compare);
  const showComparison = () => within(drawer.getByRole("region", { name: "Quote comparison" }));
  const first = showComparison();
  expect(first.getByText("$2,812.50")).toBeVisible();
  expect(first.getByText("$2,945.00")).toBeVisible();
  expect(first.getByText("+$132.50")).toBeVisible();
  expect(cells(first, /SP-CLAMP-02/)).toEqual(["50 ea", "Unknown", "Check stock"]);
  expect(cells(first, /SP-PCBA-01/)).toEqual(["50 ea", "3 ea", "47 ea"]);
  expect(cells(first, /SP-ENC-01/)).toEqual(["50 ea", "40 ea", "10 ea"]);
  fireEvent.click(first.getByRole("button", { name: "Save buy list" }));
  expect(download).toHaveBeenCalledExactlyOnceWith(expect.any(Blob), "Buy-list-SP-UNIT-01-50.txt");
  const text = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.onerror = () => reject(reader.error);
    reader.readAsText(download.mock.calls[0][0]);
  });
  expect(text).toContain("Replace SP-CLAMP-01 with SP-CLAMP-02");
  expect(text).toContain("Quoted unit price · $12.40 USD / ea");
  expect(text).toContain("Current materials · $2,812.50\nWith quoted part · $2,945.00\nChange for 50 units · +$132.50");
  expect(text).toContain("SP-CLAMP-02 · SP-US01\nRequired 50 ea · Usable on hand Unknown\nCheck stock before ordering");
  expect(text).toContain("SP-PCBA-01 · SP-US01\nRequired 50 ea · Usable on hand 3 ea\nTo buy 47 ea");
  expect(text).toContain("SP-ENC-01 · SP-US01\nRequired 50 ea · Usable on hand 40 ea\nTo buy 10 ea");
  expect(text).not.toMatch(/\nSP-CLAMP-01 ·|To buy 50 ea/);

  fireEvent.change(price, { target: { value: "13.00" } });
  expect(drawer.queryByRole("region", { name: "Quote comparison" })).toBeNull();
  fireEvent.click(compare);
  expect(showComparison().getByText("$2,975.00")).toBeVisible();
  fireEvent.change(proposed, { target: { value: "SP-WP-BLANK" } });
  expect(drawer.queryByRole("heading", { name: "Supplier quote" })).toBeNull();
  expect(drawer.getByText("$2,825.00")).toBeVisible();
  expect(drawer.getByRole("button", { name: "Save brief" })).toBeVisible();
  const key = ["master", slug, "items"];
  const catalog = client.getQueryData<{ items: { id: string; data: ItemRecord }[] }>(key)!;
  expect(catalog.items.some(item => item.id === "SP-CLAMP-02")).toBe(false);
  act(() => {
    client.setQueryData(key, { ...catalog, items: [...catalog.items].reverse().map(item => item.id === "SP-WP-BLANK"
      ? { ...item, data: { ...item.data, name: "Blank from reordered catalog" } } : item) });
  });
  await within(proposed).findByRole("option", { name: /Blank from reordered catalog/ });
  expect(Array.from(proposed.options, option => option.value)).toEqual(options);
  expect(proposed).toHaveValue("SP-WP-BLANK");
  expect(drawer.getByText("$2,825.00")).toBeVisible();
  fireEvent.change(proposed, { target: { value: "SP-CLAMP-01" } });
  expect(proposed).toHaveValue("SP-CLAMP-01");
  expect(drawer.queryByText("$2,825.00")).toBeNull();
  fireEvent.click(drawer.getByRole("button", { name: "Close" }));
  expect(screen.getByLabelText("Build quantity")).toHaveValue(50);
  expect(screen.getByText("$2,812.50")).toBeVisible();
  expect(screen.getByTestId("bom-lifecycle-badge")).toHaveTextContent("Released");
  expect(requests).not.toHaveBeenCalled();
});

it("reconciles displayed cents and keeps the other part's unit and reorder lot", () => {
  const clamp = { component_item_id: "CLAMP", qty_per: "1", unit: "ea" };
  const cable = { component_item_id: "CABLE", qty_per: "1.5", unit: "m" };
  const bom: BomRecord = {
    id: "BOM-UNIT", company: "US01", plant_id: "P1", parent_item_id: "UNIT", revision: "A", base_qty: "1",
    lines: [clamp, cable],
  };
  const bought = (id: string, unit: string, price: string): ItemRecord => ({
    id, sku: id, company: bom.company, name: id, kind: "purchased", base_unit: unit,
    standard_unit_cost_6dp: price, default_sell_price: "",
  });
  const data: BuildData = {
    date: "2026-12-16", bomByParent: new Map(),
    itemById: new Map([
      ["CLAMP", bought("CLAMP", "ea", "0.997500")],
      ["CABLE", { ...bought("CABLE", "m", "0.001000"), plant_mrp: { P1: { min_lot_size: "2" } } }],
    ]),
    stockByPart: new Map([["CABLE", {
      byPlant: new Map([["P1", { onHand: 0.25, projected: 0.25, transferable: 0, details: [] }]]),
      suggestedTransfers: new Map(),
    }]]),
  };
  render(<SupplierQuotePreview bom={bom} replacedLine={clamp} units={1} proposedQty="1" quantityReady
    data={data} currentCost={materialCost(buildPlan(bom, 1, data).lines)} />);
  fireEvent.change(screen.getByLabelText("Part number"), { target: { value: "NEW-CLAMP" } });
  fireEvent.change(screen.getByLabelText("Quoted unit price (USD)"), { target: { value: "1.002500" } });
  fireEvent.click(screen.getByRole("button", { name: "Compare quote" }));
  const comparison = within(screen.getByRole("region", { name: "Quote comparison" }));
  expect(comparison.getAllByText("$1.00")).toHaveLength(2);
  expect(comparison.getByText("$0.00")).toBeVisible();
  expect(cells(comparison, /NEW-CLAMP/)).toEqual(["1 ea", "Unknown", "Check stock"]);
  expect(cells(comparison, /CABLE/)).toEqual(["1.5 m", "0.25 m", "2 m"]);
});
