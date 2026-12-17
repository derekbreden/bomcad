import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { newWork } from "../../kept/work";
import { peekNavHint } from "../../lib/navHints";
import { FrameContext } from "../../receive/frame";
import { customerLists, type KeptCustomer } from "../operations/guest/customerList";
import { contactIdForName, newContactId } from "./components/ContactsBookPanel";
import { CustomerListReceiver } from "./CustomerListReceiver";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({
    activeTenant: "shop", activeTenantObj: { companies: ["WEST"] }, liveAuthenticated: true, isLiveServerConnected: true, navigate,
  }),
}));

const person = (id: string, name: string, street: string, city: string, state: string, postalCode: string): KeptCustomer =>
  ({ id, name, address: { street, city, state, postalCode }, phone: "", email: "" });

it("gives two people with the same name two customer ids, whole names kept apart", () => {
  const first = newContactId("customers", "John Smith", []);
  expect(first).toBe(contactIdForName("customers", "John Smith"));
  expect(newContactId("customers", "John Smith", [first])).toBe(first + "-2");
  expect(contactIdForName("customers", "Johnathan Smithers")).not.toBe(contactIdForName("customers", "Johnathan Smith"));
});

it("matches the customers Books already keeps by name and address and adds everyone else", async () => {
  const list = newWork(customerLists, { customers: [
    person("0000000A", "John Smith", "48 Elm Avenue", "Allston", "MA", "02134"),
    person("0000000B", "John Smith", "9 Lakeview Drive", "Denver", "CO", "80202"),
    person("0000000C", "Maria Alvarez", "12 Oak Street", "Springfield", "IL", "62704"),
  ] });
  const created: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    if (options?.method === "POST") created.push(JSON.parse(String(options.body)));
    const data = path.endsWith("/master/customers") && options?.method !== "POST" ? { items: [{
      id: "CUST-JOHN-SMITH", version: 1, archived: false,
      data: { id: "CUST-JOHN-SMITH", name: "John Smith", billing_address: { street: "48 Elm Avenue", city: "Allston", state: "MA", postal_code: "2134" } },
    }] } : { id: "x", version: 1, data: {} };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a customer list", subtitle: "Marigold", close: vi.fn(), chooser: null }}>
      <CustomerListReceiver work={list} files={[]} tenant="shop" company={{ code: "WEST", name: "Marigold", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  expect(await screen.findByText("1 already in Marigold · 2 new")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Add 2 customers" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());
  expect(created).toEqual([
    expect.objectContaining({ id: "CUST-JOHN-SMITH-2", name: "John Smith", company: "WEST",
      billing_address: expect.objectContaining({ street: "9 Lakeview Drive", city: "Denver", postal_code: "80202" }) }),
    expect.objectContaining({ id: "CUST-MARIA-ALVAREZ", name: "Maria Alvarez" }),
  ]);
  expect(peekNavHint("bomcad.books.moneyInTab")).toBe("customers");
  expect(navigate).toHaveBeenCalledWith("books.money-in");
});
