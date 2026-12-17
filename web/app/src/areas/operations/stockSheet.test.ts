import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { readTable, readTableFile } from "../../lib/table/table";
import { readSheet as readStock, reviewSheet, sheetError, template } from "./stockSheet";

const readSheet = (text: string) => readStock(readTable(text));

const review = (text: string, currency = "USD") => reviewSheet(readSheet(text), new Set(["old"]), currency, "A");
const paste = "SKU\tDescription\tOn hand\tCost\tShelf\tRetail\n";

describe("Opening inventory", () => {
  it("keeps leading zeroes, quoted descriptions and a different selling price", () => {
    const sheet = review('\uFEFF' + template + '0012,"Rear light, 2""",4,$13.50,Wall,each,24\r\nTUBE,Tube,2,4.25,Front,ea,11.50');
    expect(sheet.total).toBe("62.50");
    expect(sheet.entries[0].item).toMatchObject({ name: 'Rear light, 2"', part_id: "0012", sell_price: "24.00", unit: "ea" });
    expect(sheet.errors).toHaveLength(0);
  });

  it("respects grouped numbers, embedded newlines and the location for blanks", () => {
    const sheet = review(paste + 'X\t"Twenty\nbolts"\t1,000\t.015\t\t');
    expect(sheet.entries[0].item).toMatchObject({ storage_location: "A", name: "Twenty\nbolts", qty: "1000" });
    expect(sheet.total).toBe("15.00");
  });

  it("rounds the extended value of every line to even, including non-dollar ledgers", () => {
    expect(review(paste + "A\tClip\t1\t1.005\nB\tCover\t1\t1.015").total).toBe("2.02");
    expect(review(template + "C,Ribbon,0.5,13,Wall,m", "JPY").total).toBe("6");
    expect(review(template + "D,Ribbon,0.5,.013,Wall,m", "KWD").total).toBe("0.006");
  });

  it("recognizes fabric by the yard and flags a fractional count before posting", () => {
    const sheet = review(template + "B,Indigo,3.75,6,Rack,Yards,14\nC,Buttons,1.25,3,Shelf,pack,4\nD,Print,0.5,2,Shelf,yds,9");
    expect(sheet.entries[0].item).toMatchObject({ qty: "3.75", unit: "yd", sell_price: "14.00" });
    expect(sheet.entries[2].item.unit).toBe("yd");
    expect(sheet.errors.map(e => e.number)).toEqual([3]);
    expect(sheet.errors[0].issue).toContain("whole quantity");
    expect(sheet.total).toBe("23.50");
  });

  it("resolves unfamiliar headings only with a unique mapping", () => {
    const sheet = readSheet("Company code;Title;Qty;Unit cost\n4837;Horn;1;15");
    const check = () => reviewSheet(sheet, new Set(), "USD", "A");
    expect(check().problem).toContain("Part number");
    sheet.mapping.part_id = 0;
    sheet.mapping.name = 0;
    expect(check().problem).toContain("different column");
    sheet.mapping.name = 1;
    expect(check().problem).toBe("");
    expect(check().total).toBe("15.00");
  });

  it("shows every conflict with catalog and earlier rows before posting", () => {
    const sheet = review(paste + "OLD\tHub\t1\t2\nA\tHub\t1\t2\na\tHub\t2\t3");
    expect(sheet.errors.map(e => [e.number, e.issue])).toEqual([[2, "Already in the catalog"], [4, "Repeats row 3"]]);
  });

  it("keeps spreadsheet row numbers through blank rows and quoted line breaks", () => {
    const sheet = readSheet('\nSKU,Description,Qty,Cost,Sell for\nA,"Line\nbreak",3,2,5\n\nA,Box,1,2,6');
    const result = reviewSheet(sheet, new Set(), "USD", "A");
    expect(result.entries[0].item.sell_price).toBe("5.00");
    expect(result.errors[0]).toMatchObject({ number: 5, issue: "Repeats row 3" });
    expect(sheetError("Row 2 (A) · This item also appears in row 1.", sheet))
      .toBe("Row 5 (A) · This item also appears in row 3.");
    expect(() => readSheet(paste + '\nA\t"Box')).toThrow("Check the quotation marks in row 3.");
  });

  it.each(["", "-7", "3.4.00", "2e6", "2,50", "=3+1", ".0000001", "$"])("rejects an unclear cost %s", (bad) => {
    expect(review(paste + "Q\tBell\t3\t" + bad + "\tDesk").errors[0].issue).toContain("unit cost");
  });

  it("does not discard broken rows", () => {
    expect(() => readSheet(paste + 'Q\t"Bell\t5\t4')).toThrow("Check the quotation marks in row 2.");
    expect(() => readSheet(paste + 'Q\t"Bell"x\t5\t4')).toThrow("Check the quotation marks in row 2.");
    expect(review(paste + "Q\tBell\t1\t3\tA\t12\ttoo many").errors[0].issue).toContain("More cells");
    expect(review(paste + "Q\tBell\t0\t3").errors[0].issue).toContain("positive");
  });

  it("reads a stock sheet kept in Excel, under its title, with part numbers held in a 0000 format", async () => {
    const bytes = new Uint8Array(readFileSync("src/lib/table/fixtures/opening-stock.xlsx"));
    const sheet = readStock(await readTableFile({ name: "Stock.xlsx", arrayBuffer: async () => bytes.buffer }));
    const result = reviewSheet(sheet, new Set(), "USD", "A");
    expect(result.entries.map(({ item, number }) => [number, item.part_id, item.unit_cost, item.sell_price])).toEqual([
      [3, "0012", "13.5", "24.00"], [4, "AV-26", "4.25", "11.50"],
    ]);
    expect(result.total).toBe("62.50");
  });
});
