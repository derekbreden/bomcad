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
      <ServiceCrmPanel customers={[]} />,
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

  it("books actual visits at the selected site and opens the calendar at the returned day and crew", async () => {
    const requests: CapturedRequest[] = [];
    const account = {
      customer_id: "ACCT", name: "Dover Shops", properties: [
        { property_id: "A", label: "Front plaza" }, { property_id: "B", label: "West patio" },
      ],
    };
    const visit = { visit_id: "V01", customer_id: "ACCT", property_id: "B", visit_date: "2027-03-15", crew_id: "Maya" };
    captureRequests(requests, path => {
      if (path.endsWith("service.customers.list")) return [account];
      if (path.endsWith("service.visits.schedule")) return visit;
      return [];
    });
    renderLive("sparkline", "local_service", <ServiceCrmPanel customers={[account]} />);
    fireEvent.click(within(await screen.findByRole("row", { name: /West patio/ })).getByRole("button", { name: "Schedule" }));
    const drawer = within(await screen.findByTestId("schedule-visit"));
    expect(await drawer.findByLabelText("Service location")).toHaveValue("B");
    expect(drawer.getByLabelText("Repeat")).toHaveValue("weekly");
    const fill = (name: RegExp, value: string) => fireEvent.change(drawer.getByLabelText(name), { target: { value } });
    fill(/Job name/, "Wash windows");
    fill(/Agreed price/, "88.50");
    fill(/Visit date/, visit.visit_date);
    fill(/Start time/, "08:30");
    fill(/Assigned to/, "Maya");
    fill(/Total visits/, "3");
    fireEvent.click(drawer.getByLabelText("Taxable service"));
    fireEvent.click(drawer.getByRole("button", { name: "Schedule 3 visits" }));
    await waitFor(() => expect(screen.queryByTestId("schedule-visit")).toBeNull());
    const saved = requests.filter(r => r.path.endsWith("service.visits.schedule"));
    expect(saved).toHaveLength(1);
    expect(saved[0].body).toMatchObject({
      source: "job", customer_id: "ACCT", property_id: "B", name: "Wash windows", taxable: false,
      price: "88.50", visit_date: visit.visit_date, start_time: "08:30:00", crew_id: "Maya",
      repeat: { cadence: "weekly", count: 3 },
    });
    expect(requests.some(r => r.path.endsWith("routes.upsert"))).toBe(false);
    expect(sessionStorage.getItem("bomcad.work.calendarDate")).toBe(visit.visit_date);
    expect(sessionStorage.getItem("bomcad.work.calendarCrew")).toBe("Maya");
    sessionStorage.removeItem("bomcad.work.calendarDate");
    sessionStorage.removeItem("bomcad.work.calendarCrew");
  });

  it("shows booked stops to a viewer without exposing the booking form", async () => {
    const customer = { name: "Dover Shops", customer_id: "ACCT", properties: [{ label: "West patio", property_id: "B" }] };
    const visits = ["2027-03-15", "2027-03-22"].map(visit_date => ({
      visit: { status: "scheduled", customer_id: "ACCT", property_id: "B", visit_date, crew_id: "Maya" },
    }));
    captureRequests([], path => path.endsWith("service.jobs.list") ? visits : []);
    renderLive("sparkline", "local_service", <ServiceCrmPanel customers={[customer]} />, {
      capabilities: { can_write_sales: false, can_post_invoice: false, can_post_journal: false },
    });
    const patio = within(await screen.findByRole("row", { name: /West patio/ }));
    expect(await patio.findByText("Mar 15, 2027 · Maya")).toBeVisible();
    expect(patio.getByText("2 visits")).toBeVisible();
    expect(screen.getByRole("button", { name: "Crew calendar" })).toBeEnabled();
    expect(screen.queryByRole("button", { name: /^Schedule/ })).toBeNull();
  });
});
