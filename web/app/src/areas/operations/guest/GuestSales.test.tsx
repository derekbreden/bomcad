import { fireEvent, render, screen, within } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { GuestSales } from "./GuestSales";
import { formatSalesAmount, guestLineAmount, guestSalesFile, parseGuestSalesFile } from "./guestSalesRecord";
import { openRecentGuestSale, savedGuestSales } from "./guestSalesStore";

vi.mock("./GuestSalesPdf", () => ({ customerCopyPdf: () => new Promise(() => {}) }));

beforeEach(() => {
  localStorage.clear();
  sessionStorage.clear();
  window.history.replaceState(null, "", "/");
});

function fill(label: string | RegExp, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

it("finds a guest estimate after closing the tab and revises the same job into an invoice", () => {
  const initial = render(<GuestSales kind="estimate" />);
  expect(screen.getByLabelText("Customer")).toHaveValue("");
  fill("Customer", "Morgan Ellis");
  fill("Job", "Garage outlet");
  fill("Your business name", "Blue Cable Electric");
  fill("Description 1", "Labor");
  fill("Unit for line 1", "hr");
  fill("Qty · hr", "4");
  fireEvent.change(screen.getByTestId("quote-price-0"), { target: { value: "80" } });
  fireEvent.click(screen.getByRole("button", { name: "Add a line" }));
  expect(screen.getByRole("status")).toHaveTextContent("Subtotal$320.00");
  fill("Description 2", "Cable and outlets");
  fireEvent.change(screen.getByTestId("quote-price-1"), { target: { value: "145" } });
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  const estimate = screen.getByRole("article", { name: "Customer estimate" });
  expect(estimate).toHaveTextContent("Blue Cable Electric");
  expect(estimate).toHaveTextContent("$465.00");
  const saved = savedGuestSales("estimate")[0];
  expect(parseGuestSalesFile(guestSalesFile(saved))).toEqual(saved);
  initial.unmount();

  sessionStorage.clear();
  const onOpenKind = vi.fn();
  render(<GuestSales kind="estimate" onOpenKind={onOpenKind} />);
  fireEvent.click(screen.getByRole("button", { name: "Saved estimates" }));
  fill("Find by customer or job", "garage outlet");
  fireEvent.click(screen.getByRole("button", { name: /Morgan Ellis/ }));
  fireEvent.click(screen.getByRole("button", { name: "Revise estimate" }));
  fill("Qty · hr", "5");
  expect(savedGuestSales("estimate")[0]).toMatchObject({
    draft: { lines: [{ quantity: "5" }, { quantity: "1" }] },
    revisions: [{ fields: { lines: [{ quantity: "4" }, { quantity: "1" }] } }],
  });
  fireEvent.click(screen.getByRole("button", { name: "Last customer copy" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$465.00");
  expect(screen.queryByText("Save to a workspace")).not.toBeInTheDocument();
  expect(screen.getByRole("button", { name: "Download editable copy" })).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Back to draft" }));
  expect(screen.getByLabelText("Qty · hr")).toHaveValue("5");
  fireEvent.click(screen.getByRole("button", { name: "Review estimate" }));
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$545.00");
  expect(screen.getByText("Save to a workspace")).toBeVisible();
  fill("Revision", "1");
  expect(screen.getByRole("article", { name: "Customer estimate" })).toHaveTextContent("$465.00");
  fill("Revision", "2");
  fireEvent.click(screen.getByRole("button", { name: "Make invoice" }));
  expect(onOpenKind).toHaveBeenCalledWith(expect.objectContaining({
    kind: "invoice", sourceEstimate: saved.id, draft: expect.objectContaining({ job: "Garage outlet" }),
  }), true);
  expect(screen.getByLabelText("Customer")).toHaveValue("Morgan Ellis");
  expect(screen.getByLabelText("Description 2")).toHaveValue("Cable and outlets");
  fireEvent.click(screen.getByRole("button", { name: "Review invoice" }));
  const invoice = screen.getByRole("article", { name: "Customer invoice" });
  expect(within(invoice).getByText("Total due")).toBeVisible();
  expect(invoice).toHaveTextContent("$545.00");
  expect(savedGuestSales("invoice")[0].sourceEstimate).toBe(saved.id);
  const invoiceId = savedGuestSales("invoice")[0].id;
  fireEvent.click(screen.getByRole("button", { name: "Back to estimate" }));
  fireEvent.click(screen.getByRole("button", { name: "Make invoice" }));
  expect(savedGuestSales("invoice").map(sale => sale.id)).toEqual([invoiceId]);
  window.history.replaceState(null, "", "/invoice-maker/#open=" + invoiceId);
  sessionStorage.clear();
  expect(openRecentGuestSale("invoice").id).toBe(invoiceId);
});

it("keeps exact half-cent pricing and rejects an invalid editable file", () => {
  const line = { description: "Cable", unit: "ft", unitPrice: "0.05", quantity: ".5" };
  expect(formatSalesAmount(guestLineAmount(line)!)).toBe("$0.02");
  expect(formatSalesAmount(guestLineAmount({ ...line, unitPrice: "0.07" })!)).toBe("$0.04");
  expect(() => parseGuestSalesFile('{"format":"bomcad-sales","record":{"revisions":[]}}')).toThrow("editable estimate or invoice");
});
