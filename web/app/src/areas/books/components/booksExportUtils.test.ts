import { afterEach, expect, it, vi } from "vitest";
import * as printer from "../../../lib/printDocument";
import { printLedgerTable } from "./booksExportUtils";

afterEach(() => vi.restoreAllMocks());

it("lets long receipt labels wrap on paper while keeping quantities and prices aligned", () => {
  const print = vi.spyOn(printer, "printDocument").mockReturnValue(true);
  const item = "Bamboo needles <4 mm> · Birch & Pine · Serial " + "7019".repeat(18);
  printLedgerTable({
    title: "Paid receipt", headers: ["Item", "Quantity", "Amount"],
    rows: [[item, "2 pairs", "$20.00"]], rightAlignCols: [1, 2],
  });
  const paper = new DOMParser().parseFromString(print.mock.calls[0][0], "text/html");
  const [label, quantity, price] = paper.querySelectorAll<HTMLTableCellElement>("tbody td");
  expect(label.textContent).toBe(item);
  expect(label.style.overflowWrap).toBe("anywhere");
  expect(label.style.whiteSpace).not.toBe("nowrap");
  for (const value of [quantity, price]) {
    expect(value.style.textAlign).toBe("right");
    expect(value.style.fontVariantNumeric).toBe("tabular-nums");
  }
});
