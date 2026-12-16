import { act, fireEvent, screen, within } from "@testing-library/react";
import { afterEach, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../test/liveView";
import * as exports from "./components/booksExportUtils";
import { ReportsCpaView } from "./ReportsCpaView";

const tender = {
  company: "US01", currency: "USD", plant: "Main", part_id: "FF-R", payment: "cash",
  total_cost: "11.25", storage_location: "Lights", unit: "ea",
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
  return renderLive("bikes", "smb_general", <ReportsCpaView />);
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
  expect(returned).toContain("1 × Rear light · FF-R · Return on RC-301");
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

it("resumes the drawer and terminal drafts after reloading a day and flags changed payments before printing", async () => {
  const print = vi.spyOn(window, "print").mockImplementation(() => { window.dispatchEvent(new Event("beforeprint")); });
  const cash = { ...light, grand_total: "27.95", amount_paid: "27.95" };
  const card = { ...light, invoice_id: "RC-302", grand_total: "15.05", amount_paid: "15.05",
    counter_sale: { ...tender, payment: "card" } };
  const terminal = "Card terminal total before fees";
  const click = (name: string) => fireEvent.click(screen.getByRole("button", { name }));
  const enter = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
  const first = shop([cash, card]);
  await screen.findByLabelText(terminal);
  enter(terminal, "15.05");
  click("Count cash");
  enter("Opening cash", "100");
  enter("Counted cash", "127.95");
  await screen.findByText("Cash matches");
  click("Close");
  first.unmount();

  const second = shop([card, cash]);
  await screen.findByText("Card totals match");
  expect(screen.getByLabelText(terminal)).toHaveValue("15.05");
  click("Count cash");
  await screen.findByText("Cash matches");
  expect(screen.getByLabelText("Opening cash")).toHaveValue("100");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("127.95");
  click("Print count");
  const sheet = document.querySelector("article.count-paper");
  expect(sheet).toHaveTextContent("Draft cash count");
  expect(sheet).toHaveTextContent("bikes Industrial");
  expect(sheet).toHaveTextContent("Counted cash $127.95");
  act(() => { window.dispatchEvent(new Event("afterprint")); });
  expect(sheet).not.toBeInTheDocument();
  second.unmount();

  shop([cash, { ...card, invoice_id: "REPLACEMENT" }, { ...cash, invoice_id: "EXTRA" }]);
  await screen.findByText(/Card payments changed/);
  expect(screen.queryByText("Card totals match")).toBeNull();
  expect(screen.getByRole("button", { name: "Print day" })).toBeDisabled();
  click("Recheck terminal");
  expect(screen.getByLabelText(terminal)).toHaveFocus();
  click("I checked the terminal");
  expect(screen.getByText("Card totals match")).toBeInTheDocument();
  expect(screen.queryByRole("button", { name: "Recheck terminal" })).toBeNull();
  expect(screen.getByRole("button", { name: "Print day" })).toBeEnabled();
  click("Count cash");
  await screen.findByText(/Cash payments changed/);
  expect(screen.getByLabelText("Counted cash")).toHaveValue("127.95");
  expect(screen.queryByText("Cash matches")).toBeNull();
  expect(screen.queryByText(/short/)).toBeNull();
  enter("Cash taken out", "2");
  expect(screen.getByRole("button", { name: "Print count" })).toBeDisabled();
  fireEvent.submit(screen.getByLabelText("Counted cash").closest("form")!);
  expect(print).toHaveBeenCalledTimes(1);
  act(() => { window.dispatchEvent(new Event("beforeprint")); });
  expect(document.querySelector("article.count-paper")).toHaveTextContent("Cash count incomplete");
  expect(document.querySelector("article.count-paper")).not.toHaveTextContent(/Cash matches|127.95/);
  act(() => { window.dispatchEvent(new Event("afterprint")); });
  click("Close");
  click("Count cash");
  await screen.findByText(/Cash payments changed/);
  click("I recounted the cash");
  expect(screen.getByText("$25.95 short")).toBeInTheDocument();
  enter("Counted cash", "153.90");
  expect(screen.getByText("Cash matches")).toBeInTheDocument();
  click("Clear cash draft");
  click("Close");
  expect(screen.getByLabelText(terminal)).toHaveValue("15.05");
  click("Count cash");
  expect(screen.getByLabelText("Opening cash")).toHaveValue("");
  expect(screen.getByLabelText("Counted cash")).toHaveValue("");
});

it("identifies the returned item on a mixed receipt on screen and on paper", async () => {
  const print = vi.spyOn(exports, "printLedgerTable").mockReturnValue(true);
  const returned = { line_no: 2, credit_id: "CM-CABLE", quantity: "0.75", date: light.date };
  shop([
    { ...light, grand_total: "38.25", amount_paid: "38.25",
      counter_sale: { ...tender, part_id: undefined,
        items: [{ part_id: "FF-R", unit: "ea" }, { part_id: "CAB", unit: "m", lot_id: "A" }], returns: [returned] },
      lines: [...light.lines, { description: "Brake cable", unit_price: "16.60", quantity: "0.75" }] },
    { invoice_id: returned.credit_id, date: light.date, grand_total: "-12.45", tax_amount: "0", open_amount: "-12.45" },
  ]);
  expect(await screen.findByText("0.75 m × Brake cable · CAB · Lot A")).toBeVisible();
  expect(screen.getByText("0.75 m × $16.60")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Print day" }));
  const copy = JSON.stringify(print.mock.calls[0][0]);
  expect(copy).toContain("Brake cable · CAB · Lot A · 0.75 m × $16.60");
  expect(copy).toContain("0.75 m × Brake cable · CAB · Lot A · Return on RC-301");
  expect(copy).not.toContain("Rear light · FF-R · Return");
});
