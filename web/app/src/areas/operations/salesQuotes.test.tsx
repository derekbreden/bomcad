import { cleanup, fireEvent, screen, waitFor } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import * as format from "../../lib/format";
import { jsonResp, renderLive } from "../../test/liveView";
import { SalesCpqView } from "./SalesCpqView";
import { readInquiry, readQuoteSheet } from "./SalesQuoteInput";
import { quoteDraft, sampleQuoteDocument } from "./SalesQuoteDocument";
import type { SalesItem, UnifiedQuoteRow } from "./SalesQuoteModel";

const valve: SalesItem = {
  id: "VALVE", sku: "VA-10", name: "Valve", base_unit: "ea", default_sell_price: "590.00", standard_unit_cost_6dp: "245",
};
const northstar = { id: "C1", name: "Northstar", email: "orders@customer.example" };
const quote: UnifiedQuoteRow = {
  id: "Q1", source: "sales_quote", customerId: "C1", customerName: northstar.name, title: "Pressure valves",
  date: "2026-01-01", validUntil: "2026-01-31", status: "draft", mode: "standard_lines",
  totalDisplay: "$590.00", qtyOptions: [],
  lines: [{ line_no: 10, item_id: valve.id, description: valve.name, qty: "1", unit_price: "590.00", unit: "ea" }],
};

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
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
  expect(() => readQuoteSheet('VA-10,3,"50', [valve])).toThrow(/quotation mark/);
});

it("recognizes exact customer and part references without turning shipping dates into quantities", () => {
  const source = "From: Buyer <orders@customer.example>\nSubject: Monthly order\nShip by 2027-01-04. 30 × VA-10\nVA-100 qty 5\nVALVE qty: 12";
  expect(readInquiry(source, [valve], [northstar])).toMatchObject({
    customer: northstar, title: "Monthly order", lines: [{ quantity: "30" }, { quantity: "12" }],
  });
  expect(readInquiry("Ship 2027-01-04 VA-10", [valve], []).lines[0].quantity).toBe("");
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
  expect(doc).toContain("&lt;script&gt;");
  expect(doc).not.toContain("<script>");
});

it("uses the priced inquiry to create a saved document, then records delivery and acceptance only on confirmation", async () => {
  const saved: Record<string, unknown>[] = [];
  const events: string[] = [];
  const pdf = new Blob(["%PDF"], {type: "application/pdf"});
  vi.spyOn(bomcadApi, "downloadSalesQuotePdf").mockResolvedValue({blob: pdf, filename: "Q1.pdf", sha256: null});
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
  fireEvent.click(await screen.findByRole("button", {name: "Download PDF"}));
  expect(receive).toHaveBeenCalledWith(pdf, "Q1.pdf");
  fireEvent.click(screen.getByTestId("quote-send-Q1"));
  expect(events).toEqual([]);
  fireEvent.click(screen.getByRole("button", {name: "I sent this quote"}));
  fireEvent.click(await screen.findByTestId("quote-accept-Q1"));
  expect(events).toEqual(["sent"]);
  fireEvent.click(screen.getByRole("button", {name: "Customer accepted"}));
  expect(await screen.findByText("Ready for an order")).toBeVisible();
  expect(events).toEqual(["sent","accepted"]);
  fireEvent.click(screen.getByRole("button", {name:"Quotes (1)"}));
  expect(screen.getByTestId("quote-count-accepted")).toHaveTextContent("1");
});
