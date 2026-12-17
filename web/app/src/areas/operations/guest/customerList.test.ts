import { beforeEach, expect, it } from "vitest";
import { readWorkLink, workLink } from "../../../kept/link";
import { keepOpened, keptWorkOf } from "../../../kept/store";
import { newWork, workFile } from "../../../kept/work";
import { customerLists, keepCustomers, keptCustomers } from "./customerList";

const maria = (street: string, city: string, phone = "") =>
  ({ name: "Maria Russo", address: { street, city, state: "NY", postalCode: "10580" }, phone, email: "" });

beforeEach(async () => {
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

it("keeps two people with the same name as two customers and the same person once", async () => {
  await keepCustomers([maria("210 Elm St", "Rye"), maria("46 Spring St", "Port Chester")]);
  const list = await keepCustomers([maria(" 210 elm st ", "RYE", "(914) 555-0103")]);
  expect(list?.draft.customers.map(customer => [customer.address.street, customer.phone])).toEqual([
    ["210 Elm St", "(914) 555-0103"], ["46 Spring St", ""],
  ]);
  const [first, second] = list!.draft.customers;
  expect(first.id).not.toBe(second.id);
  expect(await keepCustomers([{ ...maria("", ""), name: "  " }])).toEqual(list);
});

it("travels in a link and a file, and gathers a list from another device into the device's own", async () => {
  await keepCustomers([maria("210 Elm St", "Rye")]);
  const visits = [{ job: "Generator", lastVisit: "2025-01-15" }, { job: "Annual service", lastVisit: "" }];
  const theirs = { ...newWork(customerLists, { customers: [{ ...maria("9 Lakeview Drive", "Denver"), id: "0A1B2C3D", name: "John Smith", visits }] }),
    updatedAt: "2099-01-01T00:00:00.000Z" };
  const arrived = await readWorkLink(await workLink(customerLists, theirs), [customerLists]);
  expect(arrived).toEqual(theirs);
  expect(JSON.parse(workFile(theirs))).toEqual(theirs);
  await keepOpened(arrived!, [customerLists]);
  expect((await keptCustomers()).map(customer => customer.name)).toEqual(["John Smith", "Maria Russo"]);
  const gathered = await keepCustomers([]);
  expect(gathered?.id).toBe(theirs.id);
  expect(gathered?.draft.customers.map(customer => customer.name)).toEqual(["John Smith", "Maria Russo"]);
  expect(gathered?.draft.customers[0].visits).toEqual(visits);
  expect(await keptWorkOf(customerLists)).toHaveLength(2);
});
