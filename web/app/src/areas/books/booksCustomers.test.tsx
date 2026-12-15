import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive, type CapturedRequest } from "../../test/liveView";
import { ContactsBookPanel } from "./components/ContactsBookPanel";
import { ServiceCrmPanel } from "./components/ServiceCrmPanel";

function captureRequests(list: CapturedRequest[], answer: (path: string) => unknown = () => []) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const url = new URL(String(input), "http://localhost");
    const body = typeof init?.body === "string" && init.body ? JSON.parse(init.body) : undefined;
    list.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body });
    return jsonResp({ ok: true, data: answer(url.pathname) });
  });
}

describe("Books customers", () => {
  afterEach(() => {
    vi.restoreAllMocks();
  });

  it("sends payment terms only when a person enters them, and clears them when emptied", async () => {
    const requests: CapturedRequest[] = [];
    captureRequests(requests, (path) =>
      path.endsWith("/master/customers")
        ? {
            items: [
              {
                id: "CUST-GL",
                version: 3,
                archived: false,
                data: { id: "CUST-GL", code: "CUST-GL", name: "Great Lakes Harvest", payment_terms_days: 30 },
              },
            ],
            total: 1,
          }
        : {},
    );
    renderLive("cedar-ridge", "ag_farm", <ContactsBookPanel kind="customers" title="Customers" />);

    fireEvent.click(await screen.findByTestId("contacts-add-btn-customers"));
    expect(screen.getByLabelText(/Payment terms/i)).toHaveValue(null);
    fireEvent.change(screen.getByLabelText(/Customer Name/i), { target: { value: "Bayside Market" } });
    fireEvent.click(screen.getByTestId("contacts-save-btn-customers"));
    await waitFor(() => {
      expect(requests.some((r) => r.method === "POST" && r.path.endsWith("/master/customers"))).toBe(true);
    });
    const created = requests.find((r) => r.method === "POST" && r.path.endsWith("/master/customers"))!;
    expect(created.body).not.toHaveProperty("payment_terms_days");

    fireEvent.click(await screen.findByTestId("contacts-edit-customers-CUST-GL"));
    const terms = screen.getByLabelText(/Payment terms/i);
    expect(terms).toHaveValue(30);
    fireEvent.change(terms, { target: { value: "" } });
    fireEvent.click(screen.getByTestId("contacts-save-btn-customers"));
    await waitFor(() => {
      expect(requests.some((r) => r.method === "PUT" && r.path.endsWith("/master/customers/CUST-GL"))).toBe(true);
    });
    const updated = requests.find((r) => r.method === "PUT" && r.path.endsWith("/master/customers/CUST-GL"))!;
    expect(JSON.stringify(updated.body)).not.toContain("payment_terms_days");
  });

  it("bills a service customer at the property unless a billing address is given", async () => {
    const requests: CapturedRequest[] = [];
    captureRequests(requests);
    renderLive(
      "sparkline",
      "local_service",
      <ServiceCrmPanel customers={[]} routes={[]} visits={[]} />,
    );
    const upserts = () =>
      requests.filter((r) => r.path.endsWith("/books/op/books.service.customers.upsert"));

    fireEvent.click(await screen.findByTestId("add-service-customer-btn"));
    let drawer = screen.getByTestId("service-customer-drawer");
    fireEvent.change(within(drawer).getByLabelText(/Customer name/i), { target: { value: "Sarah Miller" } });
    fireEvent.change(within(drawer).getByLabelText(/Property street/i), { target: { value: "4410 W 119th St" } });
    fireEvent.change(within(drawer).getByLabelText(/^City$/i), { target: { value: "Leawood" } });
    fireEvent.change(within(drawer).getByLabelText(/^State$/i), { target: { value: "ks" } });
    fireEvent.change(within(drawer).getByLabelText(/^ZIP$/i), { target: { value: "66211" } });
    fireEvent.click(within(drawer).getByRole("button", { name: "Save customer" }));
    await waitFor(() => expect(upserts()).toHaveLength(1));
    expect(upserts()[0].body).toMatchObject({
      name: "Sarah Miller",
      billing_address: { street: "4410 W 119th St", city: "Leawood", state: "KS", postal_code: "66211", country_iso2: "US" },
    });

    fireEvent.click(screen.getByTestId("add-service-customer-btn"));
    drawer = screen.getByTestId("service-customer-drawer");
    expect(within(drawer).getByLabelText(/Customer name/i)).toHaveValue("");
    fireEvent.change(within(drawer).getByLabelText(/Customer name/i), { target: { value: "Oakridge HOA" } });
    fireEvent.change(within(drawer).getByLabelText(/Property street/i), { target: { value: "1 Oakridge Ct" } });
    fireEvent.click(within(drawer).getByTestId("crm-bill-to-property"));
    fireEvent.change(within(drawer).getByLabelText(/Billing street/i), { target: { value: "PO Box 88" } });
    fireEvent.click(within(drawer).getByRole("button", { name: "Save customer" }));
    await waitFor(() => expect(upserts()).toHaveLength(2));
    expect(upserts()[1].body).toMatchObject({ billing_address: { street: "PO Box 88" } });
  });
});
