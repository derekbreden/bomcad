/**
 * Rows of cell text read from an Excel workbook, a CSV or tab-separated file, or cells pasted from a
 * spreadsheet. Blank rows are left out; `numbers` keeps each row's number in the sheet, so a message
 * can name the row a person sees. Cells are trimmed and a row ends at its last filled cell.
 */
export interface Table {
  rows: string[][];
  numbers: number[];
  /** The worksheet that was read, and every visible worksheet, when the table came from a workbook. */
  sheet?: string;
  sheets?: string[];
  /** Excel formula addresses in A1 notation. Rows contain saved results without recalculation. */
  formulaCells?: Set<string>;
}

/** Convert a column index and the worksheet row number from Table.numbers to an Excel address. */
export function cellAddress(column: number, row: number) {
  let letters = "";
  for (let i = column; i >= 0; i = Math.floor(i / 26) - 1) {
    letters = String.fromCharCode(65 + i % 26) + letters;
  }
  return letters + row;
}

export const notATable = "Choose an Excel (.xlsx) or CSV file.";

/** What a file picker for a table offers: workbooks, CSV and the tab-separated text Excel saves. */
export const spreadsheetFiles = ".xlsx,.xlsm,.csv,.tsv,.txt,text/csv,text/tab-separated-values," +
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet";

export function readTable(source: string): Table {
  const text = source.replace(/^\uFEFF/, "").replace(/\r\n?/g, "\n");
  if (text.includes("\0")) throw new Error(notATable);
  const separator = separatorOf(text);
  const rows: string[][] = [];
  const numbers: number[] = [];
  let row: string[] = [], cell = "", quoted = false, closed = false, number = 1;
  for (let i = 0; i <= text.length; i++) {
    const c = text[i] ?? "\n";
    if (quoted && i < text.length) {
      if (c !== '"') cell += c;
      else if (text[i + 1] === '"') { cell += '"'; i++; }
      else { quoted = false; closed = true; }
    } else if (quoted) {
      break;
    } else if (c === separator || c === "\n") {
      row.push(cell.trim());
      cell = "";
      closed = false;
      if (c === "\n") {
        while (row.length && !row[row.length - 1]) row.pop();
        if (row.length) { rows.push(row); numbers.push(number); }
        row = [];
        number++;
      }
    } else if (closed) {
      if (c.trim()) break;
    } else if (c === '"' && !cell.trim()) {
      quoted = true;
    } else cell += c;
  }
  if (quoted || closed) throw new Error(`Check the quotation marks in row ${number}.`);
  return { rows, numbers };
}

function separatorOf(text: string) {
  const lines = text.replace(/"(?:[^"]|"")*"/g, "").split("\n").filter(line => line.trim()).slice(0, 20);
  if (lines.some(line => line.includes("\t"))) return "\t";
  const first = lines.find(line => /[,;]/.test(line)) ?? "";
  return first.includes(";") && !first.includes(",") ? ";" : ",";
}

/**
 * Reads a chosen file: an Excel workbook (its first visible sheet with rows, or the sheet named),
 * or text in UTF-8, UTF-16 or the Windows encoding Excel uses for plain CSV.
 */
export async function readTableFile(file: { name: string; arrayBuffer(): Promise<ArrayBuffer> }, sheet?: string): Promise<Table> {
  const bytes = new Uint8Array(await file.arrayBuffer().catch(() => {
    throw new Error("Couldn’t open this file. Choose it again.");
  }));
  const starts = (...signature: number[]) => signature.every((byte, i) => bytes[i] === byte);
  if (starts(0x50, 0x4b, 0x03, 0x04)) return (await import("./workbook")).readWorkbook(bytes, sheet);
  if (starts(0xd0, 0xcf, 0x11, 0xe0, 0xa1, 0xb1, 0x1a, 0xe1)) {
    throw new Error(/\.xlsx$/i.test(file.name)
      ? "This workbook has a password. Save a copy without one and choose that."
      : "This is an Excel 97–2004 workbook (.xls). Save a copy as Excel (.xlsx) or CSV and choose that.");
  }
  if (starts(0xff, 0xfe)) return readTable(new TextDecoder("utf-16le").decode(bytes));
  if (starts(0xfe, 0xff)) return readTable(new TextDecoder("utf-16be").decode(bytes));
  try {
    return readTable(new TextDecoder("utf-8", { fatal: true }).decode(bytes));
  } catch (error) {
    if (!(error instanceof TypeError)) throw error;
    return readTable(new TextDecoder("windows-1252").decode(bytes));
  }
}

/** Carry imported text back to a spreadsheet without interpreting it as a formula. */
function csvCell(value: string) {
  const text = /^[=+@\-＝＋－＠]/.test(value.trimStart()) ? "'" + value : value;
  return /[";,\r\n\t]/.test(text) ? '"' + text.replaceAll('"', '""') + '"' : text;
}

export function tableCsv(rows: string[][]) {
  return "\uFEFF" + rows.map(row => row.map(csvCell).join(",")).join("\r\n") + "\r\n";
}

/** Tab-separated text that reads back as the same table, each row on its own row number. */
export function tableText({ rows, numbers }: Table) {
  const special = rows.every(row => row.length < 2) ? /[\t\n",;]/ : /[\t\n"]/;
  const lines: string[] = [];
  rows.forEach((row, i) => {
    while (lines.length < numbers[i] - 1) lines.push("");
    lines.push(row.map(cell => special.test(cell) ? `"${cell.replaceAll('"', '""')}"` : cell).join("\t"));
  });
  return lines.join("\n");
}

/**
 * Of the first ten rows, the one naming the most columns `known` recognizes, or the lower of two
 * stacked heading rows that name as many; -1 when no row names any.
 */
export function headerRow({ rows, numbers }: Table, known: (heading: string) => boolean) {
  let found = -1, most = 0;
  rows.slice(0, 10).forEach((row, i) => {
    const count = row.filter(cell => cell && known(cell)).length;
    if (count > most || (count && count === most && numbers[i] === numbers[found] + 1)) { found = i; most = count; }
  });
  return found;
}

/** The headings in row `at`, a blank one taking the heading directly above it, as under a merged heading. */
export function headings({ rows, numbers }: Table, at: number) {
  const above = at > 0 && numbers[at - 1] === numbers[at] - 1 ? rows[at - 1] : [];
  const row = rows[at] ?? [];
  return Array.from({ length: Math.max(row.length, above.length) }, (_, i) => row[i] || above[i] || "");
}
