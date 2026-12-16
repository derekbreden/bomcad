import { describe, expect, it } from "vitest";
import {
  guestSalesFile,
  type GuestSalesRecord,
} from "../operations/guest/guestSalesRecord";
import { workspaceSalesCopy, workspaceSalesRequest } from "./workspaceSalesCopy";

const fields = {
  seller: "Willow Electric",
  customer: "Morgan Ellis",
  job: "Garage outlet",
  date: "2026-10-12",
  dueDate: "2026-11-11",
  notes: "Includes testing",
  tax: "8.50",
  lines: [{ description: "Install outlet", quantity: "2.25", unitPrice: "100", unit: "hr" }],
};
const savedAt = "2026-10-12T09:00:00.000Z";
const estimate: GuestSalesRecord = {
  id: "EST-20261012-A1B2C3D4",
  kind: "estimate",
  updatedAt: savedAt,
  draft: fields,
  revisions: [{ revision: 1, savedAt, fields }],
};

describe("workspace sales copies", () => {
  it("brings in the reviewed copy with its number, pricing, tax, and editable history", () => {
    const imported = workspaceSalesCopy(guestSalesFile(estimate));
    const { operation, payload } = workspaceSalesRequest(imported, "US01");
    expect(operation).toBe("books.estimates.create");
    expect(payload).toMatchObject({
      company: "US01",
      estimate_id: estimate.id,
      customer_name: fields.customer,
      estimated_tax: "8.50",
      lines: [{ description: "Install outlet", quantity: "2.250000", unit_price: "100.00" }],
      customer_document: {
        job: fields.job,
        notes: fields.notes,
        units: ["hr"],
        editable_copy: { format: "bomcad-sales", record: estimate },
      },
    });
  });

  it("keeps a guest invoice linked to its estimate without replacing the invoice's own number", () => {
    const invoice: GuestSalesRecord = {
      ...estimate,
      id: "INV-20261012-B1B2C3D4",
      kind: "invoice",
      sourceEstimate: estimate.id,
    };
    expect(workspaceSalesRequest(workspaceSalesCopy(guestSalesFile(invoice)), "US01")).toMatchObject({
      operation: "books.invoices.create",
      payload: { estimate_id: estimate.id, invoice_id: invoice.id },
    });
  });

  it("leaves unreviewed changes available to edit rather than saving the previous revision", () => {
    const source = guestSalesFile({ ...estimate, draft: { ...fields, job: "Two garage outlets" } });
    expect(() => workspaceSalesCopy(source)).toThrow("Review the latest changes");
  });
});
