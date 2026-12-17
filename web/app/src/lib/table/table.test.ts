import { readFileSync } from "node:fs";
import { describe, expect, it } from "vitest";
import { headerRow, headings, readTable, readTableFile, tableText, type Table } from "./table";

const bytesFile = (name: string, bytes: Uint8Array) => ({ name, arrayBuffer: async () => bytes.slice().buffer });
const fixture = (name: string) => bytesFile(name, new Uint8Array(readFileSync("src/lib/table/fixtures/" + name)));
const known = (...names: string[]) => (heading: string) => names.includes(heading.toLowerCase());
const customerHeadings = known("customer", "street", "city", "state", "zip", "job", "visit", "price");

describe("reading cells typed or pasted as text", () => {
  it("reads CSV quoting, keeps each row's number through blank rows and ends a row at its last filled cell", () => {
    const table = readTable('\uFEFFSKU,Description,Qty\r\n\r\n0012,"Rear light, 2""",4,,\r\nA,"Line\nbreak",3');
    expect(table.rows).toEqual([["SKU", "Description", "Qty"], ["0012", 'Rear light, 2"', "4"], ["A", "Line\nbreak", "3"]]);
    expect(table.numbers).toEqual([1, 3, 4]);
  });

  it("reads cells pasted from a spreadsheet as tab-separated, even under a title with a comma", () => {
    expect(readTable("Customers, spring\n\nName\tCity\nRuth Feld\tProvidence, RI").rows)
      .toEqual([["Customers, spring"], ["Name", "City"], ["Ruth Feld", "Providence, RI"]]);
  });

  it("reads semicolon CSV saved by a European Excel", () => {
    expect(readTable("Company code;Title;Qty\n4837;Horn;1,5").rows).toEqual([["Company code", "Title", "Qty"], ["4837", "Horn", "1,5"]]);
  });

  it.each([
    ['Name,Qty\nBell,3\n"Box,4', 3],
    ['Name\tQty\n"Bell"x\t5', 2],
  ])("names the row of a broken quotation mark in %j", (text, row) => {
    expect(() => readTable(text)).toThrow(`Check the quotation marks in row ${row}.`);
  });

  it("refuses binary content", () => {
    expect(() => readTable("PK\0\0")).toThrow("Choose an Excel (.xlsx) or CSV file.");
  });

  it("writes text that reads back as the same table on the same row numbers", () => {
    const table: Table = { rows: [["Title"], ["Name", "Note"], ["Ann", 'Says "hi",\tthen\nleaves']], numbers: [1, 3, 4] };
    expect(readTable(tableText(table))).toEqual(table);
    const names: Table = { rows: [["Smith, John"], ["Lee; Ann"]], numbers: [1, 2] };
    expect(readTable(tableText(names))).toEqual(names);
  });
});

describe("finding the headings", () => {
  it("skips a title and takes the lower of two stacked heading rows, filling blanks from above", async () => {
    const table = await readTableFile(fixture("customers-from-numbers.csv"));
    const at = headerRow(table, customerHeadings);
    expect(table.numbers[at]).toBe(4);
    expect(headings(table, at)).toEqual(["Customer", "Street", "City", "State", "ZIP", "Job", "Visit", "Price"]);
  });

  it("answers -1 when no row names a known column", () => {
    expect(headerRow(readTable("VA-10\t25"), known("qty"))).toBe(-1);
  });
});

describe("opening a chosen file", () => {
  it("reads an Excel workbook as the person sees it", async () => {
    const table = await readTableFile(fixture("customers.xlsx"));
    expect(table).toMatchObject({ sheet: "Customers", sheets: ["Customers", "Notes"] });
    const at = headerRow(table, customerHeadings);
    expect(table.numbers[at]).toBe(4);
    expect(headings(table, at)).toEqual(["Customer", "Street", "City", "State", "ZIP", "Job", "Visit", "Price"]);
    const rows = table.rows.slice(at + 1);
    expect(rows).toHaveLength(24);
    expect(rows[1]).toEqual(["John Smith", "48 Elm Avenue", "Allston", "MA", "02134", "Gutter cleaning", "2027-03-16", "145"]);
    expect(rows[5].slice(0, 5)).toEqual(["John Smith", "9 Lakeview Drive", "Denver", "CO", "80202"]);
    expect(rows[4][0]).toBe("Dana & Lee Whitfield");
    expect(rows[6][0]).toBe("Nguyễn Văn An");
    expect(rows[7]).toEqual(["Bob Johnson", "77 Cedar Ct", "Hartford", "CT", "06103", "", "2027-03-19"]);
    expect(rows[8][7]).toBe("412.5");
    expect(rows[11][1]).toBe("3 Old Mill Road\nUnit 2");
    expect(rows[22][4]).toBe("02110-1234");
    expect(table.numbers.slice(at + 13, at + 15)).toEqual([17, 19]);
  });

  it("reads the same customers from the workbook Numbers exports, past its summary sheet", async () => {
    const excel = await readTableFile(fixture("customers.xlsx"));
    const numbers = await readTableFile(fixture("customers-from-numbers.xlsx"));
    expect(numbers).toMatchObject({ sheet: "Customers", sheets: ["Export Summary", "Customers", "Old list", "Notes"] });
    expect(numbers.rows).toEqual(excel.rows);
    expect(numbers.numbers).toEqual(excel.numbers);
  });

  it("reads a sheet chosen by name and names one that is missing", async () => {
    expect((await readTableFile(fixture("customers.xlsx"), "Notes")).rows).toEqual([["Gate codes are in the office binder."]]);
    await expect(readTableFile(fixture("customers.xlsx"), "Old list")).rejects.toThrow("no sheet named “Old list”");
  });

  it.each(["kinds.xlsx", "kinds-1904.xlsx"])("reads every kind of cell in %s", async (name) => {
    const { rows } = await readTableFile(fixture(name));
    expect(Object.fromEntries(rows.slice(1))).toEqual({
      "Date": "2027-03-15", "Percent": "8.25%", "Money": "-1250.5", "Boolean": "TRUE", "Error": "#DIV/0!",
      "Formula text": "Formula text!", "Inline": "written inline", "Tiny": "0.0000001", "Float noise": "0.3",
      "Date and time": "2027-03-15 18:00", "Date hiding its time": "2027-03-15",
    });
  });

  it("identifies Excel formulas by worksheet address even when the saved result is zero or missing", async () => {
    const workbook = zipOf({
      "xl/workbook.xml": '<workbook xmlns:r="urn:rel"><sheets><sheet name="Parts" r:id="sheet1"/></sheets></workbook>',
      "xl/_rels/workbook.xml.rels": '<Relationships><Relationship Id="sheet1" Type="worksheet" Target="worksheets/sheet1.xml"/></Relationships>',
      "xl/worksheets/sheet1.xml": `<worksheet><sheetData>
        <row r="3"><c r="A3"><v>24</v></c><c><f>A3/2</f><v>0</v></c><c><v>0</v></c></row>
        <row r="7"><c r="Z7"><v>10</v></c><c><f>Z7/2</f><v>5</v></c><c><f>Z7*2</f></c></row>
      </sheetData></worksheet>`,
    });
    const table = await readTableFile(bytesFile("Parts.xlsx", workbook));
    expect(table.numbers).toEqual([3, 7]);
    expect(table.rows[0]).toEqual(["24", "0", "0"]);
    expect(table.rows[1].slice(25)).toEqual(["10", "5"]);
    expect(table.formulaCells).toEqual(new Set(["B3", "AA7", "AB7"]));
  });

  it("reads the prefixed, unpositioned cells SAP-style exporters write", async () => {
    expect((await readTableFile(fixture("exporter.xlsx"))).rows).toEqual([
      ["Material", "Description", "Qty", "Changed on"],
      ["00054012", "Spring seat", "2", "2027-03-16"],
      ["00088005", "Shim & washer", "1.5", "2027-03-17"],
    ]);
  });

  it("reads Excel's plain CSV in the Windows encoding and its Unicode text in UTF-16", async () => {
    const windows = Uint8Array.from([...new TextEncoder().encode("Name,City\nCaf"), 0xe9, ...new TextEncoder().encode(" Lun,Montr"), 0xe9, 0x61, 0x6c]);
    expect((await readTableFile(bytesFile("cafes.csv", windows))).rows[1]).toEqual(["Café Lun", "Montréal"]);
    const text = "Name\tZIP\r\nJohn Smith\t02134\r\n";
    const utf16 = new Uint8Array(2 + text.length * 2);
    utf16.set([0xff, 0xfe]);
    [...text].forEach((c, i) => utf16.set([c.charCodeAt(0), 0], 2 + i * 2));
    expect((await readTableFile(bytesFile("customers.txt", utf16))).rows).toEqual([["Name", "ZIP"], ["John Smith", "02134"]]);
  });

  it.each([
    ["old.xls", [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1], "Excel 97–2004 workbook (.xls)"],
    ["locked.xlsx", [0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1], "has a password"],
  ])("says what to do with %s", async (name, bytes, message) => {
    await expect(readTableFile(bytesFile(name, Uint8Array.from(bytes)))).rejects.toThrow(message);
  });

  it("says how to export a Numbers file and refuses a damaged workbook", async () => {
    const numbers = zipOf({ "Index/Document.iwa": "", "Metadata/Properties.plist": "" });
    await expect(readTableFile(bytesFile("Customers.numbers", numbers))).rejects.toThrow("File › Export To › Excel");
    const xlsx = new Uint8Array(readFileSync("src/lib/table/fixtures/customers.xlsx"));
    await expect(readTableFile(bytesFile("cut.xlsx", xlsx.slice(0, 3000)))).rejects.toThrow("Couldn’t read this workbook");
  });
});

/** A ZIP of stored (uncompressed) files, enough to stand for another app's package. */
function zipOf(files: Record<string, string>) {
  const encoder = new TextEncoder();
  const local: number[] = [], central: number[] = [];
  const u16 = (n: number) => [n & 0xff, n >> 8 & 0xff];
  const u32 = (n: number) => [...u16(n & 0xffff), ...u16(n >>> 16)];
  for (const [name, text] of Object.entries(files)) {
    const path = [...encoder.encode(name)], data = [...encoder.encode(text)];
    const offset = local.length;
    local.push(...u32(0x04034b50), ...u16(20), ...u16(0), ...u16(0), ...u32(0), ...u32(0), ...u32(data.length), ...u32(data.length),
      ...u16(path.length), ...u16(0), ...path, ...data);
    central.push(...u32(0x02014b50), ...u16(20), ...u16(20), ...u16(0), ...u16(0), ...u32(0), ...u32(0), ...u32(data.length),
      ...u32(data.length), ...u16(path.length), ...u16(0), ...u16(0), ...u16(0), ...u16(0), ...u32(0), ...u32(offset), ...path);
  }
  const count = Object.keys(files).length;
  return Uint8Array.from([...local, ...central, ...u32(0x06054b50), ...u16(0), ...u16(0), ...u16(count), ...u16(count),
    ...u32(central.length), ...u32(local.length), ...u16(0)]);
}
