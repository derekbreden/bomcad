import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { workFile } from "../../kept/work";
import { peekNavHint } from "../../lib/navHints";
import { openReceiver } from "../../receive/opening";
import { ReceiveWork } from "../../receive/ReceiveWork";
import { newGuestSale, reviewGuestSale, type GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { estimateQuoteRequest, invoiceRequest } from "./workspaceSalesCopy";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({
    activeTenant: "shop",
    activeTenantObj: { companies: ["WEST"], legal_name: "Marigold Electric" },
    isLiveServerConnected: true,
    liveAuthenticated: true,
    navigate,
    inspect: vi.fn(),
    capabilities: { can_write_sales: true, can_post_invoice: true },
  }),
  useCapabilities: () => ({ can_write_sales: true, can_post_invoice: true }),
}));

beforeEach(async () => {
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

afterEach(() => {
  vi.unstubAllGlobals();
  navigate.mockClear();
  sessionStorage.clear();
});

function sale() {
  const record = newGuestSale("estimate");
  return reviewGuestSale({ ...record, draft: {
    ...record.draft,
    seller: "Marigold Electric",
    customer: "Hawthorn Homes",
    job: "Garage outlet",
    lines: [{ description: "Install outlet", unit: "hr", quantity: "2", unitPrice: "90" }],
  } });
}

type Item = { id: string; data: Record<string, unknown> };

async function bringIn(record: GuestSalesRecord, saved?: GuestSalesRecord, books: Item[] = [
  { id: "CUST-HAWTHORN", data: { name: "Hawthorn Homes" } },
  { id: "CUST-HAWTHORN-LLC", data: { name: "Hawthorn Homes LLC" } },
], items: Item[] = []) {
  const earlier = { id: "CUST-HAWTHORN-LLC", name: "Hawthorn Homes LLC" };
  const quote = saved?.kind === "estimate" &&
    { ...estimateQuoteRequest(saved, "WEST", earlier.id), offer_buyer: earlier.name };
  const invoice = saved?.kind === "invoice" && invoiceRequest(saved, "WEST", earlier);
  const posted = vi.fn();
  const fetch = vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    const writing = options?.method === "POST";
    let data: unknown = {};
    if (path.endsWith("/master/companies")) {
      data = { items: [{ id: "WEST", archived: false, data: { legal_name: "Marigold Electric", currency: "USD" } }] };
    } else if (path.endsWith("/sales/quotes") && !writing) {
      data = { quotes: quote ? [quote] : [] };
    } else if (path.endsWith("/books.invoices.list")) {
      data = { invoices: invoice ? [invoice] : [] };
    } else if (path.endsWith("/master/customers") && !writing) {
      data = { items: books };
    } else if (path.endsWith("/master/items")) {
      data = { items };
    } else if (writing) {
      posted(path.replace(/^.*\/tenants\/[^/]+/, ""), JSON.parse(String(options?.body)));
    }
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  });
  vi.stubGlobal("fetch", fetch);
  render(<QueryClientProvider client={new QueryClient()}><ReceiveWork /></QueryClientProvider>);
  act(() => openReceiver());
  fireEvent.change(await screen.findByLabelText("PDF or file to bring in"), {
    target: { files: [new File([workFile(record)], record.id + ".bomcad.json", { type: "application/json" })] },
  });
  await screen.findByRole("heading", { name: record.draft.job });
  return { posted, fetch };
}

it("uses a saved customer only after selection, saves the estimate as a quote and stays in Money In", async () => {
  const estimate = sale();
  const { posted, fetch } = await bringIn(estimate);
  expect(screen.getByRole("dialog", { name: "Bring in an estimate" })).toBeVisible();
  await screen.findByRole("option", { name: "Hawthorn Homes" });
  const picker = screen.getByLabelText("Customer");
  expect(picker).toHaveValue("");
  expect(fetch.mock.calls.some(([url]) => String(url).includes("/master/customers?company=WEST"))).toBe(true);

  fireEvent.change(picker, { target: { value: "CUST-HAWTHORN-LLC" } });
  fireEvent.change(picker, { target: { value: "" } });
  expect(picker).toHaveValue("");
  fireEvent.change(picker, { target: { value: "CUST-HAWTHORN-LLC" } });
  fireEvent.click(screen.getByRole("button", { name: "Save estimate" }));
  await waitFor(() => expect(posted).toHaveBeenCalledWith("/sales/quotes", expect.objectContaining({
    id: estimate.id,
    company: "WEST",
    customer_id: "CUST-HAWTHORN-LLC",
    title: "Garage outlet",
    customer_document: expect.objectContaining({ editable_copy: estimate }),
  })));
  await waitFor(() => expect(navigate).toHaveBeenCalledWith("books.money-in"));
  expect(peekNavHint("bomcad.books.focusEstimateId")).toBe(estimate.id);
  expect(screen.queryByRole("dialog")).toBeNull();
});

it.each(["estimate", "invoice"] as const)("keeps the customer from an earlier %s", async first => {
  const estimate = sale();
  const invoice = reviewGuestSale(newGuestSale("invoice", estimate));
  const saved = first === "estimate" ? estimate : invoice;
  const next = first === "estimate" ? invoice : estimate;
  const { posted } = await bringIn(next, saved);
  await screen.findByText(`Customer from the saved ${first}`);
  expect(screen.queryByLabelText("Customer in Books")).toBeNull();
  const submit = screen.getByRole("button", { name: next.kind === "invoice" ? "Post invoice" : "Save estimate" });
  expect(submit).toBeDisabled();
  fireEvent.click(screen.getByRole("button", { name: "Use Hawthorn Homes LLC" }));
  fireEvent.click(submit);
  if (next.kind === "invoice") {
    await waitFor(() => expect(posted).toHaveBeenCalledWith(`/sales/quotes/${estimate.id}/invoice`,
      expect.objectContaining({ invoice_id: next.id, customer_document: expect.objectContaining({ editable_copy: next }) })));
    await waitFor(() => expect(navigate).toHaveBeenCalledWith("books.money-in"));
    expect(peekNavHint("bomcad.books.focusInvoiceId")).toBe(next.id);
  } else {
    await waitFor(() => expect(posted).toHaveBeenCalledWith("/sales/quotes", expect.objectContaining({
      id: estimate.id, customer_id: "CUST-HAWTHORN-LLC",
    })));
  }
});

it("opens a draft in the workspace editor to finish before anything reaches Books", async () => {
  const estimate = sale();
  const draft = { ...estimate, draft: { ...estimate.draft, job: "Garage outlet and lights" } };
  const { posted } = await bringIn(draft);
  await screen.findByRole("option", { name: "Hawthorn Homes" });
  fireEvent.click(screen.getByRole("button", { name: "Continue editing" }));
  const editor = await screen.findByRole("dialog", { name: "Edit estimate" });
  expect(editor).toBeVisible();
  expect(screen.getByRole("textbox", { name: "Job" })).toHaveValue("Garage outlet and lights");
  expect(posted).not.toHaveBeenCalled();
});

it("finds the customer at the estimate's address, and only there", async () => {
  const estimate = sale();
  const addressed = reviewGuestSale({ ...estimate, draft: { ...estimate.draft,
    address: { street: "12 Oak Street", city: "Springfield", state: "IL", postalCode: "62704" } } });
  const { posted } = await bringIn(addressed, undefined, [
    { id: "CUST-HAWTHORN", data: { name: "Hawthorn Homes", billing_address: { street: "9 Elm Road", city: "Peoria", state: "IL", postal_code: "61602" } } },
    { id: "CUST-HAWTHORN-2", data: { name: "Hawthorn Homes", billing_address: { street: "12 Oak Street", city: "Springfield", state: "IL", postal_code: "62704" } } },
  ]);
  expect(await screen.findByText("Customer at this address")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Save estimate" }));
  await waitFor(() => expect(posted).toHaveBeenCalledWith("/sales/quotes", expect.objectContaining({ customer_id: "CUST-HAWTHORN-2" })));
});

it("makes a new customer of a name and address nobody in the workspace has, and names catalog parts", async () => {
  const estimate = reviewGuestSale({ ...sale(), draft: { ...sale().draft,
    address: { street: "12 Oak Street", city: "Springfield", state: "IL", postalCode: "62704" },
    lines: [
      { description: "Install outlet", unit: "hr", quantity: "2", unitPrice: "90" },
      { description: "GFCI outlet", unit: "ea", quantity: "1", unitPrice: "24" },
    ] } });
  const { posted } = await bringIn(estimate, undefined, [], [
    { id: "GFCI-20A", data: { id: "GFCI-20A", sku: "GFCI-20A", name: "GFCI outlet", base_unit: "ea", kind: "purchased" } },
  ]);
  expect(await screen.findByText("GFCI-20A")).toBeVisible();
  await screen.findByRole("button", { name: "Save estimate" });
  await waitFor(() => expect(screen.getByRole("button", { name: "Save estimate" })).toBeEnabled());
  fireEvent.click(screen.getByRole("button", { name: "Save estimate" }));
  await waitFor(() => expect(posted).toHaveBeenCalledWith("/master/customers", expect.objectContaining({
    id: "CUST-HAWTHORN-HOMES", name: "Hawthorn Homes",
    billing_address: expect.objectContaining({ street: "12 Oak Street", postal_code: "62704" }),
  })));
  await waitFor(() => expect(posted).toHaveBeenCalledWith("/sales/quotes", expect.objectContaining({
    customer_id: "CUST-HAWTHORN-HOMES",
    lines: [expect.not.objectContaining({ item_id: expect.anything() }), expect.objectContaining({ item_id: "GFCI-20A" })],
  })));
});
