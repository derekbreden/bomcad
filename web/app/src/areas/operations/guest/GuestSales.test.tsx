import { readFileSync } from "node:fs";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { customerWorkLink, isCustomerWorkLink, workLink } from "../../../kept/link";
import * as pdf from "../../../kept/pdf";
import { keptWorkOf } from "../../../kept/store";
import { newWork, workFile } from "../../../kept/work";
import { todayIsoDate } from "../../../lib/format";
import { GuestSales } from "./GuestSales";
import { ServiceCalls } from "./ServiceCalls";
import { customerLists, keepCustomers, keptCustomers } from "./customerList";
import {
  estimates, formatSalesAmount, guestLineAmount, invoices, newGuestSale, readSalesWork, reviewGuestSale,
} from "./guestSalesRecord";

vi.mock("./GuestSalesPdf", () => ({ customerCopyPdf: async () => new Blob(["estimate"]), customerCopiesPdf: async () => new Blob(["packet"]) }));

beforeEach(async () => {
  window.history.replaceState(null, "", "/quoting-software/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

function fill(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

async function writeEstimate(customer: string, job: string, hours: string) {
  fill("Customer", customer);
  fill("Job", job);
  fill("Your business name", "Blue Cable Electric");
  fill("Description 1", "Labor");
  fireEvent.change(screen.getByLabelText("Unit for line 1"), { target: { value: "hr" } });
  fill("Qty · hr", hours);
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "80" } });
}

it("comes back to the same estimate after the tab closes, lists the others and revises it into an invoice", async () => {
  const first = render(<GuestSales kind="estimate" />);
  expect(await screen.findByLabelText("Customer")).toHaveValue("");
  await writeEstimate("Morgan Ellis", "Garage outlet", "4");
  fireEvent.click(screen.getByRole("button", { name: "Add a line" }));
  fill("Description 2", "Cable and outlets");
  fireEvent.change(screen.getByTestId("quote-price-1"), { target: { value: "145" } });
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$465.00");
  await waitFor(async () => expect((await keptWorkOf(estimates))[0]?.revisions).toHaveLength(1));
  const estimate = (await keptWorkOf(estimates))[0];
  expect(readSalesWork(JSON.parse(workFile(estimate)))).toEqual(estimate);
  expect(window.location.hash).toBe("#open=" + estimate.id);
  first.unmount();

  window.history.replaceState(null, "", "/quoting-software/");
  const onOpenKind = vi.fn();
  render(<GuestSales kind="estimate" onOpenKind={onOpenKind} />);
  expect(await screen.findByRole("article", { name: "Customer estimate" })).toHaveTextContent("Morgan Ellis");
  fireEvent.click(screen.getByRole("button", { name: /New estimate/ }));
  expect(screen.getByLabelText("Your business name")).toHaveValue("Blue Cable Electric");
  await writeEstimate("Riley Park", "Porch light", "1");
  await waitFor(async () => expect(await keptWorkOf(estimates)).toHaveLength(2));
  fireEvent.click(screen.getByRole("button", { name: "Saved estimates" }));
  const list = await screen.findByRole("list");
  expect(within(list).getAllByRole("button").map(row => row.textContent)).toEqual([
    expect.stringContaining("Riley Park"), expect.stringContaining("Morgan Ellis"),
  ]);
  fill("Find by customer, job or address", "garage outlet");
  fireEvent.click(screen.getByRole("button", { name: /Morgan Ellis/ }));
  fireEvent.click(screen.getByRole("button", { name: "Revise estimate" }));
  fill("Qty · hr", "5");
  expect(screen.getByText("Change").nextElementSibling).toHaveTextContent("+$80.00");
  await waitFor(async () => expect((await keptWorkOf(estimates)).find(kept => kept.id === estimate.id)).toMatchObject({
    draft: { lines: [{ quantity: "5" }, { quantity: "1" }] },
    revisions: [{ fields: { lines: [{ quantity: "4" }, { quantity: "1" }] } }],
  }));
  fireEvent.click(screen.getByRole("button", { name: "Last customer copy" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$465.00");
  expect(screen.getByText("Open in your workspace")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Back to draft" }));
  expect(screen.getByLabelText("Qty · hr")).toHaveValue("5");
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$545.00");
  fireEvent.change(screen.getByLabelText("Revision"), { target: { value: "1" } });
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$465.00");
  fireEvent.change(screen.getByLabelText("Revision"), { target: { value: "2" } });
  fireEvent.click(screen.getByRole("button", { name: /Make invoice/ }));
  await waitFor(() => expect(onOpenKind).toHaveBeenCalledWith(expect.objectContaining({
    kind: "invoice", from: estimate.id, draft: expect.objectContaining({ job: "Garage outlet" }),
  }), true));
  expect(screen.getByLabelText("Customer")).toHaveValue("Morgan Ellis");
  expect(screen.getByLabelText("Description 2")).toHaveValue("Cable and outlets");
  expect(screen.getByLabelText("Payment due")).toHaveValue(todayIsoDate(30));
  fireEvent.click(screen.getByRole("button", { name: "Add a line" }));
  fill("Description 3", "Extra outlet by the freezer");
  expect(screen.queryByText("Change")).not.toBeInTheDocument();
  fireEvent.change(screen.getByTestId("quote-price-2"), { target: { value: "85" } });
  expect((await screen.findByText("Latest estimate")).nextElementSibling).toHaveTextContent("$545.00");
  expect(screen.getByText("Change").nextElementSibling).toHaveTextContent("+$85.00");
  fireEvent.click(screen.getByRole("button", { name: "Review invoice" }));
  const invoice = screen.getByRole("article", { name: "Customer invoice" });
  expect(within(invoice).getByText("Total due")).toBeVisible();
  expect(invoice).toHaveTextContent("$630.00");
  await waitFor(async () => expect((await keptWorkOf(invoices))[0]?.revisions).toHaveLength(1));
  const invoiceId = (await keptWorkOf(invoices))[0].id;
  fireEvent.click(await screen.findByRole("button", { name: "Back to estimate" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$545.00");
  fireEvent.click(await screen.findByRole("button", { name: "Open invoice · $630.00" }));
  expect(await screen.findByRole("article", { name: "Customer invoice" })).toHaveTextContent("$630.00");
  expect(await screen.findByRole("button", { name: "Back to estimate" })).toBeVisible();
  expect((await keptWorkOf(invoices)).map(sale => sale.id)).toEqual([invoiceId]);
});

it("shows a shared link the way its recipient reads it and keeps it to revise", async () => {
  const blank = newGuestSale("estimate");
  const first = reviewGuestSale({ ...blank, draft: { ...blank.draft, seller: "Ray's Electric", customer: "Dana Whitfield",
    job: "Garage subpanel", lines: [{ description: "Install 60 A subpanel", quantity: "1", unit: "ea", unitPrice: "1190" }] } });
  const record = reviewGuestSale({ ...first, draft: { ...first.draft, notes: "Permit included" } });
  const link = new URL(await workLink(estimates, record));
  window.history.replaceState(null, "", "/quoting-software/" + link.hash);
  render(<GuestSales kind="estimate" />);
  const copy = await screen.findByRole("article", { name: "Customer estimate" });
  expect(copy).toHaveTextContent("Ray's Electric");
  expect(copy).toHaveTextContent("Revision 2");
  await waitFor(() => expect(copy).toHaveTextContent("Scan to open this estimate"));
  await waitFor(() => expect(window.location.hash).toBe("#open=" + record.id));
  expect((await keptWorkOf(estimates))[0]).toEqual(record);
  fireEvent.click(screen.getByRole("button", { name: "Revise estimate" }));
  expect(screen.getByLabelText("Customer")).toHaveValue("Dana Whitfield");
});

it("opens a customer share link in a calm customer view without seller edit tools, while keeping the seller recovery link", async () => {
  const blank = newGuestSale("estimate");
  const record = reviewGuestSale({ ...blank, draft: { ...blank.draft, seller: "Ray's Electric", customer: "Dana Whitfield",
    job: "Garage subpanel", lines: [{ description: "Install 60 A subpanel", quantity: "1", unit: "ea", unitPrice: "1190" }] } });
  const link = await customerWorkLink(estimates, record);
  expect(isCustomerWorkLink(link)).toBe(true);
  const writeText = vi.fn<(text: string) => Promise<void>>(async () => undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });

  const onCustomerView = vi.fn();
  window.history.replaceState(null, "", "/quoting-software/" + new URL(link).hash);
  render(<GuestSales kind="estimate" onCustomerView={onCustomerView} />);
  const copy = await screen.findByRole("article", { name: "Customer estimate" });
  expect(copy).toHaveTextContent("Ray's Electric");
  expect(copy).toHaveTextContent("Garage subpanel");
  expect(copy).toHaveTextContent("$1,190.00");
  await waitFor(() => expect(screen.getByRole("button", { name: "Download PDF" })).toBeEnabled());
  expect(onCustomerView).toHaveBeenCalledWith(true, "Estimate from Ray's Electric");
  expect(screen.queryByRole("button", { name: /Revise estimate/i })).toBeNull();
  expect(screen.queryByRole("button", { name: /Make invoice/i })).toBeNull();
  expect(screen.queryByRole("button", { name: /Saved estimates/i })).toBeNull();
  expect(screen.queryByText("Open in your workspace")).toBeNull();
  expect(await keptWorkOf(estimates)).toHaveLength(0);

  fireEvent.click(screen.getByRole("button", { name: /Ask a question/i }));
  fireEvent.change(screen.getByLabelText(/Question for Ray's Electric/), { target: { value: "Does this include the permit?" } });
  fireEvent.click(screen.getByRole("button", { name: /Copy question/i }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith(expect.stringContaining("Does this include the permit?")));
  fireEvent.click(screen.getByRole("button", { name: "Close" }));

  fireEvent.click(screen.getByRole("button", { name: /Accept estimate/i }));
  fireEvent.change(screen.getByLabelText(/Note for Ray's Electric/), { target: { value: "Thursday morning works" } });
  fireEvent.click(screen.getByRole("button", { name: "Confirm acceptance" }));
  expect(screen.getByRole("status")).toHaveTextContent("Estimate accepted");
  expect(screen.getByRole("status")).toHaveTextContent("Dana Whitfield");
  expect(screen.getByRole("status")).toHaveTextContent("Thursday morning works");
  fireEvent.click(screen.getByRole("button", { name: /Copy reply for Ray's Electric/i }));
  await waitFor(() => expect(writeText).toHaveBeenLastCalledWith(expect.stringContaining("I accept Estimate")));

  fireEvent.click(screen.getByRole("button", { name: /Open seller copy/i }));
  expect(await screen.findByRole("button", { name: "Revise estimate" })).toBeVisible();
  expect(screen.getByRole("button", { name: /Make invoice/i })).toBeVisible();
  expect(onCustomerView).toHaveBeenLastCalledWith(false);

  const customerCopyBtn = await screen.findByRole("button", { name: /Copy customer link/i });
  await waitFor(() => expect(customerCopyBtn).toBeEnabled());
  fireEvent.click(customerCopyBtn);
  await waitFor(() => expect(isCustomerWorkLink(String(writeText.mock.calls.at(-1)?.[0] ?? ""))).toBe(true));

  const recoveryBtn = await screen.findByRole("button", { name: /Copy recovery link/i });
  fireEvent.click(recoveryBtn);
  await waitFor(() => {
    const copied = String(writeText.mock.calls.at(-1)?.[0] ?? "");
    expect(copied).toContain("#work=");
    expect(isCustomerWorkLink(copied)).toBe(false);
  });
});

it("opens an estimate from a chosen file and says so when a file holds none", async () => {
  const blank = newGuestSale("estimate");
  const record = reviewGuestSale({ ...blank, draft: { ...blank.draft, seller: "Ray's Electric", customer: "Sam Ortiz",
    job: "Kitchen circuits", lines: [{ description: "Two 20 A circuits", quantity: "2", unit: "ea", unitPrice: "310" }] } });
  render(<GuestSales kind="estimate" />);
  const open = await screen.findByLabelText("Open PDF");
  fireEvent.change(open, { target: { files: [new File(["not an estimate"], "notes.txt")] } });
  expect(await screen.findByRole("alert")).toHaveTextContent("Choose the PDF of an estimate or invoice made here.");
  fireEvent.change(open, { target: { files: [new File([workFile(record)], record.id + ".bomcad.json")] } });
  expect(await screen.findByRole("article", { name: "Customer estimate" })).toHaveTextContent("Sam Ortiz");
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
});

it("addresses the estimate to where the customer gets mail", async () => {
  render(<GuestSales kind="estimate" />);
  await screen.findByLabelText("Customer");
  await writeEstimate("John Smith", "Porch light", "2");
  fireEvent.click(screen.getByText("Customer address"));
  fill("Street", "48 Elm Avenue");
  fill("City", "Allston");
  fill("State", "MA");
  fill("ZIP", "2134");
  expect(screen.getByText("· 48 Elm Avenue, Allston, MA 02134")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  const copy = screen.getByRole("article", { name: "Customer estimate" });
  expect(copy).toHaveTextContent("Prepared for John Smith48 Elm AvenueAllston, MA 02134");
  expect(copy).not.toHaveTextContent("Valid through");
  await waitFor(async () => expect((await keptWorkOf(estimates))[0]?.revisions[0]?.fields.address)
    .toEqual({ street: "48 Elm Avenue", city: "Allston", state: "MA", postalCode: "2134" }));
});

it("keeps the chosen valid-through date on its revision when the next copy leaves it off", async () => {
  render(<GuestSales kind="estimate" />);
  await screen.findByLabelText("Customer");
  await writeEstimate("Pat Example", "Garage workshop", "6");
  fireEvent.click(screen.getByText("Dates, tax and notes"));
  fill("Issue date", "2027-01-08");
  const validity = screen.getByLabelText(/Valid through/);
  expect(validity).toHaveValue("");
  fireEvent.change(validity, { target: { value: "2027-01-07" } });
  fireEvent.click(screen.getByText("Dates, tax and notes"));
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  expect(validity).toBeVisible();
  expect(validity).toBeInvalid();
  fireEvent.change(validity, { target: { value: "2027-01-08" } });
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  const copy = () => screen.getByRole("article", { name: "Customer estimate" });
  expect(copy()).toHaveTextContent("Valid through Jan 8, 2027");
  fireEvent.click(screen.getByRole("button", { name: "Revise estimate" }));
  fireEvent.click(screen.getByText("Dates, tax and notes"));
  const revised = screen.getByLabelText(/Valid through/);
  expect(revised).toHaveValue("2027-01-08");
  fireEvent.change(revised, { target: { value: "" } });
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  expect(copy()).not.toHaveTextContent("Valid through");
  fill("Revision", "1");
  expect(copy()).toHaveTextContent("Valid through Jan 8, 2027");
  await waitFor(async () => expect((await keptWorkOf(estimates))[0]?.revisions).toHaveLength(2));
});

it("keeps each customer an estimate was written to and offers them by name for the next job", async () => {
  await keepCustomers([
    { name: "Maria Russo", address: { street: "210 Elm St", city: "Rye", state: "NY", postalCode: "10580" }, phone: "", email: "" },
  ]);
  render(<GuestSales kind="estimate" />);
  await screen.findByLabelText("Customer");
  await writeEstimate("Maria Russo", "Freezer circuit", "2");
  fireEvent.click(screen.getByText("Customer address"));
  fill("Street", "46 Spring St");
  fill("City", "Port Chester");
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  await waitFor(async () => expect(await keptCustomers()).toHaveLength(2));

  fireEvent.click(await screen.findByRole("button", { name: /Customers/ }));
  expect(await screen.findByRole("heading", { name: "Customers (2)" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: /210 Elm St/ }));
  expect(await screen.findByLabelText("Customer")).toHaveValue("Maria Russo");
  expect(screen.getByLabelText("Your business name")).toHaveValue("Blue Cable Electric");
  expect(screen.getByLabelText("Street")).toHaveValue("210 Elm St");

  fill("Customer", "mar");
  const choices = screen.getByRole("listbox");
  expect(within(choices).getAllByRole("option").map(option => option.textContent)).toEqual([
    "Maria Russo210 Elm St, Rye, NY 10580", "Maria Russo46 Spring St, Port Chester",
  ]);
  fireEvent.mouseDown(within(choices).getAllByRole("option")[1]);
  expect(screen.getByLabelText("Customer")).toHaveValue("Maria Russo");
  expect(screen.getByLabelText("Street")).toHaveValue("46 Spring St");
  expect(screen.queryByRole("listbox")).not.toBeInTheDocument();
  await waitFor(async () => expect((await keptWorkOf(estimates)).map(kept => kept.draft.address.street)).toContain("46 Spring St"));
});

it("opens a customer list someone sent as a link", async () => {
  const list = newWork(customerLists, { customers: [
    { id: "0A1B2C3D", name: "Dana Whitlock", address: { street: "41 Maple Ave", city: "Port Chester", state: "NY", postalCode: "10573" }, phone: "", email: "" },
  ] });
  window.history.replaceState(null, "", "/quoting-software/" + new URL(await workLink(customerLists, list)).hash);
  render(<GuestSales kind="estimate" />);
  expect(await screen.findByRole("heading", { name: /^Customers \(\d+\)$/ })).toBeVisible();
  expect(screen.getByRole("button", { name: /Dana Whitlock/ })).toHaveTextContent("41 Maple Ave, Port Chester, NY 10573");
  expect(screen.queryByRole("alert")).not.toBeInTheDocument();
  expect(window.location.hash).toBe("");
});

it("lets the reader choose by address in a batch PDF and keeps only that estimate", async () => {
  const job = (street: string, description: string) => {
    const record = newGuestSale("estimate");
    return reviewGuestSale({ ...record, draft: {
      ...record.draft, customer: "Maria Russo", address: { ...record.draft.address, street },
      job: description, seller: "Ray's Electric", lines: [{ description, quantity: "1", unit: "ea", unitPrice: "480" }],
    } });
  };
  const freezer = job("46 Spring St", "Freezer circuit");
  const reader = vi.spyOn(pdf, "readWorkPdf").mockResolvedValueOnce([job("210 Elm St", "Car charger"), freezer]);
  render(<GuestSales kind="estimate" />);
  fireEvent.change(await screen.findByLabelText("Open PDF"), { target: { files: [new File(["%PDF-"], "quotes.pdf")] } });
  expect(await screen.findByText("Choose one of 2 jobs in this PDF")).toBeVisible();
  reader.mockRestore();
  expect(await keptWorkOf(estimates)).toHaveLength(0);
  fill("Find by customer, job or address", "46 Spring");
  expect(screen.queryByText(/210 Elm/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: /Maria Russo.*46 Spring St/ }));
  expect(await screen.findByRole("button", { name: "Download PDF" })).toBeEnabled();
  expect(await keptWorkOf(estimates)).toEqual([freezer]);
});

it("makes an estimate for each customer in a spreadsheet and keeps them as customers", async () => {
  const quotes = render(<GuestSales kind="estimate" />);
  const workbook = new File([readFileSync("../../bars/ux/files/customers.xlsx")], "customers.xlsx");
  fireEvent.change(await screen.findByLabelText("From a spreadsheet"), { target: { files: [workbook] } });
  const rows = await screen.findByRole("table", { name: "Customers in customers.xlsx" });
  expect(within(rows).getAllByRole("row")).toHaveLength(25);
  expect(within(rows).getByText("92 Shore Rd, Old Greenwich, CT 06870")).toBeVisible();
  expect(within(rows).getByText("Add a job")).toBeVisible();

  fill("Your business name", "Blue Cable Electric");
  fill("Description 1", "Visit, inspection and written scope");
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "95" } });
  fireEvent.click(screen.getByRole("button", { name: "Make 24 estimates" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Row 19 · Add a job");
  fill("Job for row 19", "Outdoor outlet by the patio");
  fireEvent.click(screen.getByRole("button", { name: "Make 24 estimates" }));

  const made = await screen.findByRole("heading", { name: "24 estimates for the customers in customers.xlsx" });
  expect(made).toBeVisible();
  expect(made).toHaveFocus();
  for (const street of ["210 Elm St", "46 Spring St"]) {
    expect(screen.getByRole("button", { name: new RegExp("Maria Russo.*" + street) })).toBeVisible();
  }
  const kept = await keptWorkOf(estimates);
  expect(kept).toHaveLength(24);
  expect(kept.every(estimate => estimate.revisions[0].fields.dueDate === "")).toBe(true);
  expect(kept.every(estimate => estimate.revisions.length === 1 && estimate.draft.lines[0].unitPrice === "95")).toBe(true);
  expect(kept.filter(estimate => estimate.draft.customer === "Maria Russo").map(estimate => estimate.draft.address.street).sort())
    .toEqual(["210 Elm St", "46 Spring St"]);
  expect(kept.find(estimate => estimate.draft.customer === "Irene Papadakis")?.draft.job).toBe("Outdoor outlet by the patio");
  await waitFor(async () => expect(await keptCustomers()).toHaveLength(24));
  fireEvent.click(screen.getByRole("button", { name: /Print labels/ }));
  expect(await screen.findByText("24 labels · 1 sheet")).toBeVisible();
  quotes.unmount();
  render(<ServiceCalls />);
  fireEvent.click(await screen.findByRole("button", { name: "Any date" }));
  fill("Job", "EV charger");
  expect(screen.getByText("210 Elm St, Rye, NY 10580")).toBeVisible();
  expect(screen.getByText("Sep 14, 2026")).toBeVisible();
  expect(screen.getByRole("link", { name: "(914) 555-0103" })).toHaveAttribute("href", "tel:9145550103");
  expect(screen.queryByText("46 Spring St, Port Chester, NY 10573")).toBeNull();
  fill("Job", "Outdoor outlet by the patio");
  expect(screen.getByText("0 customers to call")).toBeVisible();
});

it("prices two jobs for the same name separately without a price column, then adds a shared visit", async () => {
  render(<GuestSales kind="estimate" />);
  const file = new File([readFileSync("../../bars/ux/files/customers.xlsx")], "customers.xlsx");
  fireEvent.change(await screen.findByLabelText("From a spreadsheet"), { target: { files: [file] } });
  expect(await screen.findByText("24 unpriced")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Clear selection" }));
  for (const row of [4, 14]) fireEvent.click(screen.getByLabelText(`Make an estimate for row ${row}`));
  fill("Your business name", "Blue Cable Electric");
  fill("Job price for row 4", "$1,250");
  fireEvent.click(screen.getByRole("button", { name: "Make 2 estimates" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Row 14 · Add a price");
  fill("Job price for row 14", "240");
  expect(screen.getByText("$240.00 to $1,250.00")).toBeVisible();
  fill("Description 1", "Service call");
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "95" } });
  expect(screen.getByText("$335.00 to $1,345.00")).toBeVisible();
  fireEvent.click(screen.getByText("Dates, tax and notes"));
  fill("Issue date", "2027-01-08");
  fill("Valid through (optional)", "2027-02-02");
  fireEvent.click(screen.getByRole("button", { name: "Make 2 estimates" }));
  expect(await screen.findByRole("button", { name: /Maria Russo.*210 Elm St/ })).toHaveTextContent("$1,345.00");
  const freezer = screen.getByRole("button", { name: /Maria Russo.*46 Spring St/ });
  expect(freezer).toHaveTextContent("$335.00");
  expect(await screen.findByRole("button", { name: "Download all 2 as PDF" })).toBeEnabled();
  fireEvent.click(freezer);
  expect(await screen.findByRole("button", { name: "Download PDF" })).toBeEnabled();
  expect(screen.queryByText(/210 Elm St/)).toBeNull();
  expect(screen.getByRole("article")).toHaveTextContent("Valid through Feb 2, 2027");
});

it("a new quote without visit dates leaves the customer's last service intact", async () => {
  const prior = await keepCustomers([{
    name: "Sam Lee", address: { street: "3 Brook St", city: "Rye", state: "", postalCode: "" },
    phone: "914-555-0142", email: "", visit: { job: "Generator", lastVisit: "2024-10-01" },
  }]);
  render(<GuestSales kind="estimate" />);
  const file = new File(["Customer,Street,City,Job,Price\nSam Lee,3 Brook St,Rye,Generator,100"], "quotes.csv");
  fireEvent.change(await screen.findByLabelText("From a spreadsheet"), { target: { files: [file] } });
  await screen.findByRole("table", { name: "Customers in quotes.csv" });
  fill("Your business name", "Blue Cable Electric");
  fireEvent.click(screen.getByRole("button", { name: "Make 1 estimate" }));
  await screen.findByRole("heading", { name: "1 estimate for the customers in quotes.csv" });
  fireEvent.click(await screen.findByRole("button", { name: /Customers/ }));
  expect(await screen.findByRole("link", { name: "Service call list" })).toHaveAttribute("href", "../service-calls/");
  expect(await keptCustomers()).toEqual(prior!.draft.customers);
});

it.each([true, false])("quotes the requested work and calls for the last service, requested column first = %s", async first => {
  const jobs = (request: string, service: string) => first ? [request, service] : [service, request];
  const file = new File([[
    ["Customer", "Phone", ...jobs("Work requested", "Last service performed"), "Last visit", "Price"],
    ["Ada", "914-555-0141", ...jobs("Generator installation", "Panel upgrade"), "2025-01-15", "200"],
    ["Bea", "914-555-0142", ...jobs("Panel upgrade", "Generator service"), "2025-01-15", "400"],
  ].map(row => row.join(",")).join("\n")], "work.csv");
  const calls = async () => {
    fireEvent.change(await screen.findByRole("searchbox", { name: "Job" }), { target: { value: "generator" } });
    fill("Last visit on or before", "2025-01-15");
    const table = screen.getByRole("table", { name: "Call list" });
    expect(table).toHaveTextContent("Bea");
    expect(table).not.toHaveTextContent("Ada");
    expect(table).toHaveTextContent("Generator service");
  };
  const direct = render(<ServiceCalls />);
  fireEvent.change(await screen.findByLabelText("Open spreadsheet"), { target: { files: [file] } });
  await calls();
  direct.unmount();
  const quotes = render(<GuestSales kind="estimate" />);
  fireEvent.change(await screen.findByLabelText("From a spreadsheet"), { target: { files: [file] } });
  await screen.findByRole("table", { name: "Customers in work.csv" });
  fill("Your business name", "Blue Cable Electric");
  fireEvent.click(screen.getByRole("button", { name: "Make 2 estimates" }));
  await screen.findByRole("heading", { name: "2 estimates for the customers in work.csv" });
  const work = await keptWorkOf(estimates);
  expect(work.find(entry => entry.draft.customer === "Ada")?.draft.job).toBe("Generator installation");
  expect(work.find(entry => entry.draft.customer === "Bea")?.draft.job).toBe("Panel upgrade");
  quotes.unmount();
  render(<ServiceCalls />);
  await calls();
});

it("keeps exact half-cent pricing", () => {
  const line = { description: "Cable", unit: "ft", unitPrice: "0.05", quantity: ".5" };
  expect(formatSalesAmount(guestLineAmount(line)!)).toBe("$0.02");
  expect(formatSalesAmount(guestLineAmount({ ...line, unitPrice: "0.07" })!)).toBe("$0.04");
});
