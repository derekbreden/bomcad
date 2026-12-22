import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import * as format from "../../lib/format";
import { jsonResp, renderLive } from "../../test/liveView";
import { SalesCpqView } from "./SalesCpqView";
import { readInquiry, readQuoteSheet } from "./SalesQuoteInput";
import { quoteDraft, sampleQuoteDocument } from "./SalesQuoteDocument";
import type { SalesItem, UnifiedQuoteRow } from "./SalesQuoteModel";
import { newGuestSale, reviewGuestSale } from "./guest/guestSalesRecord";
import { estimateQuoteRequest } from "../books/workspaceSalesCopy";
import * as customerPdf from "./guest/GuestSalesPdf";

vi.mock("./guest/GuestSalesPdf", () => ({ customerCopyPdf: vi.fn() }));

const valve: SalesItem = {
  id: "VALVE", sku: "VA-10", name: "Valve", base_unit: "ea", default_sell_price: "590.00", standard_unit_cost_6dp: "245",
};
const northstar = { id: "C1", name: "Northstar", email: "orders@customer.example" };
const quote: UnifiedQuoteRow = {
  id: "Q1", revision: 1, customerId: "C1", customerName: northstar.name, title: "Pressure valves",
  date: "2026-01-01", validUntil: "2026-01-31", status: "draft", mode: "standard_lines",
  totalDisplay: "$590.00", qtyOptions: [],
  lines: [{ line_no: 10, item_id: valve.id, description: valve.name, qty: "1", unit_price: "590.00", unit: "ea" }],
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  sessionStorage.removeItem("bomcad.sales.focusOrderId");
});

function contents(blob: Blob): Promise<string> {
  return new Promise((resolve) => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.readAsText(blob);
  });
}

it("reads spreadsheet columns, escaped CSV cells and explicit prices without losing unmatched lines", () => {
  const rows = readQuoteSheet('Description,Unit Price,Part number,Qty\r\n"Valve, 3""",$780.50,va-10,30\r\nService,"$1,250.00",,1', [valve]);
  expect(rows).toMatchObject([
    { part: "VALVE", description: 'Valve, 3"', quantity: "30", price: "780.50" },
    { part: "", description: "Service", quantity: "1", price: "1250.00" },
  ]);
  expect(readQuoteSheet("VA-10\t25", [valve])[0]).toMatchObject({ part: valve.id, quantity: "25", price: null });
  expect(() => readQuoteSheet("SKU,qty\nVA-10,1\nVA-10,-1", [valve])).toThrow(/Row 3/);
  expect(() => readQuoteSheet("VA-10,3,$oops", [valve])).toThrow(/unit price/);
  expect(() => readQuoteSheet('VA-10,3,"50', [valve])).toThrow("Check the quotation marks in row 1.");
  expect(readQuoteSheet("Quote for Northstar\n\nSKU\tQty\nVA-10\t2", [valve])).toMatchObject([{ part: valve.id, quantity: "2" }]);
  expect(() => readQuoteSheet("SKU\tQty\n\nVA-10\t0", [valve])).toThrow("Row 3 needs a positive quantity.");
});

it("recognizes exact customer and part references without turning shipping dates into quantities", () => {
  const source = "From: Buyer <orders@customer.example>\nSubject: Monthly order\nShip by 2027-01-04. 30 × VA-10\nVA-100 qty 5\nVALVE qty: 12";
  expect(readInquiry(source, [valve], [northstar])).toMatchObject({
    customer: northstar, title: "Monthly order", lines: [{ quantity: "30" }, { quantity: "12" }],
  });
  expect(readInquiry("Ship 2027-01-04 VA-10", [valve], []).lines[0].quantity).toBe("");
});

it("uses the sender, never an account mentioned inside a private inquiry", () => {
  const fromJune = "From: June Moreno <june@example.com>\nPlease match Northstar's last price. CC orders@customer.example";
  expect(readInquiry(fromJune, [], [northstar])).toMatchObject({
    customer: undefined, sender: { name: "June Moreno", email: "june@example.com" },
  });
  expect(readInquiry("From: orders@customer.example", [], [northstar, { ...northstar, id: "C2" }]).customer).toBeUndefined();
});

it("creates a local unsent MIME message with the saved document and keeps the printable sample inert", async () => {
  const pdf = { arrayBuffer: async () => new Uint8Array([0, 255, 37, 80, 68, 70]).buffer } as Blob;
  const mail = await contents(await quoteDraft(quote, northstar.email, "Seller", pdf));
  expect(mail).toContain("X-Unsent: 1\r\nTo: orders@customer.example");
  expect(mail).toContain('attachment; filename="Q1.pdf"');
  expect(mail).toContain("AP8lUERG");
  await expect(quoteDraft(quote, "sales@example.org\r\nBcc: x@example.org", "Seller", pdf)).rejects.toThrow(/address/);
  const doc = await contents(sampleQuoteDocument({ ...quote, notes: "<script>open()</script>" }, "Seller").blob);
  expect(doc).toContain("Northstar");
  expect(doc).toContain("$590.00");
  expect(doc).toContain("Sample quote Q1");
  expect(doc).toContain("&lt;script&gt;");
  expect(doc).not.toContain("<script>");
  const copy = sampleQuoteDocument({ ...quote, customerName: "Maple Bend / Workshop", seller: "Red Canoe Electrical" }, "Red Canoe Electrical");
  expect(copy.filename).toBe("Maple Bend Workshop - Q1.html");
  const estimate = await contents(copy.blob);
  expect(estimate).toContain("Red Canoe Electrical");
  expect(estimate).toContain("Estimate Q1");
  expect(estimate).not.toContain("Sample quote");
});

it("shows the buyer the revision and requested date while keeping costs and engineering evidence internal", async () => {
  const line = { ...quote.lines[0], configuration_json: {
    study: { partId: valve.id, toRevision: "B", quantity: 1, components: [], change: "Check seal", materialCost: 183.47 },
    additional_batch_cost: "12.35", estimated_unit_cost: "195.820000", requested_ship_date: "2027-05-21",
  }};
  const doc = await contents(sampleQuoteDocument({ ...quote, lines: [line] }, "Seller").blob);
  expect(doc).toContain("VALVE · Rev B");
  expect(doc).toContain("Requested ship date May 21, 2027");
  expect(doc).toContain("$590.00");
  expect(doc).not.toMatch(/Check seal|183\.47|12\.35|195\.82/);
});

it("names the printable estimate for the customer, entered job and quote ID", () => {
  const estimate = { ...quote, seller: "Red Canoe Electrical", customerName: "Maple / Millcraft" };
  expect(sampleQuoteDocument({ ...estimate, printableJob: ' Maple Garage / "Bay": 2?\u0000 ' }, estimate.seller).filename)
    .toBe("Maple Millcraft - Maple Garage Bay 2 - Q1.html");

  const job = quote.lines[0].description;
  expect(sampleQuoteDocument({ ...estimate, title: job, printableJob: job }, estimate.seller).filename)
    .toBe("Maple Millcraft - Valve - Q1.html");

  const long = sampleQuoteDocument({ ...estimate, customerName: "🧰".repeat(60), printableJob: "🔧".repeat(60) }, estimate.seller).filename;
  expect(new TextEncoder().encode(long).length).toBeLessThan(255);
  expect(long).toMatch(/ - Q1\.html$/);
});

it("keeps a generated quote title out of the printable estimate filename when Job is blank", () => {
  const estimate = { ...quote, title: "Valve + 1 more", seller: "Red Canoe Electrical" };
  expect(sampleQuoteDocument(estimate, estimate.seller).filename).toBe("Northstar - Q1.html");
  expect(sampleQuoteDocument({ ...quote, printableJob: "Workshop" }, "Seller").filename).toBe("Q1.html");
});

it("keeps an estimate request before pricing and reopens it with its private note", async () => {
  const saved: Record<string, unknown>[] = [];
  const quoteWrites: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const data = JSON.parse(String(init?.body ?? "{}"));
    const ok = (value: unknown) => jsonResp({ok: true, data: value});
    if (url.pathname.endsWith("/master/customers")) return ok({items: [{id: "C1", data: northstar}]});
    if (url.pathname.endsWith("/crm/follow-ups")) {
      expect(url.searchParams.get("company")).toBe("US01");
      return ok({follow_ups: saved.filter((row) => !row.follow_up_completed)});
    }
    if (url.pathname.endsWith("/crm/customers/C1/activities") && init?.method === "POST") {
      const row = { ...data, id: "ACT-1", customer_name: northstar.name, customer_id: northstar.id };
      saved.push(row);
      return ok(row);
    }
    if (url.pathname.endsWith("/crm/activities/ACT-1") && init?.method === "PATCH") {
      Object.assign(saved[0], data);
      return ok(saved[0]);
    }
    if (url.pathname.endsWith("/sales/quotes") && init?.method === "POST") quoteWrites.push(data);
    return ok({items: [], members: [], quotes: [], escalations: []});
  });
  const openQuotes = () => renderLive("sparkline", "local_service", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true },
  });
  const first = openQuotes();
  fireEvent.click(await screen.findByRole("button", {name: /Save a request/}));
  fireEvent.change(await screen.findByLabelText("Customer"), {target: {value: northstar.id}});
  fireEvent.change(screen.getByLabelText("What are you estimating?"), {target: {value: "Garage workshop"}});
  fireEvent.change(screen.getByLabelText("Private notes"), {target: {value: "Measure the panel run first"}});
  fireEvent.click(screen.getByRole("button", {name: "Save request"}));
  expect(await screen.findByRole("heading", {name: "Estimates to price"})).toBeVisible();
  expect(saved).toMatchObject([{kind: "estimate_request", follow_up_due_date: null, subject: "Garage workshop"}]);
  expect(quoteWrites).toEqual([]);
  first.unmount();

  openQuotes();
  fireEvent.click(await screen.findByRole("button", {name: "Garage workshop"}));
  expect(screen.getByLabelText("Private notes")).toHaveValue("Measure the panel run first");
  fireEvent.click(screen.getByRole("button", {name: "Cancel"}));
  fireEvent.click(screen.getByRole("button", {name: "Start quote"}));
  expect(screen.getByLabelText("Job")).toHaveValue("Garage workshop");
  expect(screen.getByLabelText("Notes for the customer")).toHaveValue("");
  expect(screen.getByTestId("quote-price-0")).toHaveValue("");
  expect(screen.getByTestId("save-standard-quote-btn")).toBeDisabled();
  fireEvent.click(screen.getByRole("button", {name: "Cancel"}));
  fireEvent.click(await screen.findByRole("button", {name: "Garage workshop"}));
  fireEvent.click(screen.getByRole("button", {name: "Mark done"}));
  await waitFor(() => expect(screen.queryByRole("button", {name: "Garage workshop"})).not.toBeInTheDocument());
  expect(saved[0].follow_up_completed).toBe(true);
  expect(quoteWrites).toEqual([]);
});

it("keeps a priced Sales estimate subtotal visible until the rest of the lines are complete", async () => {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const customers = path.endsWith("/master/customers") ? [{ id: northstar.id, data: northstar }] : [];
    return jsonResp({ ok: true, data: { items: customers, quotes: [], follow_ups: [] } });
  });
  renderLive("sparkline", "local_service", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true },
  });
  fireEvent.click(await screen.findByTestId("new-quote-btn"));
  await screen.findByRole("option", { name: northstar.name });
  fireEvent.change(screen.getByLabelText("Customer"), { target: { value: northstar.id } });
  const summary = within(within(screen.getByTestId("standard-quote-builder")).getByRole("complementary"));
  const save = summary.getByTestId("save-standard-quote-btn");
  expect(summary.getByText("—", { selector: "strong" })).toBeVisible();
  expect(save).toBeDisabled();

  fireEvent.change(screen.getByLabelText("Description 1"), { target: { value: "Labor" } });
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "570.00" } });
  expect(summary.getByText("$570.00")).toBeVisible();
  expect(save).toBeEnabled();

  fireEvent.click(screen.getByRole("button", { name: "Add a line" }));
  fireEvent.change(screen.getByLabelText("Description 2"), { target: { value: "Materials" } });
  expect(summary.getByText("$570.00")).toBeVisible();
  expect(summary.getByText("Priced lines subtotal · before tax")).toBeVisible();
  expect(save).toBeDisabled();

  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "0" } });
  expect(summary.getByText("$0.00")).toBeVisible();
  expect(save).toBeDisabled();

  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "570.00" } });
  fireEvent.change(screen.getByTestId("quote-price-1"), { target: { value: "120.00" } });
  expect(summary.getByText("$690.00")).toBeVisible();
  expect(summary.getByText("2 items · before tax")).toBeVisible();
  expect(summary.queryByText("Priced lines subtotal · before tax")).not.toBeInTheDocument();
  expect(save).toBeEnabled();
});

it("revises an estimate's customer copy under its number and prints the new copy", async () => {
  const draft = newGuestSale("estimate");
  Object.assign(draft.draft, {
    seller: "Blue Cable Electric", customer: "Morgan Ellis", job: "Garage outlet", notes: "Old note",
    lines: [
      { description: "Labor", quantity: "4", unit: "hr", unitPrice: "80" },
      { description: "Outlet", quantity: "1", unit: "ea", unitPrice: "145" },
    ],
  });
  const original = reviewGuestSale(draft);
  const customerId = "CUST-WORKSPACE-123";
  const customerName = "Ellis Workshop";
  let quote: Record<string, unknown> = {
    ...estimateQuoteRequest(original, "US01", customerId), revision: 1, status: "sent", lifecycle_status: "sent",
    offer_buyer: customerName, converted_invoice_ids: [],
  };
  const writes: Array<Record<string, unknown>> = [];
  const print = vi.spyOn(customerPdf, "customerCopyPdf").mockResolvedValue(new Blob(["%PDF"], { type: "application/pdf" }));
  const savedFiles = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const data = JSON.parse(String(init?.body ?? "{}"));
    const ok = (value: unknown) => jsonResp({ ok: true, data: value });
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      writes.push(data);
      if (writes.length === 1) return jsonResp({ error: "Connection interrupted" }, 503);
      quote = { ...quote, ...data, revision: data.customer_document.editable_copy.revisions.length, status: "draft", lifecycle_status: "draft" };
      return ok({ quote });
    }
    if (path.endsWith("/sales/quotes")) return ok({ quotes: [quote] });
    return ok({ items: [], quotes: [], follow_ups: [] });
  });

  const mount = (capabilities: { can_post_invoice?: boolean }) =>
    renderLive("sparkline", "local_service", <SalesCpqView workspace="quotes" />, { capabilities });
  const app = mount({ can_post_invoice: true });
  fireEvent.click(await screen.findByTestId(`quote-row-${original.id}`));
  expect(await screen.findByText("Old note")).toBeVisible();
  const revise = await screen.findByRole("button", { name: "Revise estimate" });
  await waitFor(() => expect(print).toHaveBeenCalledWith(expect.objectContaining({ revision: 1, notes: "Old note" }),
    expect.objectContaining({ id: original.id, revisions: original.revisions })));
  fireEvent.click(revise);
  const editor = within(screen.getByRole("dialog", { name: "Revise estimate" }));
  expect(editor.getByLabelText("Customer")).toHaveValue(customerName);
  fireEvent.change(editor.getByLabelText("Qty · hr"), { target: { value: "5" } });
  fireEvent.click(editor.getByText("Dates, tax and notes"));
  fireEvent.change(editor.getByLabelText("Notes for the customer"), { target: { value: "Updated note" } });
  fireEvent.click(editor.getByRole("button", { name: "Save revision" }));
  expect(await editor.findByRole("alert")).toBeVisible();
  expect(editor.getByLabelText("Qty · hr")).toHaveValue("5");
  fireEvent.click(editor.getByRole("button", { name: "Save revision" }));
  const review = within(screen.getByTestId(`quote-review-${original.id}`));
  expect(await review.findByText(/Revision 2/)).toBeVisible();
  expect(review.getByText("$545.00")).toBeVisible();
  expect(review.getByText("Updated note")).toBeVisible();
  await waitFor(() => expect(print).toHaveBeenCalledWith(expect.objectContaining({ revision: 2, notes: "Updated note" }),
    expect.objectContaining({ id: original.id, revisions: [original.revisions[0], expect.objectContaining({ revision: 2 })] })));
  expect(writes).toHaveLength(2);
  expect(writes[0]).toEqual(writes[1]);
  expect(writes[1]).toMatchObject({
    id: original.id, company: "US01", customer_id: customerId, title: "Garage outlet",
    customer_document: { editable_copy: {
      id: original.id,
      revisions: [
        original.revisions[0],
        { revision: 2, fields: { notes: "Updated note", lines: [{ quantity: "5" }, { quantity: "1" }] } },
      ],
    } },
  });
  await waitFor(() => expect(review.getByRole("button", { name: "Download PDF" })).toBeEnabled());
  fireEvent.click(review.getByRole("button", { name: "Download PDF" }));
  expect(savedFiles).toHaveBeenCalledWith(expect.any(Blob), expect.stringContaining("Rev 2.pdf"));
  app.unmount();

  const readOnly = mount({});
  fireEvent.click(await screen.findByTestId(`quote-row-${original.id}`));
  expect(await screen.findByText(/Revision 2/)).toBeVisible();
  expect(screen.queryByRole("button", { name: "Revise estimate" })).not.toBeInTheDocument();
  readOnly.unmount();

  quote = { ...quote, status: "converted", lifecycle_status: "converted", converted_invoice_ids: ["INV-1"] };
  mount({ can_post_invoice: true });
  fireEvent.click(await screen.findByTestId(`quote-row-${original.id}`));
  expect(await screen.findByText(/Revision 2/)).toBeVisible();
  expect(screen.queryByRole("button", { name: "Revise estimate" })).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: /Open INV-1/ })).toBeVisible();
});

it("uses the priced inquiry to create a saved document, then records delivery and acceptance only on confirmation", async () => {
  const saved: Record<string, unknown>[] = [];
  const events: string[] = [];
  const deliveries: Record<string,unknown>[] = [];
  const pdf = new Blob(["%PDF"], {type: "application/pdf"});
  const document = { blob: pdf, filename: "Q1.pdf", sha256: null };
  let releaseDocument!: () => void;
  const preparingDocument = new Promise<void>(resolve => { releaseDocument = resolve; });
  vi.stubGlobal("URL", class extends URL {
    static createObjectURL = () => "blob:quote-pdf";
    static revokeObjectURL = () => {};
  });
  vi.spyOn(bomcadApi, "downloadSalesQuotePdf").mockImplementationOnce(async () => {
    await preparingDocument;
    return document;
  }).mockResolvedValue(document);
  const receive = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    const ok = (data: unknown) => jsonResp({ok: true, data});
    if (path.endsWith("/master/customers")) return ok({items: [{id: "C1", data: northstar}]});
    if (path.endsWith("/master/items")) return ok({items: [{id: valve.id, data: valve}]});
    if (path.endsWith("/sales/price-lookup")) return ok({
      net_unit_price: "487.60", unit_cost: "245.00", list_price: "590.00", price_list_id: "OEM",
    });
    if (path.endsWith("/sales/quotes")) {
      if (init?.method === "POST") {
        saved.push({...body, id: "Q1", status: "draft"});
        return ok({quote: saved[0]});
      }
      return ok({quotes: saved});
    }
    if (path.endsWith("/send") || path.endsWith("/accept")) {
      const status = path.endsWith("/send") ? "sent" : "accepted";
      events.push(status);
      if (status === "sent") deliveries.push(body);
      saved[0].status = status;
      return ok({quote: saved[0]});
    }
    return ok({items: [], positions: [], members: [], escalations: [], estimates: []});
  });
  renderLive("midwest", "enterprise_mfg", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true },
  });
  fireEvent.click(await screen.findByTestId("quote-from-inquiry"));
  await waitFor(() => expect(screen.getByTestId("quote-paste").getAttribute("placeholder")).toContain("VA-10"));
  fireEvent.change(screen.getByTestId("quote-paste"), {
    target: {value: "From: orders@customer.example\nSubject: Valve release\n30 x VA-10\nPrivate scheduling details"},
  });
  fireEvent.click(screen.getByRole("button", {name: "Review items"}));
  expect(await screen.findByText("$7,278.00")).toBeVisible();
  expect(screen.getByTestId("quote-price-0")).toHaveValue("487.60");
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
  expect(await screen.findByTestId("quote-review-Q1")).toHaveTextContent("$14,628.00");
  expect(screen.getByRole("button", {name: "Quotes (1)"})).toBeVisible();
  expect(saved[0]).toMatchObject({title: "Valve release", customer_id: "C1", lines: [{item_id: "VALVE", qty: "30", unit_price: "487.60"}]});
  expect(JSON.stringify(saved[0])).not.toMatch(/Private scheduling|margin|cost/);
  const preview = screen.getByRole("button", { name: "Preview PDF" });
  expect(preview).toBeDisabled();
  expect(screen.getByRole("button", { name: "Revise quote" })).toBeEnabled();
  releaseDocument();
  await waitFor(() => expect(preview).toBeEnabled());
  fireEvent.click(await screen.findByRole("button", {name: "Download PDF"}));
  expect(receive).toHaveBeenCalledWith(pdf, "Q1.pdf");
  fireEvent.click(screen.getByTestId("quote-send-Q1"));
  fireEvent.change(screen.getByLabelText("Shared by"), {target:{value:"Message"}});
  expect(screen.queryByLabelText("Email address")).toBeNull();
  expect(events).toEqual([]);
  fireEvent.click(screen.getByRole("button", {name: "I sent this quote"}));
  fireEvent.click(await screen.findByTestId("quote-accept-Q1"));
  expect(events).toEqual(["sent"]);
  expect(deliveries[0]).toMatchObject({notes:"Message"});
  expect(deliveries[0]).not.toHaveProperty("recipient_email");
  fireEvent.click(screen.getByRole("button", {name: "Customer accepted"}));
  expect(await screen.findByText("Ready for an order")).toBeVisible();
  expect(events).toEqual(["sent","accepted"]);
  fireEvent.click(screen.getByRole("button", {name:"Quotes (1)"}));
  expect(screen.getByTestId("quote-count-accepted")).toHaveTextContent("1");
});

it("opens a first account and catalog item without losing the offer or sharing cost", async () => {
  const catalog = { customers: [] as unknown[], items: [] as unknown[] };
  const quotes: unknown[] = [];
  vi.spyOn(bomcadApi, "downloadSalesQuotePdf").mockResolvedValue({ blob: new Blob(), filename: "Q1.pdf", sha256: null });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const data = JSON.parse(String(init?.body ?? "{}"));
    const ok = (value: unknown) => jsonResp({ ok: true, data: value });
    for (const kind of ["customers", "items"] as const) {
      if (!path.endsWith("/master/" + kind)) continue;
      if (init?.method !== "POST") return ok({ items: catalog[kind] });
      const record = { id: data.id, data, version: 1, archived: false };
      catalog[kind].push(record);
      return ok(record);
    }
    if (path.endsWith("/sales/price-lookup")) return ok({ net_unit_price: "635.00", unit_cost: "245.75" });
    if (path.endsWith("/sales/quotes")) {
      if (init?.method !== "POST") return ok({ quotes });
      quotes.push({ ...data, id: "Q1", status: "draft" });
      return ok({ quote: quotes[0] });
    }
    return ok({ items: [], positions: [], members: [], escalations: [], estimates: [] });
  });
  renderLive("harbor", "enterprise_mfg", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true, can_edit_engineering_master: true },
  });
  const enter = (field: Element, value: string) => fireEvent.change(field, { target: { value } });
  const button = (name: string) => screen.getByRole("button", { name });
  fireEvent.click(await screen.findByTestId("new-quote-btn"));
  enter(screen.getByLabelText("Description 1"), "Hydraulic control valve");
  enter(screen.getByTestId("quote-qty-0"), "30");
  enter(screen.getByTestId("quote-price-0"), "590.00");
  fireEvent.click(button("+ New customer"));
  enter(screen.getByLabelText("Customer name"), "Northstar");
  enter(screen.getByLabelText("Customer code"), "N-1");
  fireEvent.click(button("Save customer"));
  await waitFor(() => expect(screen.getByTestId("std-quote-customer-select")).toHaveValue("N-1"));
  fireEvent.click(button("+ New catalog item"));
  expect(screen.getByLabelText("Item name")).toHaveValue("Hydraulic control valve");
  expect(screen.getByLabelText("List price per ea")).toHaveValue("590.00");
  enter(screen.getByLabelText("Part number"), "HC-180");
  enter(screen.getByLabelText("Item type"), "purchased");
  enter(screen.getByLabelText("List price per ea"), "635.00");
  expect(button("Save item")).toBeDisabled();
  enter(screen.getByLabelText("Internal cost per ea"), "245.75");
  fireEvent.click(button("Save item"));
  expect(await screen.findByText("$7,372.50")).toBeVisible();
  expect(await screen.findByText("58.3%")).toBeVisible();
  expect(screen.getByTestId("quote-price-0")).toHaveValue("590.00");
  expect(catalog.items).toMatchObject([{ data: { sku: "HC-180", standard_unit_cost_6dp: "245.75", default_sell_price: "635.00" } }]);
  await waitFor(() => expect(screen.getByTestId("save-standard-quote-btn")).toBeEnabled());
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));
  expect(await screen.findByTestId("quote-review-Q1")).toHaveTextContent("$17,700.00");
  expect(quotes[0]).toMatchObject({ customer_id: "N-1", lines: [{ item_id: "HC-180", qty: "30", unit_price: "590.00" }] });
  expect(JSON.stringify(quotes[0])).not.toMatch(/245\.75|635\.00|margin|cost/);
});

it("revises an accepted quote in-place on engineering correction and compares Revision 1 vs Revision 2", async () => {
  const components = [{ part_id: "BOARD", unit: "ea", qty_required: "10" }];
  const baseEvidence = {
    effectiveDate: "2026-12-15", currentPart: "BOARD", proposedPart: "BOARD",
    currentQty: "1", proposedQty: "2", unit: "ea", basis: "per assembly",
    reason: "Adjust spacing", measurement: "4 mm clear", shortages: "", orderImpact: "",
    workOrders: [], salesOrders: [],
  };
  const studyB = {
    tenant: "telemetry", company: "US01", plant: "P100", effectiveDate: "2026-12-15",
    bomId: "BOM-1", partId: "VALVE", partName: "Valve", unit: "ea",
    fromRevision: "A", toRevision: "B", change: "Adjust spacing", quantity: 5,
    currentMaterialCost: 500, materialCost: 650, unitPrice: "150.00", targetMargin: 35,
    description: "Valve · Proposed revision B · 5 ea",
    components, evidence: baseEvidence,
  };
  const studyC = {
    ...studyB, toRevision: "C", description: "Valve · Proposed revision C · 5 ea",
    evidence: { ...baseEvidence, revisionOf: "ENG-1" },
  };
  const ticketB = {
    key: "ENG-1", project_key: "ENG", company: "US01", issue_type: "change_request",
    status: "returned", resolution: null, blocked_by: [], created_at: "2026-12-15T10:00:00Z",
    custom_fields: {
      change_study: studyB,
      review_log: [{ action: "Return for revision", by: "Pat", actorId: "pat", at: "2026-12-15T11:00:00Z", note: "Fix spacing" }],
    },
  };
  const ticketC = {
    key: "ENG-2", project_key: "ENG", company: "US01", issue_type: "change_request",
    status: "closed", resolution: "approved", blocked_by: [], created_at: "2026-12-15T12:00:00Z",
    custom_fields: {
      change_study: studyC,
      review_log: [
        { action: "Record verification", by: "Pat", actorId: "pat", at: "2026-12-15T12:05:00Z", note: "Verified" },
        { action: "Approve revision", by: "Pat", actorId: "pat", at: "2026-12-15T12:10:00Z", note: "Approved" },
      ],
    },
  };

  let currentQuote: Record<string, unknown> = {
    id: "QT-2026-0001", company: "US01", customer_id: "C1", revision: 1,
    quote_date: "2026-12-15", valid_until: "2027-01-14", title: "Valve · Rev B",
    mode: "standard_lines", status: "approved", lifecycle_status: "accepted",
    customer_po: "HPR-834", sent_by_me: true, tax_amount: "0.00", qty_options: [],
    lines: [{
      line_no: 10, item_id: "VALVE", description: "Valve · Proposed revision B · 5 ea",
      qty: "5", unit: "ea", unit_price: "150.00", line_total: "750.00",
      is_configured_mto: true, configured_bom_json: { lines: components },
      configured_routing_json: { plant: "P100" },
      configuration_json: { study: studyB },
    }],
  };
  let revisionList: Record<string, unknown>[] = [];
  const createCalls: unknown[] = [];
  const reviseCalls: Array<{ path: string; body: Record<string, unknown> }> = [];

  vi.spyOn(bomcadApi, "downloadSalesQuotePdf").mockResolvedValue({ blob: new Blob(["%PDF"]), filename: "quote-QT-2026-0001-revision-2.pdf", sha256: null });
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const path = url.pathname;
    const body = JSON.parse(String(init?.body ?? "{}"));
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (path.endsWith("/master/customers")) return ok({ items: [{ id: "C1", data: northstar }] });
    if (path.endsWith("/master/items")) return ok({ items: [{ id: valve.id, data: valve }] });
    if (path.endsWith("/issues/projects")) return ok([]);
    if (path.endsWith("/issues") && init?.method !== "POST") return ok({ items: [ticketB, ticketC], total: 2 });
    if (path.endsWith("/issues/ENG-2")) return ok({ issue: ticketC });
    if (path.endsWith("/issues/ENG-1")) return ok({ issue: ticketB });
    if (path.endsWith("/sales/quotes") && init?.method === "POST") {
      createCalls.push(body);
      return ok({ quote: body });
    }
    if (path.endsWith("/sales/quotes/QT-2026-0001/revise") && init?.method === "POST") {
      reviseCalls.push({ path, body });
      revisionList = [
        {
          revision: 1, title: currentQuote.title, quote_date: currentQuote.quote_date,
          valid_until: currentQuote.valid_until, lifecycle_status: "revised",
          grand_total: "750.00", accepted_at: "2026-12-15T10:30:00Z", customer_po: "HPR-834",
          lines: currentQuote.lines, study: studyB,
        },
        {
          revision: 2, title: body.title, quote_date: "2026-12-15",
          valid_until: body.valid_until, lifecycle_status: "draft",
          grand_total: "820.00", lines: body.proposed_lines,
          study: body.proposed_lines[0].configuration_json.study, reason: body.reason,
        },
      ];
      currentQuote = {
        ...currentQuote, revision: 2, title: body.title, valid_until: body.valid_until,
        status: "draft", lifecycle_status: "draft", customer_po: undefined,
        lines: body.proposed_lines,
      };
      return ok({ revision: 2, lifecycle_status: "draft", quote: currentQuote });
    }
    if (path.endsWith("/sales/quotes/QT-2026-0001/revisions")) {
      return ok({ quote_id: "QT-2026-0001", revision: 2, revisions: revisionList });
    }
    if (path.endsWith("/sales/quotes")) return ok({ quotes: [currentQuote] });
    return ok({ items: [], positions: [], members: [], escalations: [], estimates: [], quotes: [] });
  });

  renderLive("telemetry", "hardware_d2c", <SalesCpqView workspace="quotes" />, {
    capabilities: { can_write_sales: true },
  });

  fireEvent.click(await screen.findByTestId("quote-row-QT-2026-0001"));
  fireEvent.click(await screen.findByRole("button", { name: "Review corrected quote" }));
  const terms = screen.getByRole("region", { name: "Compare quote terms" });
  expect(terms).toHaveTextContent("Revision 1 · Accepted");
  expect(terms).toHaveTextContent("Revision 2 · ENG-2");
  expect(terms).toHaveTextContent("HPR-834 stays with Revision 1.");
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "164.00" } });
  fireEvent.click(screen.getByTestId("save-standard-quote-btn"));

  expect(await screen.findByTestId("quote-review-QT-2026-0001")).toHaveTextContent("Revision 2");
  expect(createCalls).toHaveLength(0);
  expect(reviseCalls).toHaveLength(1);
  expect(reviseCalls[0].body.proposed_lines).toMatchObject([
    { unit_price: "164.00", configuration_json: { study: { ticketId: "ENG-2", toRevision: "C" } } },
  ]);
  expect((reviseCalls[0].body.proposed_lines as Array<{ configuration_json: Record<string, unknown> }>)[0].configuration_json)
    .not.toHaveProperty("replaces_quote_id");
  const reviewTerms = await screen.findByRole("region", { name: "Compare quote terms" });
  expect(reviewTerms).toHaveTextContent("Revision 1 · Accepted");
  expect(reviewTerms).toHaveTextContent("Revision 2 · ENG-2");
  expect(reviewTerms).toHaveTextContent("HPR-834 stays with Revision 1.");
  expect(reviewTerms).toHaveTextContent("$750.00");
  expect(reviewTerms).toHaveTextContent("$820.00");
});
