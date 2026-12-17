import { QueryClient } from "@tanstack/react-query";
import { describe, expect, it, vi } from "vitest";
import { bomcadApi } from "../../api/client";
import { workFormat } from "../../kept/work";
import type { GuestSalesRecord } from "../operations/guest/guestSalesRecord";
import { needsSalesReview, readCustomerDocument, saveWorkspaceSale, workspaceSalesCopy, workspaceSalesRequest } from "./workspaceSalesCopy";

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
  it("brings in the reviewed copy with its number, pricing, tax, and editable history", () => {
    const imported = workspaceSalesCopy(JSON.parse(JSON.stringify(estimate)));
    const { operation, payload } = workspaceSalesRequest(imported, "US01");
    expect(operation).toBe("books.estimates.create");
    expect(payload).toMatchObject({
      company: "US01",
      estimate_id: estimate.id,
      customer_name: fields.customer,
      estimated_tax: "8.50",
      lines: [{ description: "Install outlet", quantity: "2.250000", unit_price: "100.00" }],
      customer_document: {
        job: fields.job, notes: fields.notes, units: ["hr"], editable_copy: estimate,
        address: { street: "48 Elm Avenue", street2: "Unit 2", city: "Allston", state: "MA", postal_code: "02134", country_iso2: "US" },
      },
    });
    const { address: _, ...unaddressed } = fields;
    const older = { ...estimate, draft: unaddressed, revisions: [{ revision: 1, savedAt, fields: unaddressed }] };
    expect(workspaceSalesRequest(workspaceSalesCopy(older), "US01").payload.customer_document).not.toHaveProperty("address");
    expect(readCustomerDocument(payload.customer_document)?.editable_copy).toEqual(estimate);
    expect(readCustomerDocument({ ...payload.customer_document, editable_copy: { ...estimate, revisions: [] } })?.editable_copy)
      .toEqual({ ...estimate, revisions: [] });
    expect(readCustomerDocument({ ...payload.customer_document, editable_copy: { ...estimate, id: "EST-1216" } })?.editable_copy)
      .toBeUndefined();
  });

  it("keeps a guest invoice linked to its estimate without replacing the invoice's own number", () => {
    const invoice: GuestSalesRecord = { ...estimate, id: "INV-20261012-B1B2C3D4", kind: "invoice", from: estimate.id };
    expect(workspaceSalesRequest(workspaceSalesCopy(invoice), "US01")).toMatchObject({
      operation: "books.invoices.create",
      payload: { estimate_id: estimate.id, invoice_id: invoice.id, customer_id: "GUEST-" + estimate.id },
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
    const write = vi.spyOn(bomcadApi, "booksOp").mockRejectedValue(new Error("Unexpected Books operation"));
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
