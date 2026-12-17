/** A sheet of address labels as it is sold, measured in inches from the page's top left corner. */
export interface LabelSheet {
  id: string;
  /** Labels per sheet, label size and the template number printed on the box. */
  name: string;
  columns: number;
  rows: number;
  width: number;
  height: number;
  /** The first label's top left corner, and the step to the next label across and down. */
  left: number;
  top: number;
  across: number;
  down: number;
}

export const labelSheets: LabelSheet[] = [
  { id: "5160", name: "30 per sheet · 1 × 2⅝ in · Avery 5160", columns: 3, rows: 10, width: 2.625, height: 1, left: 0.1875, top: 0.5, across: 2.75, down: 1 },
  { id: "5161", name: "20 per sheet · 1 × 4 in · Avery 5161", columns: 2, rows: 10, width: 4, height: 1, left: 0.15625, top: 0.5, across: 4.1875, down: 1 },
  { id: "5163", name: "10 per sheet · 2 × 4 in · Avery 5163", columns: 2, rows: 5, width: 4, height: 2, left: 0.15625, top: 0.5, across: 4.1875, down: 2 },
];

export interface MailingAddress {
  name: string;
  street?: string;
  city?: string;
  state?: string;
  postalCode?: string;
  country?: string;
}

/**
 * The lines of a mailing label, or none when there is no street or city to send to. A US ZIP code
 * that lost its leading zero in a spreadsheet gets it back.
 */
export function addressLines({ name, street = "", city = "", state = "", postalCode = "", country = "" }: MailingAddress) {
  if (!street.trim() || !city.trim()) return [];
  const domestic = !country.trim() || /^(us|usa|united states( of america)?)$/i.test(country.trim());
  const code = postalCode.trim();
  const zip = !domestic ? code
    : /^\d{3,4}$/.test(code) ? code.padStart(5, "0")
    : /^\d{7,8}$/.test(code) ? `${code.slice(0, -4).padStart(5, "0")}-${code.slice(-4)}`
    : code;
  const place = [city.trim(), [state.trim(), zip].filter(Boolean).join(" ")].filter(Boolean).join(", ");
  return [name, ...street.split("\n"), place, domestic ? "" : country].map(line => line.trim()).filter(Boolean);
}

/** A label's lines placed on a page, in points from the top left, at the type size that fits them. */
export interface PlacedLabel {
  lines: string[];
  x: number;
  y: number;
  width: number;
  size: number;
}

const point = 72;
const inset = { across: 9, down: 4.5 };
const smallest = 7;
/** Liberation Sans's ascent plus descent: the height of one line as a share of the type size. */
export const lineHeight = 1.117;

/**
 * Lays the labels across each row and down the sheet, the first one at `start` (counted from 0) so a
 * partly used sheet can go back in the printer. Each label gets the largest type, up to 10 points on a
 * one-inch label, at which its longest line and all its lines fit inside the label.
 */
export function labelPages(labels: string[][], sheet: LabelSheet, start: number): PlacedLabel[][] {
  const perSheet = sheet.columns * sheet.rows;
  const width = sheet.width * point - 2 * inset.across;
  const height = sheet.height * point - 2 * inset.down;
  const largest = Math.min(12, sheet.height * 10);
  const pages: PlacedLabel[][] = [];
  labels.forEach((lines, i) => {
    const slot = start + i;
    const at = slot % perSheet;
    const column = at % sheet.columns, row = Math.floor(at / sheet.columns);
    const widest = Math.max(0.001, ...lines.map(textWidth));
    const fitted = Math.min(largest, width / widest, height / (lines.length * lineHeight));
    const size = Math.max(smallest, Math.floor(fitted * 2) / 2);
    const block = lines.length * lineHeight * size;
    (pages[Math.floor(slot / perSheet)] ??= []).push({
      lines, width, size,
      x: (sheet.left + column * sheet.across) * point + inset.across,
      y: (sheet.top + row * sheet.down) * point + Math.max(inset.down, (sheet.height * point - block) / 2),
    });
  });
  return pages;
}

/** Advance widths of the printable ASCII characters in Liberation Sans, in thousandths of the type size. */
const widths = [
  278, 278, 355, 556, 556, 889, 667, 191, 333, 333, 389, 584, 278, 333, 278, 278, 556, 556, 556, 556, 556, 556, 556, 556,
  556, 556, 278, 278, 584, 584, 584, 556, 1015, 667, 667, 722, 722, 667, 611, 778, 722, 278, 500, 667, 556, 833, 722, 778,
  667, 778, 722, 667, 611, 722, 667, 944, 667, 667, 611, 278, 278, 278, 469, 556, 333, 556, 556, 500, 556, 556, 278, 556,
  556, 222, 222, 500, 222, 833, 556, 556, 556, 556, 333, 500, 278, 556, 500, 722, 500, 500, 500, 334, 260, 334, 584,
];

/** A line's width at a type size of one point; an accented letter is as wide as its plain one. */
export function textWidth(line: string) {
  let total = 0;
  for (const c of line.normalize("NFD").replace(/\p{M}/gu, "")) {
    const code = c.codePointAt(0)!;
    total += code >= 32 && code <= 126 ? widths[code - 32] : code >= 0x2e80 ? 1000 : 556;
  }
  return total / 1000;
}
