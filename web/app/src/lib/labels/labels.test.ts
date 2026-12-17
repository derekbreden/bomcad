import { describe, expect, it } from "vitest";
import { addressLines, labelPages, labelSheets, lineHeight, textWidth } from "./labels";

const thirty = labelSheets.find(sheet => sheet.id === "5160")!;
const address = (name: string, street = "12 Oak Street") => addressLines({ name, street, city: "Springfield", state: "IL", postalCode: "62704" });

describe("the lines on a mailing label", () => {
  it("restores the zeros a spreadsheet took from a ZIP code", () => {
    expect(addressLines({ name: "John Smith", street: "48 Elm Avenue", city: "Allston", state: "MA", postalCode: "2134" }))
      .toEqual(["John Smith", "48 Elm Avenue", "Allston, MA 02134"]);
    expect(addressLines({ name: "Mike Russo", street: "88 Federal St", city: "Boston", state: "MA", postalCode: "21101234" })[2])
      .toBe("Boston, MA 02110-1234");
  });

  it("keeps a street's second line and another country's postcode as written", () => {
    expect(addressLines({ name: "Henry Walsh", street: "3 Old Mill Road\nUnit 2", city: "Concord", state: "NH", postalCode: "03301" }))
      .toEqual(["Henry Walsh", "3 Old Mill Road", "Unit 2", "Concord, NH 03301"]);
    expect(addressLines({ name: "Anna Keller", street: "Bahnhofstrasse 1", city: "Zürich", postalCode: "8001", country: "Switzerland" }))
      .toEqual(["Anna Keller", "Bahnhofstrasse 1", "Zürich, 8001", "Switzerland"]);
  });

  it("has nothing to print without a street and a city", () => {
    expect(addressLines({ name: "Cargill Grain Elevator", city: "York", state: "NE" })).toEqual([]);
    expect(addressLines({ name: "Walk-in", street: "", city: "" })).toEqual([]);
  });
});

describe("laying labels on a sheet", () => {
  it("fills each row left to right, then the next row down, on Avery 5160 geometry", () => {
    const [page] = labelPages(Array.from({ length: 4 }, (_, i) => address(`Customer ${i + 1}`)), thirty, 0);
    expect(page.map(({ x }) => x - 9)).toEqual([13.5, 211.5, 409.5, 13.5]);
    expect(page[3].y - page[0].y).toBe(72);
  });

  it("starts at the first unused label and carries the rest onto the next sheet", () => {
    const pages = labelPages(Array.from({ length: 24 }, (_, i) => address(`Customer ${i + 1}`)), thirty, 7);
    expect(pages.map(page => page.length)).toEqual([23, 1]);
    expect(pages[0][0].x - 9).toBe(211.5);
    expect(pages[1][0].lines[0]).toBe("Customer 24");
    expect(pages[1][0].x - 9).toBe(13.5);
  });

  it("sets each label in the largest type that keeps every line inside the label", () => {
    const long = addressLines({
      name: "Kim & Jo Abernathy-Castellanos", street: "12345 North Westminster Boulevard Apt 1207",
      city: "Rancho Cucamonga", state: "CA", postalCode: "91730",
    });
    const tall = ["A", "B", "C", "D", "E", "F", "G"];
    const [page] = labelPages([address("Maria Alvarez"), long, tall], thirty, 0);
    expect(page.map(label => label.size)).toEqual([10, 8, 8]);
    for (const { lines, x, y, width, size } of page) {
      const column = Math.round((x - 9 - 13.5) / 198), row = Math.round((y - 36) / 72);
      expect(Math.max(...lines.map(textWidth)) * size).toBeLessThanOrEqual(width);
      expect(y + lines.length * lineHeight * size).toBeLessThanOrEqual(36 + row * 72 + 72);
      expect(x + width).toBeLessThanOrEqual(13.5 + column * 198 + 189);
    }
    expect(labelPages([address("Maria Alvarez")], labelSheets.find(sheet => sheet.id === "5163")!, 0)[0][0].size).toBe(12);
  });

  it("measures text in Liberation Sans, an accented letter as wide as its plain one", () => {
    expect(textWidth("Maria")).toBe(2.5);
    expect(textWidth("Nguyễn")).toBe(textWidth("Nguyen"));
  });
});
