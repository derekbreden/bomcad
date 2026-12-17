import { readFileSync } from "node:fs";
import { fireEvent, render, screen, within } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { keptWorkOf } from "../../../kept/store";
import * as format from "../../../lib/format";
import { readTable } from "../../../lib/table/table";
import * as paper from "../../books/components/booksExportUtils";
import { estimates } from "./guestSalesRecord";
import { keptCustomers } from "./customerList";
import { ServiceCalls } from "./ServiceCalls";

beforeEach(async () => {
  vi.useFakeTimers({ toFake: ["Date"] });
  vi.setSystemTime(new Date(2026, 11, 17));
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

afterEach(() => {
  vi.useRealTimers();
  vi.restoreAllMocks();
});

async function open(file: File) {
  fireEvent.change(await screen.findByLabelText("Open spreadsheet"), { target: { files: [file] } });
}

it("finds nearby annual service calls in a sheet and takes only those customers along", async () => {
  const first = render(<ServiceCalls />);
  await open(new File([readFileSync("../../bars/ux/files/service-calls.csv")], "service-calls.csv"));
  fireEvent.change(await screen.findByRole("searchbox", { name: "Job" }), { target: { value: "generator" } });
  fireEvent.change(screen.getByRole("combobox", { name: "Town" }), { target: { value: "Rye, NY" } });
  expect(screen.getByLabelText("Last visit on or before")).toHaveValue("2025-12-17");
  const calls = within(screen.getByRole("table", { name: "Call list" }));
  expect(calls.getAllByRole("link").map(link => link.getAttribute("href"))).toEqual([
    "tel:9145550101", "tel:9145550105", "tel:9145550103",
  ]);
  expect(calls.getByText("42 Birch St, Rye, NY 10580")).toBeVisible();
  fireEvent.click(screen.getByText(/Check dates or phone numbers/));
  expect(within(screen.getByRole("table", { name: "Customers to check" })).getByText("Jules Scott")).toBeVisible();
  const print = vi.spyOn(paper, "printLedgerTable").mockReturnValue(true);
  fireEvent.click(screen.getByRole("button", { name: "Print" }));
  expect(print.mock.calls[0][0].rows.map(row => row[0])).toEqual(["Avery Lin", "Imani Clark", "Toni Mills"]);
  const download = vi.spyOn(format, "triggerBlobDownload").mockImplementation(() => {});
  fireEvent.click(screen.getByRole("button", { name: "Download CSV" }));
  const [blob, name] = download.mock.calls[0];
  const contents = await new Promise<string>(resolve => {
    const reader = new FileReader();
    reader.onload = () => resolve(String(reader.result));
    reader.readAsText(blob);
  });
  const [headings, ...rows] = readTable(contents).rows;
  expect(rows.map(row => row[headings.indexOf("Phone")])).toEqual(["914-555-0101", "914-555-0105", "914-555-0103"]);
  expect(rows.map(row => row[headings.indexOf("Last visit")])).toEqual(["2025-10-12", "2025-11-11", "2025-12-02"]);
  fireEvent.click(screen.getByRole("button", { name: "Keep 8 customers on this device" }));
  expect(await screen.findByText("8 customers on this device")).toBeVisible();
  expect(await keptCustomers()).toHaveLength(8);
  expect(await keptWorkOf(estimates)).toHaveLength(0);
  first.unmount();
  render(<ServiceCalls />);
  fireEvent.click(await screen.findByRole("button", { name: "Any date" }));
  expect(screen.getAllByText("Avery Lin")).toHaveLength(2);
  expect(screen.getByText("44 Beach Ave, Old Greenwich, CT 06870")).toBeVisible();
  await open(new File([blob], name));
  const reopened = await screen.findByRole("combobox", { name: "Town" });
  expect(reopened).toHaveTextContent("Rye, NY");
  expect(screen.getByText("42 Birch St, Rye, NY 10580")).toBeVisible();
  expect(screen.getByText("3 customers to call")).toBeVisible();
});

it("looks back to the latest matching visit, including the cutoff day, even when other jobs came later", async () => {
  render(<ServiceCalls />);
  await open(new File([[
    "Customer,Street,Town,Phone,Service,Last service date",
    "Ali,42 Lane,Rye,914-555-0101,Generator,3/1/26",
    "Ali,42 Lane,Rye,914-555-0102,Generator service,11/30/2025",
    "Bea,3 Lane,Rye,914-555-0103,Panel,2026-10-01",
    "BEA,3 LANE,RYE,914-555-0103,Generator,12/17/2025",
    "Cal,18 Lane,Rye Brook,914-555-0104,Generator,2025-01-01",
    "Dana,33 Lane,Rye,914-555-0107 / 914-555-0110,Generator,2025-10-01",
    "Don,4 Lane,Rye,914-555-0105,Generator,2/29/25",
    "Elsa,7 Lane,Rye,,Generator,2023-02-10",
  ].join("\n")], "jobs.csv"));
  fireEvent.change(await screen.findByRole("searchbox"), { target: { value: "Generator" } });
  fireEvent.change(screen.getByRole("combobox", { name: "Town" }), { target: { value: "Rye" } });
  expect(screen.getByText("1 customer to call")).toBeVisible();
  const table = screen.getByRole("table", { name: "Call list" });
  expect(table).toHaveTextContent("Bea");
  expect(table).toHaveTextContent("Dec 17, 2025");
  fireEvent.click(screen.getByText(/Check dates or phone numbers/));
  expect(screen.getByText("No phone")).toBeVisible();
  expect(screen.getByText(/914-555-0107/)).toBeVisible();
  expect(screen.queryByRole("link", { name: /914-555-0107/ })).toBeNull();
  expect(screen.getByText(/2\/29\/25/)).toBeVisible();
  fireEvent.change(screen.getByLabelText("Last visit on or before"), { target: { value: "2026-03-01" } });
  expect(within(table).getByText("914-555-0101")).toBeVisible();
  expect(within(table).queryByText("914-555-0102")).toBeNull();
});
