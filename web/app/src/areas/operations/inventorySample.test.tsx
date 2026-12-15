import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { cleanup, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { loadBrowserRecords } from "../../data/browserRecords";
import { sampleCompanies } from "../../lib/studios";
import { AppStateProvider } from "../../state/AppStateContext";
import { InventoryRemnantsView } from "./InventoryRemnantsView";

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
