import { cellAddress, headerRow, headings, readTable, tableCsv, type Table } from "../../lib/table/table";
import { decimal } from "../books/receiptAmounts";
import type { BomRecord, ItemRecord } from "../../types/domain";
import { buildPlan, coveredAssemblies, materialCost, materialQty, type PartStock } from "./buildPlan";
import { batchSize } from "./quoteStudy";

export const starterKitName = "Guide wheel kit";

const starterKitCsv = [
  "Part number,Item name,Qty per unit,Unit,On hand,Reserved,Unit cost (USD)",
  'W-1420,"Guide wheel, urethane, 50 mm",1,ea,28,6,7.85',
  'BR-608,"Bearing, 608-2RS",2,ea,54,6,2.35',
  'SP-1412,"Inner race spacer, 12 mm",1,ea,19,0,0.92',
  'FW-08,"Flat washer, M8",2,ea,140,30,0.08',
  'SB-0830,"Shoulder screw, M6",1,ea,27,3,1.44',
  'LN-06,"Nylon insert locknut, M6",1,ea,20,4,0.19',
].join("\n");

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
  qty: ["qty", "quantity", "qtyper", "qtyeach"],
  price: ["priceeach", "costeach", "costperunit", "priceperunit"],
  stock: ["availablestock", "qtyavailable", "availableqty", "availablequantity", "usable"],
  onHand: ["qtyonhand", "quantityonhand", "stock", "instock", "onhandqty", "stockonhand"],
  reserved: ["reservations", "reservedstock"],
  minimum: ["minimumorder", "minimumorderqty", "minimumorderquantity", "minorder", "minorderqty", "minlotsize"],
  multiple: ["multiple", "ordermultipleqty", "packsize", "ordermultiplequantity", "roundingvalue"],
  unit: ["uom", "unitofmeasure", "units"],
};
const key = (value: string) => value.toLowerCase().replace(/[^a-z0-9]/g, "");
function field(heading: string) {
  const title = key(heading);
  if (/^(qty|quantity)?per(unit|assembly|assy|kit|set|piece|item|product)$/.test(title)) return "qty";
  if (/^(last|lastpurchase|standard|std|average|avg)?(unit)?(cost|price)(usd)?(ea|each)?$/.test(title)) return "price";
  if (/^(qty|quantity)?(allocated|committed|reserved)(qty|quantity)?$/.test(title) ||
      /^(?:(?:qty|quantity)\s+)?(?:allocated|committed|reserved)\s+(?:to|for)\s+\S/i.test(heading)) return "reserved";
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
    formulaCells: table.formulaCells, confirmed: false, protectReserved: true };
}

export type AssemblySheet = ReturnType<typeof assemblySheet>;

export function starterAssemblySheet(): AssemblySheet {
  return { ...assemblySheet(readTable(starterKitCsv)), build: "24" };
}

export function numericValue(value: string, places: number) {
  const text = value.trim().replace(/^\./, "0.");
  return decimal(text, places) === null ? undefined : Number(text);
}

const dollars = new Intl.NumberFormat("en-US", { minimumFractionDigits: 2, maximumFractionDigits: 2, useGrouping: false });
const amounts = ["qty", "price", "stock", "onHand", "reserved", "minimum", "multiple"] as const;

export function assemblyPlan(sheet: AssemblySheet) {
  const { headers, rows, numbers, mapping, build, buildColumn, formulaCells } = sheet;
  const protectReserved = sheet.protectReserved !== false;
  const hasPrice = mapping.price !== undefined;
  const hasStock = mapping.stock !== undefined || mapping.onHand !== undefined;
  const required: Column[] = ["part", "qty"];
  const missing = columns.filter(c => mapping[c] === undefined && (required.includes(c) || sheet.ambiguous.includes(c)));
  const assigned = Object.values(mapping).filter(i => i !== undefined);
  if (!rows.length || headers.length < 2) return { error: "Choose a sheet with column headings and at least one part and quantity per unit." };
  if (missing.length) return { match: true, error: "Choose a column for " + missing.map(c => fields[c]).join(", ") + "." };
  if (!hasPrice && !hasStock) return { match: true, error: "Choose a column for Unit cost (USD), Available, or On hand." };
  if (new Set(assigned).size !== assigned.length) return { match: true, error: "Choose a different column for each field." };
  if (formulaCells && !sheet.confirmed) {
    const used = [...assigned, buildColumn].filter(index => index >= 0);
    for (const [i, row] of rows.entries()) {
      for (const index of used) {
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
  const balances = new Map<string, { available?: number; onHand?: number; reserved?: number }>();
  const rowsByPart = new Map<string, number[]>();
  for (const [i, row] of rows.entries()) {
    const cell = (c: Column) => row[mapping[c] ?? -1]?.trim() ?? "";
    const id = cell("part"), name = cell("name"), unit = cell("unit") || "ea";
    const where = "Row " + numbers[i] + (id ? " · " + id : "") + " — ";
    if (row.length > headers.length) return { error: where + "Check the extra cells." };
    if (!id) return { error: where + "Enter a part number." };
    const comma = amounts.find(c => cell(c).includes(","));
    if (comma) return { error: where + fields[comma] + " contains a comma. Use a decimal point and no thousands separators." };
    const qty = numericValue(cell("qty"), 4);
    const price = hasPrice ? numericValue(cell("price").replace(/^\$\s*/, ""), 6) : undefined;
    if (!qty || qty * size > 1e11) return { error: where + "Check the quantity per unit. Use a positive number with up to four decimals." };
    if (hasPrice && price === undefined) return { error: where + "Enter a unit cost in USD with up to six decimals." };
    const available = numericValue(cell("stock"), 4);
    const onHand = numericValue(cell("onHand"), 4);
    const reserved = numericValue(cell("reserved"), 4);
    const minimum = numericValue(cell("minimum"), 4);
    const multiple = numericValue(cell("multiple"), 4);
    for (const c of ["stock", "onHand", "reserved", "minimum", "multiple"] as const) {
      if (cell(c) && numericValue(cell(c), 4) === undefined) return { error: where + "Check " + fields[c] + ". Use a nonnegative number." };
    }
    const prior = itemById.get(id);
    if (prior && (prior.base_unit !== unit || (hasPrice && Number(prior.standard_unit_cost_6dp) !== price))) {
      return { error: where + (hasPrice ? "Use the same unit and cost wherever this part appears." : "Use the same unit wherever this part appears.") };
    }
    const usable = available ?? (onHand !== undefined && (!protectReserved || reserved !== undefined || mapping.reserved === undefined)
      ? Math.max(0, materialQty(onHand - (protectReserved ? (reserved ?? 0) : 0))) : undefined);
    if (!balances.has(id) || usable !== undefined) balances.set(id, { available, onHand, reserved });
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
      base_unit: unit, standard_unit_cost_6dp: price !== undefined ? String(price) : "", default_sell_price: "", plant_mrp: { "": settings } });
    bom.lines.push({ component_item_id: id, qty_per: String(qty), unit });
    rowsByPart.set(id, [...(rowsByPart.get(id) ?? []), i]);
  }
  const plan = buildPlan(bom, size, { itemById, stockByPart, bomByParent: new Map(), date: "" });
  const materials = hasPrice ? materialCost(plan.lines) : null;
  let cents = 0;
  const lines = plan.lines.map(line => {
    const settings = itemById.get(line.id)?.plant_mrp?.[""];
    const buyCost = hasPrice && line.unitCost !== null ? dollars.format(line.moqRoundedOrderQty * line.unitCost) : null;
    if (line.stock && buyCost !== null) cents += Number(buyCost.replace(".", ""));
    const partRows = rowsByPart.get(line.id);
    const sourceRow = partRows?.length === 1 ? partRows[0] : undefined;
    return { ...line, ...balances.get(line.id), buyCost, sourceRow, minimum: settings?.min_lot_size, multiple: settings?.rounding_value };
  });
  if (hasPrice && (materials === null || materials * 100 > Number.MAX_SAFE_INTEGER || !Number.isSafeInteger(cents))) {
    return { error: "Check the batch size and unit costs." };
  }
  const allStockKnown = lines.every(line => line.stock);
  const purchase = hasPrice && allStockKnown ? cents / 100 : null;
  const shortCount = lines.filter(line => line.stock && line.moqRoundedOrderQty > 0).length;
  const unitsToBuy = allStockKnown ? materialQty(lines.reduce((sum, line) => sum + line.moqRoundedOrderQty, 0)) : null;
  const canBuild = allStockKnown ? Math.min(...lines.map(coveredAssemblies)) : null;
  const priority = (line: typeof lines[number]) => !line.stock ? 1 : line.shortageQty > 0 ? 0 : 2;
  lines.sort((a, b) => priority(a) - priority(b));
  return { result: { size, lines, materials, purchase, hasPrice, shortCount, unitsToBuy, canBuild, mapping, protectReserved } };
}

type Plan = NonNullable<ReturnType<typeof assemblyPlan>["result"]>;

export function buyList({ size, lines, materials, purchase, hasPrice, mapping }: Plan) {
  const check = "Check stock";
  const limits = lines.some(line => line.minimum || line.multiple);
  const inputs = (["onHand", "reserved"] as const).filter(c => mapping[c] !== undefined);
  const calculated = mapping.stock === undefined && mapping.onHand !== undefined;
  const stockHeading = calculated ? "Available (calculated)" : parts.stock;
  if (!hasPrice || materials === null) {
    return tableCsv([
      [parts.part, parts.name, parts.qty, stockHeading, parts.unit, "Required", "Buy", "Build quantity",
        ...inputs.map(c => fields[c]),
        ...(limits ? Object.values(ordering) : [])],
      ...lines.map(line => [
        line.id, line.name, String(line.qtyPerAssembly),
        String((calculated ? line.stock?.projected : line.available) ?? ""),
        line.unit, String(line.requiredQty), line.stock ? String(line.moqRoundedOrderQty) : check, String(size),
        ...inputs.map(c => String(line[c] ?? "")),
        ...(limits ? [line.minimum ?? "", line.multiple ?? ""] : []),
      ]),
    ]);
  }
  return tableCsv([
    [...Object.values({ ...parts, stock: stockHeading }),
      "Required", "Buy", "Buy cost (USD)", "Build quantity", "Total materials (USD)", "Total to buy (USD)",
      ...inputs.map(c => fields[c]),
      ...(limits ? Object.values(ordering) : [])],
    ...lines.map((line, i) => [
      line.id, line.name, String(line.qtyPerAssembly), String(line.unitCost),
      String((calculated ? line.stock?.projected : line.available) ?? ""),
      line.unit, String(line.requiredQty), line.stock ? String(line.moqRoundedOrderQty) : check,
      line.stock ? line.buyCost ?? check : check, String(size),
      i ? "" : dollars.format(materials), i ? "" : purchase === null ? check : dollars.format(purchase),
      ...inputs.map(c => String(line[c] ?? "")),
      ...(limits ? [line.minimum ?? "", line.multiple ?? ""] : []),
    ]),
  ]);
}
