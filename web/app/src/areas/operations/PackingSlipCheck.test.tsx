import { readFileSync } from "node:fs";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import { saveFile } from "../../kept/save";
import { readTable, readTableFile } from "../../lib/table/table";
import { PackingSlipCheck } from "./PackingSlipCheck";
import { checkSheet, deliveryOutput, deliverySheet } from "./deliverySheet";

vi.mock("../../kept/save", () => ({ saveFile: vi.fn(async () => true) }));

function select(file: File) {
  fireEvent.change(screen.getByLabelText("Open CSV or Excel on this device"), { target: { files: [file] } });
}

it("checks the box by size, copies the shelf column and reopens a checked CSV for a recount", async () => {
  const writeText = vi.fn(async () => undefined);
  Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
  const view = render(<PackingSlipCheck />);
  select(new File([readFileSync("../../bars/ux/files/tube-counts.csv")], "tube-counts.csv"));
  expect(await screen.findByRole("status")).toHaveTextContent("T26S · 2 short");
  expect(screen.getByText("26 x 1.75 Schrader tube").closest("tr")?.lastElementChild).toHaveTextContent("11");
  fireEvent.click(screen.getByRole("button", { name: "Copy shelf counts" }));
  await waitFor(() => expect(writeText).toHaveBeenCalledWith("11\n15\n12"));
  fireEvent.click(screen.getByRole("button", { name: "Download checked CSV" }));
  const [blob, name] = vi.mocked(saveFile).mock.calls[0];
  expect(name).toBe("tube-counts - checked.csv");
  const file = new File([blob], name);
  expect((await readTableFile(file)).rows).toEqual([
    ["Item", "SKU", "On hand before", "On slip", "In box", "Short", "Extra", "On shelf now"],
    ["26 x 1.75 Schrader tube", "T26S", "1", "12", "10", "2", "0", "11"],
    ["700 x 28 Presta tube", "T700P", "3", "12", "12", "0", "0", "15"],
    ["26 x 2.0 tire", "R26", "0", "12", "12", "0", "0", "12"],
  ]);
  view.unmount();
  render(<PackingSlipCheck />);
  select(file);
  const received = await screen.findByLabelText("In box for T26S");
  fireEvent.change(received, { target: { value: "" } });
  expect(screen.getByText(/In box needs a whole count/)).toBeVisible();
  expect(screen.getByRole("button", { name: "Download checked CSV" })).toBeDisabled();
  expect(screen.getByRole("button", { name: "Copy shelf counts" })).toBeDisabled();
  fireEvent.change(received, { target: { value: "12" } });
  expect(screen.getByText("3 SKUs match the slip")).toBeVisible();
  expect(screen.getByText("13")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Download checked CSV" }));
  const [edited, filename] = vi.mocked(saveFile).mock.calls[1];
  const revision = new File([edited], filename);
  expect((await readTableFile(revision)).rows[1]).toEqual(["26 x 1.75 Schrader tube", "T26S", "1", "12", "12", "0", "0", "13"]);
});

it("keeps Excel SKU formatting and asks for the delivery counts when the stock workbook lacks them", async () => {
  render(<PackingSlipCheck />);
  select(new File([readFileSync("src/lib/table/fixtures/opening-stock.xlsx")], "Stock.xlsx"));
  expect(await screen.findByRole("alert")).toHaveTextContent("On slip, In box");
  expect(screen.queryByText("Download checked CSV")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Edit rows" }));
  const rows = screen.getByLabelText<HTMLTextAreaElement>("Rows with column headings");
  expect(rows.value).toContain("0012\tAmber rear light");
  fireEvent.change(rows, { target: { value: rows.value.replace("Qty", "On hand").split("\n")
    .map((line, index) => line && line + (index ? "\t6\t6" : "\tOn slip\tIn box")).join("\n") } });
  fireEvent.click(screen.getByRole("button", { name: "Check delivery" }));
  expect(screen.getByRole("status")).toHaveTextContent("2 SKUs match the slip");
  expect(screen.getByLabelText("In box for 0012")).toHaveValue("6");
  expect(screen.getByText("10")).toBeVisible();
});

it("asks which count to use when two headings could mean received", () => {
  render(<PackingSlipCheck />);
  fireEvent.click(screen.getByText("Paste from a sheet"));
  fireEvent.change(screen.getByLabelText("Rows with column headings"), {
    target: { value: "SKU\tOn hand\tExpected\tReceived\tCounted\n0012\t3\t4\t4\t0" },
  });
  fireEvent.click(screen.getByRole("button", { name: "Check delivery" }));
  expect(screen.getByRole("alert")).toHaveTextContent("Choose a column for In box");
  const match = screen.getByRole("combobox", { name: /^In box/ });
  fireEvent.change(match, { target: { value: "2" } });
  expect(screen.getByRole("alert")).toHaveTextContent("different column");
  fireEvent.change(match, { target: { value: "4" } });
  expect(screen.getByRole("status")).toHaveTextContent("0012 · 4 short");
  expect(screen.getByText("3")).toBeVisible();
});

it("keeps separate shortages and extras, row order and quoted text without writing spreadsheet formulas", () => {
  const sheet = deliverySheet(readTable('SKU,Description,On hand,On slip,In box,Notes\n0012,"Rear light, red",0,2,3,=1+2\n\n@Name,"Front\nlight",1,2,1,+test'));
  const output = deliveryOutput(sheet)!;
  expect(output.shelf).toBe("3\n\n2");
  expect(readTable(output.csv).rows.slice(1)).toEqual([
    ["0012", "Rear light, red", "0", "2", "3", "'=1+2", "0", "1", "3"],
    ["'@Name", "Front\nlight", "1", "2", "1", "'+test", "1", "0", "2"],
  ]);
});

it("holds both lines for a repeated SKU and names the original rows", () => {
  const sheet = deliverySheet(readTable("Delivery\nSKU,On hand,On slip,In box\nA,1,12,10\n\na,1,12,11\n,1,12,12"));
  expect(checkSheet(sheet).errors.map(row => [row.number, row.result])).toEqual([[3, undefined], [5, undefined], [6, undefined]]);
  expect(deliveryOutput(sheet)).toBeUndefined();
});

it.each(["", "-1", "4.5", "2e1", '"2,5"', "1x", "=2+2", "9007199254740991", "5,6"])("withholds shelf counts for unclear quantities %s", value => {
  const sheet = deliverySheet(readTable("SKU,On hand,On slip,In box\nA,1,12," + value));
  expect(checkSheet(sheet).entries[0].result).toBeUndefined();
  expect(deliveryOutput(sheet)).toBeUndefined();
});
