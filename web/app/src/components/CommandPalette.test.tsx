import { cleanup, fireEvent, screen, within } from "@testing-library/react";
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
