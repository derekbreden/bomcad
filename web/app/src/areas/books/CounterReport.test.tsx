import { fireEvent, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import * as exports from "./components/booksExportUtils";
import { ReportsCpaView } from "./ReportsCpaView";

const tender = {
  company: "US01", currency: "USD", plant: "Main", part_id: "FF-R", payment: "cash",
  total_cost: "11.25", storage_location: "Lights",
};
const light = {
  invoice_id: "RC-301", date: "2026-03-02", status: "paid", amount_paid: "25.80", grand_total: "25.80",
  counter_sale: tender, tax_amount: "1.80", lines: [{ description: "Rear light", quantity: "1", unit_price: "24.00" }],
};

function shop(invoices: unknown[]) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async input => {
    const invoiceList = String(input).endsWith("/books.invoices.list");
    return jsonResp({ ok: true, data: invoiceList ? { invoices } : {} });
  });
  renderLive("bikes", "smb_general", <ReportsCpaView />);
}

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

it("keeps sales, store credit issued and credit applied on their own days in Books and on paper", async () => {
  const print = vi.spyOn(exports, "printLedgerTable").mockReturnValue(true);
  const memo = { credit_id: "CM-1", quantity: "1", date: "2026-03-03" };
  const credit = { ...memo, amount: "25.80", customer_name: "Private customer" };
  shop([
    { ...light, counter_sale: { ...tender, returns: [memo] } },
    { invoice_id: memo.credit_id, date: memo.date, grand_total: "-25.80", tax_amount: "-1.80", open_amount: "0" },
    { ...light, invoice_id: "RC-302", date: "2026-03-04" },
    { ...light, invoice_id: "RC-303", date: "2026-03-04", grand_total: "41.92", amount_paid: "16.12",
      amount_credited: "25.80", tax_amount: "2.92", counter_sale: { ...tender, payment: "card", credit },
      lines: [{ description: "Front light", quantity: "1", unit_price: "39.00" }] },
    { ...light, invoice_id: "SERVICE", counter_sale: undefined },
    { ...light, invoice_id: "OTHER", counter_sale: { ...tender, company: "US02" } },
  ]);
  await screen.findByRole("heading", { name: "Daily counter report" });
  expect(screen.getByRole("tab", { name: "Counter sales" })).toHaveAttribute("aria-selected", "true");
  const day = await screen.findByLabelText("Day and location") as HTMLSelectElement;
  expect(day.options).toHaveLength(3);
  const select = (index: number) => fireEvent.change(day, { target: { value: day.options[index].value } });
  const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
  const card = screen.getByLabelText("Card terminal total before fees");
  fireEvent.change(card, { target: { value: "16" } });
  expect(screen.getByText("$0.12 short")).toBeInTheDocument();
  fireEvent.change(card, { target: { value: "16.12" } });
  expect(screen.getByText("Card totals match")).toBeInTheDocument();
  click("Print day");
  const paper = JSON.stringify(print.mock.calls[0][0]);
  expect(paper).toContain("Card $16.12 · Store credit $25.80 · CM-1");
  for (const amount of ["$67.72", "$4.72", "$63.00", "$41.92"]) expect(paper).toContain(amount);
  expect(paper).not.toMatch(/Private customer|11.25|SERVICE|OTHER|RC-301|credit issued/);
  select(1);
  expect(screen.queryByLabelText("Card terminal total before fees")).toBeNull();
  expect(screen.getByRole("button", { name: "CM-1" })).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "RC-301" })).toBeInTheDocument();
  click("Print day");
  const returned = JSON.stringify(print.mock.calls[1][0]);
  expect(returned).toContain("Store credit issued");
  expect(returned).toContain("Net sales before tax");
  expect(returned).toContain("-$24.00");
  expect(returned).toContain("Tax after returns");
  expect(returned).toContain("-$1.80");
  expect(returned).toContain("1 × Rear light · Return on RC-301");
  select(2);
  expect(screen.queryByRole("button", { name: "CM-1" })).toBeNull();
  click("Count cash");
  const count = within(await screen.findByTestId("counter-totals"));
  fireEvent.change(count.getByLabelText("Opening cash"), { target: { value: "100" } });
  fireEvent.change(count.getByLabelText("Counted cash"), { target: { value: "125.80" } });
  expect(count.getByText("Cash matches")).toBeInTheDocument();
});

it("leads to an incomplete receipt before anyone can print a partial day or count cash", async () => {
  shop([{ ...light, amount_paid: "0.01" }]);
  await screen.findByText("Check these records before closing the day");
  expect(screen.getByRole("button", { name: "Print day" })).toBeDisabled();
  expect(screen.queryByRole("button", { name: "Count cash" })).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "RC-301" }));
  expect(sessionStorage.getItem("bomcad.books.focusInvoiceId")).toBe("RC-301");
  expect(sessionStorage.getItem("bomcad.books.invoiceDate")).toBe("2026-03-02");
});
