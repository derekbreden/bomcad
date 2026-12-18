import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { workFormat } from "../../kept/work";
import type { GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import {
  catalogMatch, estimateQuoteRequest, invoiceRequest, needsSalesReview, quoteInvoiceRequest, readCustomerDocument,
  saveWorkspaceSale, workspaceSalesCopy,
} from "./workspaceSalesCopy";

const fields = {
  seller: "Willow Electric",
  customer: "Morgan Ellis",
  address: { street: "48 Elm Avenue\nUnit 2", city: "Allston", state: "MA", postalCode: "2134" },
  job: "Garage outlet",
  date: "2026-10-12",
  dueDate: "2026-11-11",
  notes: "Includes testing",
  tax: "8.50",
  lines: [{ description: "Install outlet", quantity: "2.25", unitPrice: "100", unit: "hr" }],
};
const savedAt = "2026-10-12T09:00:00.000Z";
const estimate: GuestSalesRecord = {
  format: workFormat,
  kind: "estimate",
  id: "EST-20261012-A1B2C3D4",
  updatedAt: savedAt,
  draft: fields,
  revisions: [{ revision: 1, savedAt, fields }],
};

describe("workspace sales copies", () => {
  it("brings in the reviewed copy as a quote with its number, pricing, tax, and editable history", () => {
    const imported = workspaceSalesCopy(JSON.parse(JSON.stringify(estimate)));
    const payload = estimateQuoteRequest(imported, "US01", "CUST-MORGAN");
    expect(payload).toMatchObject({
      id: estimate.id,
      company: "US01",
      customer_id: "CUST-MORGAN",
      title: fields.job,
      quote_date: fields.date,
      valid_until: fields.dueDate,
      tax_amount: "8.50",
      lines: [{ line_no: 1, description: "Install outlet", qty: "2.250000", unit: "hr", unit_price: "100.00", line_total: "225.00" }],
      customer_document: {
        job: fields.job, notes: fields.notes, units: ["hr"], editable_copy: estimate,
        address: { street: "48 Elm Avenue", street2: "Unit 2", city: "Allston", state: "MA", postal_code: "02134", country_iso2: "US" },
      },
    });
    expect(payload.lines[0]).not.toHaveProperty("item_id", expect.anything());
    const { address: _, ...unaddressed } = fields;
    const older = { ...estimate, draft: unaddressed, revisions: [{ revision: 1, savedAt, fields: unaddressed }] };
    expect(estimateQuoteRequest(workspaceSalesCopy(older), "US01", "CUST-MORGAN").customer_document).not.toHaveProperty("address");
    expect(readCustomerDocument(payload.customer_document)?.editable_copy).toEqual(estimate);
    expect(readCustomerDocument({ ...payload.customer_document, editable_copy: { ...estimate, revisions: [] } })?.editable_copy)
      .toEqual({ ...estimate, revisions: [] });
    expect(readCustomerDocument({ ...payload.customer_document, editable_copy: { ...estimate, id: "EST-1216" } })?.editable_copy)
      .toBeUndefined();
  });

  it("names a catalog part only when the line names it in the unit it is sold in", () => {
    const items = [{ id: "LABOR", sku: "LAB-1", name: "Install outlet", base_unit: "hr" }, { id: "BOX", name: "Outlet box", base_unit: "ea" }];
    expect(catalogMatch(fields.lines[0], items)?.id).toBe("LABOR");
    expect(catalogMatch({ ...fields.lines[0], description: "lab-1" }, items)?.id).toBe("LABOR");
    expect(catalogMatch({ ...fields.lines[0], unit: "ea" }, items)).toBeUndefined();
    expect(estimateQuoteRequest(estimate, "US01", "CUST-MORGAN", items).lines[0].item_id).toBe("LABOR");
  });

  it("keeps a guest invoice linked to its estimate without replacing the invoice's own number", () => {
    const invoice: GuestSalesRecord = { ...estimate, id: "INV-20261012-B1B2C3D4", kind: "invoice", from: estimate.id };
    expect(invoiceRequest(workspaceSalesCopy(invoice), "US01", { id: "CUST-MORGAN" })).toMatchObject({
      estimate_id: estimate.id, invoice_id: invoice.id, customer_id: "CUST-MORGAN", customer_name: fields.customer,
    });
    expect(quoteInvoiceRequest(invoice, "US01")).toMatchObject({
      invoice_id: invoice.id, tax_amount: "8.50",
      lines: [{ description: "Install outlet", quantity: "2.250000", unit_price: "100.00" }],
      customer_document: { editable_copy: invoice },
    });
  });

  it("brings in unreviewed changes to finish in the workspace rather than saving the previous revision", () => {
    const draft = { ...estimate, draft: { ...fields, job: "Two garage outlets" } };
    expect(workspaceSalesCopy(draft, { allowDraft: true })).toEqual(draft);
    expect(needsSalesReview(draft)).toBe(true);
    expect(() => workspaceSalesCopy(draft)).toThrow("Review the latest changes");
  });

  it("requires review before an imported draft invoice can call Books", async () => {
    const draft: GuestSalesRecord = { ...estimate, id: "INV-20261012-B1B2C3D4", kind: "invoice", revisions: [] };
    const write = vi.spyOn(bomcadApi, "booksOp").mockRejectedValue(new Error("Unexpected write"));
    const queryClient = new QueryClient();
    try {
      const imported = workspaceSalesCopy(draft, { allowDraft: true });
      await expect(saveWorkspaceSale(queryClient, "tenant", "US01", imported)).rejects.toThrow("Review the latest changes");
      expect(write).not.toHaveBeenCalled();
    } finally {
      write.mockRestore();
      queryClient.clear();
    }
  });
});
