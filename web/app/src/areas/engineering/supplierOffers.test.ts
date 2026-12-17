import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import type { ItemRecord } from "../../types/domain";
import { readTable, readTableFile } from "../../lib/table/table";
import { priceBid, readSupplierReply as readReply, supplierHeaders, supplierCell, validDay, type RequestedPart } from "./supplierOffers";

const readSupplierReply = (text: string, parts: RequestedPart[], currency: string) => readReply(readTable(text), parts, currency);

const lines = [
  { item: { id: "0012", name: "Control, brass", base_unit: "ea" } as ItemRecord, order: 2 },
  { item: { id: "+W", name: "Cable", base_unit: "m" } as ItemRecord, order: 1.25 },
];
const headings = supplierHeaders("USD").join(",");
const sample = [headings, "'+W,Cable,1.25,m,0.004250,2028-02-29", '0012,"Control, brass",2.0,ea,1.00,2028-02-18'].join("\r\n");

describe("matching a supplier reply to the parts a shop needs", () => {
  it("keeps leading zeroes, quoted descriptions and the six-place unit price when rows move", () => {
    expect(supplierCell("+W")).toBe("'+W");
    const prices = readSupplierReply("\uFEFF" + sample, lines, "USD");
    expect(prices).toEqual([{price: "1.00", date: "2028-02-18"}, {price: "0.004250", date: "2028-02-29"}]);
    expect(priceBid(lines, prices, "USD")).toEqual({total: "2.01", last: "2028-02-29"});
    expect(priceBid(lines, prices, "JPY")?.total).toBe("2");
    expect(priceBid(lines, prices, "KWD")?.total).toBe("2.005");
  });
  it("accepts a reordered response with spreadsheet columns", () => {
    const text = ["Part\tDelivery date\tDelivered unit price USD\tQuantity\tUnit\tDescription",
      "0012\t2028-03-11\t27.60\t2\tea\tControl", "'+W\t2028-03-10\t2.40\t1.25\tm\tCable"].join("\n");
    expect(priceBid(lines, readSupplierReply(text, lines, "USD"), "USD")).toEqual({total: "58.20", last: "2028-03-11"});
  });
  it.each([
    ["Unit,", "Part,"], ["USD", "CAD"], ["0012,", "12,"], ["0012,", "'+W,"],
    ["1.25,", "1.5,"], ["1.25,", "-1.25,"], [",m,", ",km,"], ["2028-02-29", "2027-02-29"],
    ["1.00,", "0,"], ["1.00,", "-1,"], ["1.00,", "=1+3,"], ["1.00,", ","], ["1.00,", "2.0000001,"],
  ])("refuses a changed or invalid value %s → %s", (from, to) => {
    expect(() => readSupplierReply(sample.replace(from, to), lines, "USD")).toThrow();
  });
  it("excludes incomplete, stale and malformed replies", () => {
    expect(() => readSupplierReply(sample.split("\r\n").slice(0,2).join("\n"), lines, "USD")).toThrow(/0012/);
    expect(() => readSupplierReply(sample, [{...lines[0], order: 4}, lines[1]], "USD")).toThrow(/4 ea/);
    expect(priceBid(lines, [{price: "1", date: "2027-01-02"}], "USD")).toBeUndefined();
    expect(validDay("2026-02-29")).toBe(false);
    expect(validDay("99/0/11")).toBe(false);
  });
  it("reads the reply a supplier filled in and saved from Excel, dates and all", async () => {
    const bytes = new Uint8Array(readFileSync("src/lib/table/fixtures/supplier-reply.xlsx"));
    const reply = await readTableFile({ name: "Parts-to-quote.xlsx", arrayBuffer: async () => bytes.buffer });
    expect(readReply(reply, lines, "USD")).toEqual([{ price: "1", date: "2028-02-18" }, { price: "0.00425", date: "2028-02-29" }]);
  });
});
