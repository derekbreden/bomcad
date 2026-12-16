import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../test/liveView";
import { CommandPalette } from "./CommandPalette";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

it("finds a quote by its customer beyond the first directory page, without searching private fields", async () => {
  const requests: URL[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    const path = url.pathname;
    requests.push(url);
    if (path.endsWith("/master/customers")) {
      const data = url.searchParams.get("search") === "june"
        ? { id: "A2", name: "June Moreno", phone: "319-555-0139" }
        : { id: "A1", name: "Morgan Smith", properties: [{ label: "Garden", gate_code: "PRIVATE-GATE" }] };
      return jsonResp({ items: [{ id: data.id, data }], total: 251 });
    }
    if (path.endsWith("/sales/quotes")) {
      return jsonResp({ quotes: [
        { id: "QT-1", customer_id: "A2", title: "Garage lights", quote_date: "2026-12-15", approval_token: "PRIVATE-GATE" },
        { id: "QT-2", customer_id: "A1", title: "Cafe sign", quote_date: "2026-12-15" },
      ] });
    }
    if (path.endsWith("/issues")) return jsonResp({ items: [], total: 0 });
    return jsonResp([]);
  });
  renderLive("elm", "local_service", <CommandPalette />);
  fireEvent.keyDown(window, { ctrlKey: true, key: "k" });
  const palette = within(await screen.findByRole("dialog", { name: "Command Palette" }));
  const input = palette.getByRole("textbox");
  fireEvent.change(input, { target: { value: "June" } });
  expect(await palette.findByRole("button", { name: /Garage lights.*June Moreno/ })).toBeVisible();
  expect(palette.getByRole("button", { name: /June Moreno.*319-555-0139/ })).toBeVisible();
  expect(palette.queryByText(/Cafe sign/)).toBeNull();
  for (const url of requests.filter((url) => /\/(master\/customers|sales\/quotes)$/.test(url.pathname))) {
    expect(url.searchParams.get("company")).toBe("US01");
  }
  fireEvent.change(input, { target: { value: "PRIVATE-GATE" } });
  expect(await palette.findByText("No matching views or records.")).toBeVisible();
});

it("matches a size, shelf or exact SKU across catalog pages and counts only stock free for sale", async () => {
  const pages: string[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    const part = (id: string, sku: string, name: string, kind = "purchased") => ({
      id, data: { id, sku, name, kind, company: "US01", base_unit: "ea", standard_unit_cost_6dp: "4.25" },
    });
    if (url.pathname.endsWith("/master/items")) {
      const offset = url.searchParams.get("offset") ?? "0";
      pages.push(offset);
      expect(url.searchParams.get("company")).toBe("US01");
      return jsonResp({ items: offset === "0"
        ? [part("A1", "TU-590-S0", "26 × 2.0 tube"), part("FIT", "FIT", "Tube fitting", "service")]
        : [part("B1", "TU-590-S", "26 x 1 3/8 tube · Schrader")], total: 3 });
    }
    if (url.pathname.endsWith("/ledger/stock")) {
      const position = { part_id: "B1", plant: "P1", storage_location: "Tires · Drawer 3", on_hand: "6" };
      return jsonResp({ positions: [
        { ...position, bucket: { kind: "unrestricted" }, available: "5" },
        { ...position, bucket: { kind: "quality_inspection" }, available: "6" },
        { ...position, part_id: "BIN-9", storage_location: "Receiving", bucket: "unrestricted", available: "1" },
      ] });
    }
    if (url.pathname.endsWith("/ops/multi-plant-stock")) return jsonResp({ parts: [
      { part_id: "B1", by_plant: [{ plant_id: "P1", transferable_qty: "2", open_demand_qty: "3" }] },
    ] });
    return jsonResp([]);
  });
  renderLive("spoke", "smb_general", <CommandPalette />);
  fireEvent.keyDown(window, { ctrlKey: true, key: "k" });
  const dialog = within(await screen.findByRole("dialog", { name: "Command Palette" }));
  const input = dialog.getByRole("textbox");
  const search = (value: string) => fireEvent.change(input, { target: { value } });
  search("26   tube");
  const found = await dialog.findByRole("button", { name: /Schrader.*2 ea available.*Drawer 3/i });
  expect(found).not.toHaveTextContent("4.25");
  expect(dialog.getByRole("button", { name: /0 ea available.*TU-590-S0/i })).toBeVisible();
  search("tube 26×1⅜");
  expect(await dialog.findByRole("button", { name: /Schrader/ })).toBeVisible();
  expect(dialog.queryByText(/TU-590-S0/)).toBeNull();
  search("drawer3 tube");
  expect(await dialog.findByRole("button", { name: /Schrader/ })).toBeVisible();
  search("tube fitting");
  expect(await dialog.findByRole("button", { name: /Tube fitting.*catalog/i })).toBeVisible();
  search("BIN-9");
  expect(await dialog.findByRole("button", { name: /BIN-9.*1 ea available.*Receiving/ })).toBeVisible();
  search("master TU-590-S");
  expect(await dialog.findByRole("button", { name: /Schrader.*catalog/i })).toBeVisible();
  search("tu-590-s");
  fireEvent.keyDown(input, { key: "Enter" });
  await waitFor(() => expect(sessionStorage.getItem("bomcad.inventory.item.spoke.US01")).toBe("B1"));
  expect(pages).toEqual(["0", "2"]);
});

it("stops a repeated catalog page and offers a retry instead of losing the rest of the search", async () => {
  const offsets: string[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    if (!url.pathname.endsWith("/master/items")) return jsonResp([]);
    offsets.push(url.searchParams.get("offset") ?? "0");
    if (offsets.length > 2) return jsonResp({ items: [], total: 0 });
    return jsonResp({ items: [{ id: "A", data: { name: "Clamp" } }], total: 4 });
  });
  renderLive("spoke", "smb_general", <CommandPalette />);
  fireEvent.keyDown(window, { ctrlKey: true, key: "k" });
  const palette = within(await screen.findByRole("dialog", { name: "Command Palette" }));
  fireEvent.change(palette.getByRole("textbox"), { target: { value: "Clamp" } });
  expect(await palette.findByRole("alert")).toHaveTextContent("Try again");
  expect(offsets).toEqual(["0", "1"]);
});
