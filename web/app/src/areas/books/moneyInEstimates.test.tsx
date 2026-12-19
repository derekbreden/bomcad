import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { ReceiveWork } from "../../receive/ReceiveWork";
import { jsonResp, renderLive } from "../../test/liveView";
import { todayIsoDate } from "../../lib/format";
import { MoneyInView } from "./MoneyInView";
import type { OfflineSyncState } from "../../offline/useOfflineSync";

const idleSync: OfflineSyncState = {
  isOnline: true,
  isFlushing: false,
  queued: [],
  lastFlush: null,
  refreshQueue: async () => undefined,
  recordServiceVisit: async () => ({ mode: "online", id: "visit-1" }),
  flushNow: async () => ({ flushed: 0, failed: 0, remaining: 0, errors: [] }),
  discardQueued: async () => undefined,
};

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

it("surfaces Bring in an estimate or invoice directly and records customer acceptance on an estimate", async () => {
  const today = todayIsoDate();
  const calls: Array<{ path: string; body?: Record<string, unknown> }> = [];
  let quote: Record<string, unknown> = {
    id: "EST-20261219-A1B2C3D4",
    company: "SE01",
    customer_id: "CUST-NELL",
    offer_buyer: "Nell Testwood",
    title: "Garage subpanel",
    quote_date: today,
    valid_until: "",
    tax_amount: "0.00",
    revision: 1,
    status: "draft",
    lifecycle_status: "draft",
    converted_invoice_ids: [],
    lines: [{ description: "Install 60 A subpanel", qty: "1", unit: "ea", unit_price: "1190.00", line_total: "1190.00" }],
  };

  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (init?.method === "POST") {
      const body = init.body ? JSON.parse(String(init.body)) as Record<string, unknown> : undefined;
      calls.push({ path, body });
      if (path.endsWith("/sales/quotes/EST-20261219-A1B2C3D4/send")) {
        quote = { ...quote, status: "sent", lifecycle_status: "sent" };
        return jsonResp({ ok: true, data: { quote } });
      }
      if (path.endsWith("/sales/quotes/EST-20261219-A1B2C3D4/accept")) {
        quote = { ...quote, status: "approved", lifecycle_status: "accepted", approved_at: `${today}T16:00:00Z` };
        return jsonResp({ ok: true, data: { quote } });
      }
    }
    if (path.endsWith("/sales/quotes")) return jsonResp({ ok: true, data: { quotes: [quote] } });
    if (path.endsWith("/books.invoices.list")) return jsonResp({ ok: true, data: { invoices: [] } });
    if (path.endsWith("/master/companies")) {
      return jsonResp({ ok: true, data: { items: [{ id: "SE01", archived: false, data: { company_code: "SE01", legal_name: "Ray's Electric", base_currency: "USD" } }] } });
    }
    if (path.includes("/master/")) return jsonResp({ ok: true, data: { items: [], total: 0 } });
    return jsonResp({ ok: true, data: [] });
  });

  renderLive("rays-electric", "local_service", <><MoneyInView offlineSync={idleSync} /><ReceiveWork /></>, {
    capabilities: { can_write_sales: true, can_post_invoice: true, can_post_journal: true },
  });

  fireEvent.click(await screen.findByTestId("tab-money-in-invoices"));

  const bringIn = await screen.findByRole("button", { name: "Bring in an estimate or invoice" });
  expect(bringIn).toBeVisible();
  fireEvent.click(bringIn);
  expect(await screen.findByRole("dialog", { name: "Bring in your work" })).toBeVisible();
  fireEvent.click(screen.getAllByRole("button", { name: "Close" })[0]);
  await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

  fireEvent.click(screen.getByRole("button", { name: "More ways to bring money in" }));
  expect(screen.queryByRole("menuitem", { name: "Bring in an estimate or invoice" })).toBeNull();

  const row = (await screen.findByText("EST-20261219-A1B2C3D4")).closest("tr")!;
  expect(within(row).getByTestId("estimate-status-EST-20261219-A1B2C3D4")).toHaveTextContent("Draft");
  fireEvent.click(within(row).getByTestId("estimate-accept-EST-20261219-A1B2C3D4"));

  const modal = within(await screen.findByTestId("accept-estimate-modal"));
  fireEvent.change(modal.getByLabelText(/Note or customer PO/), { target: { value: "Approved by phone" } });
  fireEvent.click(modal.getByRole("button", { name: "Mark accepted" }));

  await waitFor(() => expect(screen.queryByTestId("accept-estimate-modal")).toBeNull());
  const quoteCalls = calls.filter(c => c.path.includes("/sales/quotes/"));
  expect(quoteCalls.map(c => c.path.replace(/^.*\/sales\/quotes\/[^/]+/, ""))).toEqual(["/send", "/accept"]);
  expect(quoteCalls[1].body).toMatchObject({ notes: "Approved by phone" });
  await waitFor(() => expect(screen.getByTestId("estimate-status-EST-20261219-A1B2C3D4")).toHaveTextContent("Accepted"));
  expect(screen.queryByTestId("estimate-accept-EST-20261219-A1B2C3D4")).toBeNull();
});
