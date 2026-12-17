import { cellAddress, notATable, type Table } from "./table";
import { damagedWorkbook, unzip } from "./zip";

/**
 * Reads one worksheet of an Excel workbook (.xlsx) into a table: the sheet named, or the first
 * visible sheet with rows. Every cell reads as the person typed it: dates as YYYY-MM-DD, percents
 * with their sign, numbers in full without grouping, codes such as ZIP 02134 with their zeros, and a
 * merged cell's value in each cell it covers.
 */
export async function readWorkbook(bytes: Uint8Array<ArrayBuffer>, chosen?: string): Promise<Table> {
  try {
    return await read(bytes, chosen);
  } catch (error) {
    throw error instanceof RangeError || error instanceof TypeError ? new Error(damagedWorkbook) : error;
  }
}

async function read(bytes: Uint8Array<ArrayBuffer>, chosen?: string): Promise<Table> {
  const files = unzip(bytes);
  const open = async (path?: string) => {
    const file = path === undefined ? undefined
      : files.get(path) ?? [...files].find(([name]) => name.toLowerCase() === path.toLowerCase())?.[1];
    return file ? parse(await file()) : undefined;
  };
  const bookPath = relationships(await open("_rels/.rels"), "").find(r => r.type === "officeDocument")?.path ?? "xl/workbook.xml";
  const book = await open(bookPath);
  if (!book) {
    const names = [...files.keys()];
    throw new Error(names.some(name => name.startsWith("Index/"))
      ? "This is a Numbers file. In Numbers, choose File › Export To › Excel, then choose the exported file."
      : names.includes("content.xml") ? "Save this spreadsheet as Excel (.xlsx) or CSV and choose that file."
      : notATable);
  }
  const folder = bookPath.slice(0, bookPath.lastIndexOf("/") + 1);
  const parts = relationships(await open(`${folder}_rels/${bookPath.slice(folder.length)}.rels`), folder);
  const strings = elements(await open(parts.find(r => r.type === "sharedStrings")?.path), "si").map(richText);
  const styles = await open(parts.find(r => r.type === "styles")?.path);
  const custom = new Map(elements(styles, "numFmt").map(f => [Number(f.getAttribute("numFmtId")), f.getAttribute("formatCode") ?? ""]));
  const formats = children(elements(styles, "cellXfs")[0], "xf").map(xf => {
    const id = Number(xf.getAttribute("numFmtId") ?? 0);
    return custom.get(id) ?? builtInFormat(id);
  });
  const date1904 = ["1", "true"].includes(elements(book, "workbookPr")[0]?.getAttribute("date1904") ?? "");
  const sheets = elements(book, "sheet").flatMap(sheet => {
    const id = Array.from(sheet.attributes).find(a => a.localName === "id" && a.namespaceURI)?.value;
    const part = parts.find(r => r.id === id && r.type === "worksheet");
    const hidden = ["hidden", "veryHidden"].includes(sheet.getAttribute("state") ?? "");
    return part && !hidden ? [{ name: sheet.getAttribute("name") ?? "", path: part.path }] : [];
  });
  const names = sheets.map(sheet => sheet.name);
  if (chosen !== undefined) {
    const sheet = sheets.find(s => s.name === chosen);
    if (!sheet) throw new Error(`This workbook has no sheet named “${chosen}”.`);
    return { ...sheetTable(await open(sheet.path), strings, formats, date1904), sheet: sheet.name, sheets: names };
  }
  for (const sheet of sheets) {
    const doc = await open(sheet.path);
    const table = sheetTable(doc, strings, formats, date1904);
    if (table.rows.length && !contentsPage(doc, sheet.name, names)) return { ...table, sheet: sheet.name, sheets: names };
  }
  return { rows: [], numbers: [], sheet: names[0], sheets: names };
}

/** A sheet that links to every other sheet, such as the summary Numbers puts first in an export. */
function contentsPage(sheet: Document | undefined, name: string, names: string[]) {
  const targets = elements(sheet, "hyperlink").map(link => {
    const location = link.getAttribute("location") ?? "";
    return location.slice(0, location.lastIndexOf("!")).replace(/^'(.*)'$/, "$1").replaceAll("''", "'");
  });
  const others = names.filter(other => other !== name);
  return others.length > 0 && others.every(other => targets.includes(other));
}

function sheetTable(sheet: Document | undefined, strings: string[], formats: string[], date1904: boolean): Table {
  const grid = new Map<number, string[]>();
  const formulaCells = new Set<string>();
  let number = 0, width = 0;
  for (const row of elements(sheet, "row")) {
    number = Number(row.getAttribute("r")) || number + 1;
    const cells: string[] = [];
    let column = -1;
    for (const cell of children(row, "c")) {
      const ref = cell.getAttribute("r");
      column = ref ? columnOf(ref) : column + 1;
      if (children(cell, "f").length) formulaCells.add(cellAddress(column, number));
      cells[column] = cellText(cell, strings, formats, date1904).trim();
    }
    while (cells.length && !cells[cells.length - 1]) cells.pop();
    if (cells.length) grid.set(number, cells);
    width = Math.max(width, cells.length);
  }
  const last = [...grid.keys()].reduce((most, n) => Math.max(most, n), 0);
  for (const merge of elements(sheet, "mergeCell")) {
    const [from, to = from] = (merge.getAttribute("ref") ?? "").split(":");
    const top = rowOf(from), left = columnOf(from);
    const value = grid.get(top)?.[left];
    if (!value) continue;
    for (let r = top; r <= Math.min(rowOf(to), last); r++) {
      const cells = grid.get(r) ?? [];
      for (let c = left; c <= Math.min(columnOf(to), width - 1); c++) cells[c] = value;
      grid.set(r, cells);
    }
  }
  const rows: string[][] = [];
  const numbers: number[] = [];
  for (const n of [...grid.keys()].sort((a, b) => a - b)) {
    rows.push(Array.from(grid.get(n)!, cell => cell ?? ""));
    numbers.push(n);
  }
  return formulaCells.size ? { rows, numbers, formulaCells } : { rows, numbers };
}

function cellText(cell: Element, strings: string[], formats: string[], date1904: boolean) {
  const type = cell.getAttribute("t") ?? "n";
  const value = children(cell, "v")[0]?.textContent ?? "";
  if (type === "s") return strings[Number(value)] ?? "";
  if (type === "inlineStr") return richText(children(cell, "is")[0]);
  if (type === "str") return unescape(value);
  if (type === "b") return value === "1" ? "TRUE" : value === "0" ? "FALSE" : value;
  if (type === "d") return isoText(value);
  if (type === "e" || !value.trim() || !Number.isFinite(Number(value))) return value;
  return numberText(Number(value), formats[Number(cell.getAttribute("s") ?? 0)] ?? "General", date1904);
}

const plainNumber = new Intl.NumberFormat("en-US", { maximumSignificantDigits: 15, useGrouping: false });
const plain = (value: number) => value === 0 ? "0" : plainNumber.format(value);

function numberText(value: number, code: string, date1904: boolean) {
  const section = sectionFor(code, value);
  const bare = section.replace(/"[^"]*"|\\.|_.|\*./g, "").replace(/\[(?![hms]+\])[^\]]*\]/gi, "");
  if (/[ymdhs]/i.test(bare.replace(/general/gi, ""))) return value < 0 ? plain(value) : dateText(value, bare, date1904);
  if (bare.includes("%")) return plain(value * 100) + "%";
  const digits = value >= 0 && value < 1e15 && Number.isInteger(value) ? digitPattern(section) : undefined;
  return digits ? fill(digits, String(value)) : plain(value);
}

function sectionFor(code: string, value: number) {
  const sections = [""];
  for (const [token] of code.matchAll(/"[^"]*"|\\.|./g)) {
    if (token === ";") sections.push("");
    else sections[sections.length - 1] += token;
  }
  const conditions = sections.map(s => /\[(<=|>=|<>|<|>|=)\s*(-?\d+(?:\.\d+)?)\]/.exec(s));
  if (conditions.some(Boolean)) {
    return sections.find((_, i) => {
      const condition = conditions[i];
      if (!condition) return true;
      const [, test, limit] = condition;
      const order = Math.sign(value - Number(limit));
      return test.includes("<") && order < 0 || test.includes(">") && order > 0 || test.includes("=") && order === 0;
    }) ?? sections[0];
  }
  return value < 0 && sections.length > 1 ? sections[1] : value === 0 && sections.length > 2 ? sections[2] : sections[0];
}

type Token = { digit: string } | { text: string };

/** A whole-number format such as 00000, 00000-0000 or 000-00-0000, the kind codes are kept in. */
function digitPattern(section: string): Token[] | undefined {
  const tokens: Token[] = [];
  for (const [whole, quoted, escaped, padded] of section.matchAll(/"([^"]*)"|\\(.)|_(.)|\[[^\]]*\]|./g)) {
    if (quoted !== undefined || escaped !== undefined) tokens.push({ text: quoted ?? escaped });
    else if (padded !== undefined) tokens.push({ text: " " });
    else if ("0#?".includes(whole)) tokens.push({ digit: whole });
    else if ("-() ".includes(whole)) tokens.push({ text: whole });
    else if (!whole.startsWith("[")) return undefined;
  }
  return tokens.some(t => "digit" in t && t.digit === "0") ? tokens : undefined;
}

function fill(tokens: Token[], digits: string) {
  const first = tokens.findIndex(t => "digit" in t);
  const out: string[] = [];
  let rest = digits;
  for (let i = tokens.length - 1; i >= 0; i--) {
    const token = tokens[i];
    if ("text" in token) out.push(token.text);
    else if (i === first) { out.push(rest || (token.digit === "0" ? "0" : "")); rest = ""; }
    else if (rest) { out.push(rest.slice(-1)); rest = rest.slice(0, -1); }
    else out.push(token.digit === "0" ? "0" : "");
  }
  return out.reverse().join("");
}

function dateText(serial: number, bare: string, date1904: boolean) {
  const time = /[hs]/i.test(bare);
  const date = /[yd]/i.test(bare) || (!time && /m/i.test(bare));
  const seconds = /s/i.test(bare);
  const total = Math.round(serial * 86400);
  const two = (n: number) => String(n).padStart(2, "0");
  if (/\[h/i.test(bare)) {
    return `${Math.floor(total / 3600)}:${two(Math.floor(total % 3600 / 60))}${seconds ? ":" + two(total % 60) : ""}`;
  }
  const epoch = date1904 ? Date.UTC(1904, 0, 1) : serial < 60 ? Date.UTC(1899, 11, 31) : Date.UTC(1899, 11, 30);
  const iso = new Date(epoch + total * 1000).toISOString();
  const day = iso.slice(0, 10), clock = iso.slice(11, seconds ? 19 : 16);
  return date && time ? `${day} ${clock}` : time ? clock : day;
}

function isoText(value: string) {
  const [day, time = ""] = value.split("T");
  const clock = time.replace(/(\.\d+)?(Z|[+-]\d\d:?\d\d)?$/, "");
  return !clock || /^00:00(:00)?$/.test(clock) ? day : `${day} ${clock.slice(0, 5)}`;
}

function builtInFormat(id: number) {
  const formats: Record<number, string> = {
    0: "General", 1: "0", 2: "0.00", 3: "#,##0", 4: "#,##0.00", 9: "0%", 10: "0.00%", 11: "0.00E+00",
    12: "# ?/?", 13: "# ??/??", 14: "m/d/yyyy", 15: "d-mmm-yy", 16: "d-mmm", 17: "mmm-yy",
    18: "h:mm AM/PM", 19: "h:mm:ss AM/PM", 20: "h:mm", 21: "h:mm:ss", 22: "m/d/yyyy h:mm",
    45: "mm:ss", 46: "[h]:mm:ss", 47: "mm:ss.0", 49: "@",
  };
  return formats[id] ?? ((id >= 27 && id <= 36) || (id >= 50 && id <= 58) ? "yyyy-mm-dd" : "General");
}

function relationships(rels: Document | undefined, folder: string) {
  return elements(rels, "Relationship").flatMap(rel => {
    const to = rel.getAttribute("Target");
    if (!to || rel.getAttribute("TargetMode") === "External") return [];
    const path: string[] = [];
    for (const step of (to.startsWith("/") ? to.slice(1) : folder + to).split("/")) {
      if (step === "..") path.pop();
      else if (step && step !== ".") path.push(step);
    }
    return [{ id: rel.getAttribute("Id"), type: rel.getAttribute("Type")?.split("/").pop(), path: path.join("/") }];
  });
}

function richText(node: Element | undefined) {
  const runs = elements(node, "t").filter(t => {
    for (let at = t.parentElement; at && at !== node; at = at.parentElement) if (at.localName === "rPh") return false;
    return true;
  });
  return unescape(runs.map(t => t.textContent ?? "").join(""));
}

function unescape(text: string) {
  return text.replace(/_x([0-9a-fA-F]{4})_/g, (_, hex: string) => String.fromCharCode(parseInt(hex, 16))).replace(/\r\n?/g, "\n");
}

function parse(data: Uint8Array) {
  const encoding = data[0] === 0xff && data[1] === 0xfe ? "utf-16le" : data[0] === 0xfe && data[1] === 0xff ? "utf-16be" : "utf-8";
  const doc = new DOMParser().parseFromString(new TextDecoder(encoding).decode(data), "application/xml");
  if (doc.getElementsByTagName("parsererror").length) throw new Error(damagedWorkbook);
  return doc;
}

function elements(node: Document | Element | undefined, name: string) {
  return node ? Array.from(node.getElementsByTagNameNS("*", name)) : [];
}

function children(node: Element | undefined, name: string) {
  return node ? Array.from(node.children).filter(child => child.localName === name) : [];
}

const columnOf = (ref: string) =>
  [...ref.replace(/[^A-Za-z]/g, "").toUpperCase()].reduce((n, letter) => n * 26 + letter.charCodeAt(0) - 64, 0) - 1;
const rowOf = (ref: string) => Number(ref.replace(/\D/g, ""));
