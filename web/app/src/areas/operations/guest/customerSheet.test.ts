import { readFileSync } from "node:fs";
import { expect, it } from "vitest";
import { readTable, readTableFile } from "../../../lib/table/table";
import { customerSheet, sheetCustomer } from "./customerSheet";

const workbook = async (path: string) => {
  const bytes = new Uint8Array(readFileSync(path));
  return readTableFile({ name: path, arrayBuffer: async () => bytes.buffer });
};

it("understands the customers.xlsx a reader brings, traps included", async () => {
  const sheet = customerSheet(await workbook("../../bars/ux/files/customers.xlsx"));
  expect(sheet.mapping).toEqual({ name: 0, street: 1, city: 2, state: 3, zip: 4, phone: 5, job: 6, lastVisit: 7 });
  const customers = sheet.rows.map((_, index) => sheetCustomer(sheet, index));
  expect(customers).toHaveLength(24);
  expect(customers.find(customer => customer.name === "Grace Lindqvist")).toMatchObject({
    number: 6, address: { street: "92 Shore Rd", city: "Old Greenwich", state: "CT", postalCode: "06870" }, problem: "",
  });
  expect(customers.filter(customer => customer.name === "Maria Russo").map(customer => [customer.number, customer.address.street]))
    .toEqual([[4, "210 Elm St"], [14, "46 Spring St"]]);
  expect(customers.filter(customer => customer.problem).map(customer => [customer.number, customer.name, customer.problem]))
    .toEqual([[19, "Irene Papadakis", "Add a job"]]);
  const index = customers.findIndex(customer => customer.number === 19);
  expect(sheetCustomer(sheet, index, "Outdoor outlet by the patio")).toMatchObject({ job: "Outdoor outlet by the patio", problem: "" });
});

it("reads a sheet under its title and two rows of merged headings, with a price for each row", async () => {
  const sheet = customerSheet(await workbook("src/lib/table/fixtures/customers.xlsx"));
  expect(sheet.mapping).toMatchObject({ name: 0, street: 1, city: 2, state: 3, zip: 4, job: 5, price: 7 });
  const customers = sheet.rows.map((_, index) => sheetCustomer(sheet, index));
  expect(customers[1]).toMatchObject({ number: 6, name: "John Smith", address: { postalCode: "02134" }, price: "145" });
  expect(customers[8]).toMatchObject({ name: "Grace Kim", price: "412.5" });
  expect(customers.find(customer => customer.name === "Bob Johnson")?.problem).toBe("Add a job");
});

it("reads an address written in one cell and a name split in two", () => {
  const sheet = customerSheet(readTable([
    "First name\tLast name\tAddress\tWork requested\tQuote\tLast visit",
    "Priya\tNatarajan\t1200 W Main St, Apt 3B, Hoboken, NJ 7030\tMulch beds\t$1,250.00\t03/15/2025",
    "Tom\tBecker\tRR 2 Box 14\tSpring cleanup\tcall me",
  ].join("\n")));
  expect(sheetCustomer(sheet, 0)).toMatchObject({
    name: "Priya Natarajan", job: "Mulch beds", price: "1250.00", problem: "",
    visit: { job: "", lastVisit: "2025-03-15" },
    address: { street: "1200 W Main St, Apt 3B", city: "Hoboken", state: "NJ", postalCode: "07030" },
  });
  expect(sheetCustomer(sheet, 1)).toMatchObject({ address: { street: "RR 2 Box 14", city: "" }, problem: "Check the price" });
});
