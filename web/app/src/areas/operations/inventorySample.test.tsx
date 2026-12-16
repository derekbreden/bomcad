import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { sampleCompanies } from "../../lib/studios";
import { AppStateProvider } from "../../state/AppStateContext";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { recordSampleMovement, type SampleLedger } from "./InventorySample";
import type { LedgerMovementsResponse } from "../../types/domain";

vi.mock("../../lib/browserSample", async (original) => ({
  ...await original<typeof import("../../lib/browserSample")>(), inBrowserSample: true,
}));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  window.history.replaceState(null, "", "/");
});

function startTrial() {
  window.history.replaceState(null, "", "/try/?studio=bom&start=inventory");
  const client = new QueryClient();
  loadBrowserRecords(client);
  render(
    <QueryClientProvider client={client}>
      <AppStateProvider><InventoryRemnantsView section="stock" /></AppStateProvider>
    </QueryClientProvider>,
  );
  return client;
}

it("publishes one complete opening sheet and leaves every shelf untouched on a late conflict", () => {
  const client = new QueryClient();
  loadBrowserRecords(client);
  const { slug: tenant, code: company } = sampleCompanies.smb_general;
  const catalog = ["master", tenant, "items"];
  const ledger = ["ledger-stock", tenant];
  const history = ["ledger-movements", tenant, ""];
  const initial = client.getQueryData<SampleLedger>(ledger) ?? client.getQueryDefaults(ledger).initialData as SampleLedger;
  const batch = Array.from({ length: 1500 }, (_, i) => {
    const part = "Kit-" + i;
    return {
      tenant, company, part, name: part, plant: "US01-01", location: "Wall", lot: "", unit: "ea",
      currency: "USD", price: "5.20", difference: "2", reason: "Opening stock", opening: true, value: "10.40",
      newItem: { id: part, company, sku: part, name: part, base_unit: "ea", kind: "purchased" as const,
        standard_unit_cost_6dp: "5.20", default_sell_price: "13.50" },
    };
  });
  const save = vi.spyOn(client, "setQueryData");
  expect(() => recordSampleMovement(client, [...batch, { ...batch[0], part: "kit-0" }])).toThrow("Row 1501");
  expect(() => recordSampleMovement(client, [...batch, { ...batch[0], company: "OTHER" }])).toThrow("same company");
  expect(save).not.toHaveBeenCalled();
  recordSampleMovement(client, batch);
  expect(save.mock.calls.filter(([key]) => key[0] === catalog[0])).toHaveLength(1);
  const after = client.getQueryData<SampleLedger>(ledger)!;
  expect(after.positions).toHaveLength(initial.positions.length + 1500);
  expect(Number(after.total_value) - Number(initial.total_value)).toBeCloseTo(15600);
  const moves = client.getQueryData<LedgerMovementsResponse>(history)!.movements;
  expect(moves[0].part_id).toBe("Kit-1499");
  expect(moves[1499].part_id).toBe("Kit-0");
  expect(new Set(moves.map(m => m.id)).size).toBe(moves.length);
  expect(() => recordSampleMovement(client, batch)).toThrow("Already in the catalog");
  expect(client.getQueryData(ledger)).toBe(after);
});

it("shares a trial count across the shelf, movement history and catalog for this visit only", async () => {
  const requests = vi.spyOn(globalThis, "fetch").mockRejectedValue(new Error("Unexpected network call"));
  const { slug, code } = sampleCompanies.enterprise_mfg;
  const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
  const click = (id: string) => fireEvent.click(screen.getByTestId(id));
  const client = startTrial();
  expect(screen.getByTestId("shelf-row-MHC-VALVE-ASSY")).toBeVisible();
  expect(screen.queryByTestId("shelf-count-MHC-VALVE-ASSY")).toBeNull();
  click("shelf-add-item");
  enter("Item name", "M8 hex bolts");
  enter("Location", "Blue crate");
  enter("Plant", "P100");
  enter("Quantity counted", "45");
  enter("Unit cost (USD)", "0.25");
  click("save-inventory-count");
  expect(await screen.findByTestId("shelf-row-M8-HEX-BOLTS")).toHaveTextContent("45 ea");
  fireEvent.click(await screen.findByTestId("shelf-count-M8-HEX-BOLTS"));
  enter("Quantity counted (ea)", "40");
  click("save-inventory-count");
  await waitFor(() => expect(screen.getByTestId("shelf-row-M8-HEX-BOLTS")).toHaveTextContent("40 ea"));
  expect(client.getQueryData(["master", slug, "items"])).toMatchObject({
    items: expect.arrayContaining([expect.objectContaining({ id: "M8-HEX-BOLTS" })]),
  });
  expect(client.getQueryData(["ops-multi-plant-stock", slug, code])).toMatchObject({
    parts: expect.arrayContaining([expect.objectContaining({ part_id: "M8-HEX-BOLTS", total_unrestricted: "40" })]),
  });
  click("inv-tab-movements");
  expect(screen.getByText("Count decrease")).toBeVisible();
  expect(screen.getByText("-5 ea")).toBeVisible();
  expect(screen.getByText("+45 ea")).toBeVisible();
  expect(screen.queryByText("Refresh")).toBeNull();
  cleanup();
  startTrial();
  expect(screen.queryByTestId("shelf-row-M8-HEX-BOLTS")).toBeNull();
  expect(screen.getByTestId("shelf-row-MHC-VALVE-ASSY")).toBeVisible();
  expect(requests).not.toHaveBeenCalled();
});
