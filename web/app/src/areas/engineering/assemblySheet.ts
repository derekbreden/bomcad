import { cellAddress, headerRow, headings, tableCsv, type Table } from "../../lib/table/table";
import { decimal } from "../books/receiptAmounts";
import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, materialCost, materialQty, type PartStock } from "./buildPlan";
import { batchSize } from "./quoteStudy";

const parts = {
  part: "Part number", name: "Item name", qty: "Qty per unit", price: "Unit cost (USD)", stock: "Available", unit: "Unit",
};
const ordering = { minimum: "MOQ", multiple: "Order multiple" };
export const fields = { ...parts, onHand: "On hand", reserved: "Reserved", ...ordering };
type Column = keyof typeof fields;
export const columns = Object.keys(fields) as Column[];

const aliases: Record<Column, string[]> = {
  part: ["part", "partno", "partid", "sku", "itemno", "itemnumber", "itemcode", "component", "pn", "mpn", "code"],
  name: ["name", "partname", "description", "item", "partdescription", "itemdescription"],
  qty: ["qty", "quantity", "qtyper", "perunit", "quantityperunit", "qtyperassembly", "quantityperassembly", "qtyeach", "qtyperassy", "perassembly"],
  price: ["cost", "price", "unitprice", "unitpriceusd", "unitcost", "costperunit", "priceeach", "costeach"],
  stock: ["availablestock", "qtyavailable", "availableqty", "availablequantity", "usable"],
  onHand: ["qtyonhand", "quantityonhand", "stock", "instock", "onhandqty", "stockonhand"],
  reserved: ["allocated", "committed", "reservations", "reservedqty", "qtyreserved", "reservedstock", "reservedquantity"],
  minimum: ["minimumorder", "minimumorderqty", "minimumorderquantity", "minorder", "minorderqty", "minlotsize"],
  multiple: ["multiple", "ordermultipleqty", "packsize", "ordermultiplequantity", "roundingvalue"],
  unit: ["uom", "unitofmeasure", "units"],
};
const key = (value: string) => value.toLowerCase().replace(/[^a-z0-9]/g, "");
function field(heading: string) {
  const title = key(heading);
  return columns.find(c => title === key(fields[c]) || aliases[c].includes(title));
}

export function assemblySheet(table: Table) {
  const at = Math.max(0, headerRow(table, title => !!field(title)));
  const headers = headings(table, at);
  const rows = table.rows.slice(at + 1);
  const mapping: Partial<Record<Column, number>> = {};
  const detected = headers.map(field);
  for (const column of columns) {
    const index = detected.indexOf(column);
    if (index >= 0 && detected.lastIndexOf(column) === index) mapping[column] = index;
  }
  const buildColumn = headers.findIndex(title => key(title) === "buildquantity");
  const build = buildColumn < 0 ? "1" : rows[0]?.[buildColumn] ?? "";
  const ambiguous = columns.filter(c => detected.includes(c) && mapping[c] === undefined);
  return { headers, rows, numbers: table.numbers.slice(at + 1), mapping, build, buildColumn, ambiguous,
    formulaCells: table.formulaCells, confirmed: false };
}

export type AssemblySheet = ReturnType<typeof assemblySheet>;

function numeric(value: string, places: number) {
  const text = value.replace(/^\./, "0.");
  return decimal(text, places) === null ? undefined : Number(text);
}

const dollars = new Intl.NumberFormat("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2, useGrouping: false });
const amounts = ["qty", "price", "stock", "onHand", "reserved", "minimum", "multiple"] as const;

export function assemblyPlan(sheet: AssemblySheet) {
  const { headers, rows, numbers, mapping, build, buildColumn, formulaCells } = sheet;
  const required: Column[] = ["part", "qty", "price"];
  const missing = columns.filter(c => mapping[c] === undefined && (required.includes(c) || sheet.ambiguous.includes(c)));
  const assigned = Object.values(mapping).filter(i => i !== undefined);
  if (!rows.length || headers.length < 3) return { error: "Choose a sheet with column headings and at least one part, quantity per unit and unit cost." };
  if (missing.length) return { match: true, error: "Choose a column for " + missing.map(c => fields[c]).join(", ") + "." };
  if (new Set(assigned).size !== assigned.length) return { match: true, error: "Choose a different column for each field." };
  if (formulaCells && !sheet.confirmed) {
    const columns = [...assigned, buildColumn].filter(index => index >= 0);
    for (const [i, row] of rows.entries()) {
      for (const index of columns) {
        const address = cellAddress(index, numbers[i]);
        if (formulaCells.has(address)) return { formula: address, value: row[index] || "blank" };
      }
    }
  }
  const size = batchSize(build);
  if (!size) return { error: "Enter a whole batch size from 1 to 100,000." };

  const bom: BomRecord = { id: "", company: "", plant_id: "", parent_item_id: "", base_qty: "1", revision: "", lines: [] };
  const itemById = new Map<string, ItemRecord>();
  const stockByPart = new Map<string, PartStock>();
  for (const [i, row] of rows.entries()) {
    const cell = (c: Column) => row[mapping[c] ?? -1]?.trim() ?? "";
    const id = cell("part"), name = cell("name"), unit = cell("unit") || "ea";
    const where = "Row " + numbers[i] + (id ? " · " + id : "") + " — ";
    if (row.length > headers.length) return { error: where + "Check the extra cells." };
    if (!id) return { error: where + "Enter a part number." };
    const comma = amounts.find(c => cell(c).includes(","));
    if (comma) return { error: where + fields[comma] + " contains a comma. Use a decimal point and no thousands separators." };
    const qty = numeric(cell("qty"), 4);
    const price = numeric(cell("price").replace(/^\$\s*/, ""), 6);
    if (!qty || qty * size > 1e11) return { error: where + "Check the quantity per unit. Use a positive number with up to four decimals." };
    if (price === undefined) return { error: where + "Enter a unit cost in USD with up to six decimals." };
    const available = numeric(cell("stock"), 4);
    const onHand = numeric(cell("onHand"), 4);
    const reserved = mapping.reserved === undefined ? 0 : numeric(cell("reserved"), 4);
    const minimum = numeric(cell("minimum"), 4);
    const multiple = numeric(cell("multiple"), 4);
    for (const c of ["stock", "onHand", "reserved", "minimum", "multiple"] as const) {
      if (cell(c) && numeric(cell(c), 4) === undefined) return { error: where + "Check " + fields[c] + ". Use a nonnegative number." };
    }
    const prior = itemById.get(id);
    if (prior && (prior.base_unit !== unit || Number(prior.standard_unit_cost_6dp) !== price)) {
      return { error: where + "Use the same unit and cost wherever this part appears." };
    }
    const usable = available ?? (onHand !== undefined && reserved !== undefined ? Math.max(0, materialQty(onHand - reserved)) : undefined);
    if (usable !== undefined) {
      const stock = stockByPart.get(id);
      if (stock && stock.byPlant.get("")?.projected !== usable) {
        return { error: where + "Enter one available count for this part." };
      }
      stockByPart.set(id, { suggestedTransfers: new Map(), byPlant: new Map([
        ["", { onHand: available === undefined ? onHand! : usable, projected: usable, transferable: 0, details: [] }],
      ]) });
    }
    const settings = prior?.plant_mrp?.[""] ?? {};
    if ((minimum !== undefined && settings.min_lot_size && Number(settings.min_lot_size) !== minimum) ||
        (multiple !== undefined && settings.rounding_value && Number(settings.rounding_value) !== multiple)) {
      return { error: where + "Check the minimum and order multiple wherever this part appears." };
    }
    if (minimum !== undefined) settings.min_lot_size = String(minimum);
    if (multiple !== undefined) settings.rounding_value = String(multiple);
    itemById.set(id, { id, name: name || prior?.name || id, sku: id, company: "", kind: "purchased",
      base_unit: unit, standard_unit_cost_6dp: String(price), default_sell_price: "", plant_mrp: { "": settings } });
    bom.lines.push({ component_item_id: id, qty_per: String(qty), unit });
  }
  const plan = buildPlan(bom, size, { itemById, stockByPart, bomByParent: new Map(), date: "" });
  const materials = materialCost(plan.lines);
  let cents = 0;
  const lines = plan.lines.map(line => {
    const settings = itemById.get(line.id)?.plant_mrp?.[""];
    const buyCost = dollars.format(line.moqRoundedOrderQty * line.unitCost!);
    if (line.stock) cents += Number(buyCost.replace(".", ""));
    return { ...line, buyCost, minimum: settings?.min_lot_size, multiple: settings?.rounding_value };
  });
  if (materials === null || materials * 100 > Number.MAX_SAFE_INTEGER || !Number.isSafeInteger(cents)) {
    return { error: "Check the batch size and unit costs." };
  }
  const purchase = lines.every(line => line.stock) ? cents / 100 : null;
  return { result: { size, lines, materials, purchase } };
}

type Plan = NonNullable<ReturnType<typeof assemblyPlan>["result"]>;

export function buyList({ size, lines, materials, purchase }: Plan) {
  const check = "Check stock";
  const limits = lines.some(line => line.minimum || line.multiple);
  return tableCsv([
    [...Object.values(parts), "Required", "Buy", "Buy cost (USD)", "Build quantity", "Total materials (USD)", "Total to buy (USD)",
      ...(limits ? Object.values(ordering) : [])],
    ...lines.map((line, i) => [
      line.id, line.name, String(line.qtyPerAssembly), String(line.unitCost), line.stock ? String(line.usableQty) : "",
      line.unit, String(line.requiredQty), line.stock ? String(line.moqRoundedOrderQty) : check,
      line.stock ? line.buyCost : check, String(size),
      i ? "" : dollars.format(materials), i ? "" : purchase === null ? check : dollars.format(purchase),
      ...(limits ? [line.minimum ?? "", line.multiple ?? ""] : []),
    ]),
  ]);
}
