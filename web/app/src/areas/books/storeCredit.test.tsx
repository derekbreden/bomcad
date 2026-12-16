import { fireEvent, screen } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { PropertiesInspector } from "../../components/PropertiesInspector";
import { useOfflineSync } from "../../offline/useOfflineSync";
import { jsonResp, renderLive } from "../../test/liveView";
import { MoneyInView } from "./MoneyInView";

const customer = { customer_name: "Hannah Bell", customer_id: "CUST-HANNAH-BELL" };
const memo = { ...customer, invoice_id: "CM-501", date: "2026-01-05", grand_total: "-27.95", status: "credit_open" };
const first = { kind: "applied_to", date: "2026-01-09", reference: "RC-101", amount: "12.45" };
const second = { ...first, date: "2026-01-10", reference: "RC-102", amount: "15.50" };

function Books() {
  const sync = useOfflineSync("cycles");
  return <><MoneyInView offlineSync={sync} /><PropertiesInspector /></>;
}

function open(invoices: unknown[]) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async input =>
    jsonResp({ ok: true, data: String(input).endsWith("/books.invoices.list") ? { invoices } : [] }));
  renderLive("cycles", "smb_general", <Books />);
}

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

it("shows the credit used and left on a memo separately from any refund", async () => {
  open([
    { ...memo, open_amount: "-15.50", activity: [first] },
    { ...memo, invoice_id: "CM-502", open_amount: "0.00", status: "refunded",
      activity: [first, { ...second, kind: "refund" }] },
    { ...memo, invoice_id: "CM-503", open_amount: "-27.95" },
  ]);
  const partial = await screen.findByRole("row", { name: /CM-501/ });
  expect(partial).toHaveTextContent("Credit left $15.50");
  expect(partial).toHaveTextContent("Credit used $12.45");
  const refunded = screen.getByRole("row", { name: /CM-502/ });
  expect(refunded).toHaveTextContent("Credit left $0.00");
  expect(refunded).toHaveTextContent("Credit used $12.45");
  expect(refunded).toHaveTextContent("Refunded $15.50");
  expect(screen.getByRole("row", { name: /CM-503/ })).not.toHaveTextContent("Credit used");
  fireEvent.click(partial);
  const detail = await screen.findByTestId("properties-inspector");
  expect(detail).toHaveTextContent(/Credit used\s*\$12\.45/);
  expect(detail).toHaveTextContent(/Credit available\s*\$15\.50/);
});

it("shows the returned length and original shelf price beside the rounded credit", async () => {
  open([{ ...memo, grand_total: "-4.78", open_amount: "-4.78", returned_unit: "yd",
    lines: [{ part_id: "COT", description: "Cotton", quantity: "0.375000", unit_price: "12.75" }] }]);
  fireEvent.click(await screen.findByRole("row", { name: /CM-501/ }));
  const detail = await screen.findByTestId("properties-inspector");
  expect(detail).toHaveTextContent("0.375 yd × $12.75");
  expect(detail).toHaveTextContent(/Credit available\s*\$4\.78/);
});

it("keeps the credit left at sale on a receipt when the memo has since been spent", async () => {
  open([
    { ...memo, status: "applied", open_amount: "0.00", activity: [first, second] },
    { ...customer, invoice_id: first.reference, date: first.date, grand_total: first.amount, status: "paid",
      amount_paid: "0.00", amount_credited: first.amount, tax_amount: "0.95", open_amount: "0",
      counter_sale: { company: "US01", plant: "Main", currency: "USD", payment: "credit",
        part_id: "TUBE", storage_location: "Wall",
        credit: { ...customer, credit_id: memo.invoice_id, amount: first.amount, available: "27.95" } } },
  ]);
  const spent = await screen.findByRole("row", { name: /CM-501/ });
  expect(spent).toHaveTextContent("Credit left $0.00");
  expect(spent).toHaveTextContent("Credit used $27.95");
  expect(spent).not.toHaveTextContent("of $27.95");
  fireEvent.click(screen.getByRole("row", { name: /RC-101/ }));
  const detail = await screen.findByTestId("properties-inspector");
  expect(detail).toHaveTextContent("CM-501 · Jan 5, 2026");
  expect(detail).not.toHaveTextContent(customer.customer_id);
  expect(detail).toHaveTextContent(/Store credit used\s*\$12\.45/);
  expect(detail).toHaveTextContent(/Credit left at sale\s*\$15\.50/);
});
