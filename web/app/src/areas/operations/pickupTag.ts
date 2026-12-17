import { qrCode, qrSvg } from "../../kept/qr";
import { escapeHtml, printDocument } from "../../lib/printDocument";
import type { SalesOrderRecord } from "../../types/domain";

export function pickupDate(day?: string) {
  return day ? new Date(day + "T12:00:00").toLocaleDateString("en-US", {
    weekday: "short", month: "short", day: "numeric", year: "numeric",
  }) : "";
}

/** Prints the tag for held stock, with a code that opens the hold again when `link` says where it lives. */
export function printPickupTag(order: SalesOrderRecord, name: string, link?: string) {
  const line = order.lines[0];
  const [first, ...rest] = name.trim().split(/\s+/);
  const initial = Array.from(rest.at(-1) ?? "")[0];
  const customer = initial ? first + " " + initial + "." : first;
  const date = pickupDate(order.requested_date);
  const code = link ? qrCode(link) : undefined;
  return printDocument(`<!doctype html>
<html lang="en">
<head>
  <meta charset="utf-8">
  <title>Pickup · ${escapeHtml(order.id)}</title>
  <style>
    body { margin:0; font:11pt -apple-system, BlinkMacSystemFont, "Segoe UI", sans-serif; }
    article { width:100mm; max-width:100%; box-sizing:border-box; border:1pt solid;
      padding:5mm; overflow-wrap:anywhere; break-inside:avoid; }
    header, footer { display:flex; flex-wrap:wrap; gap:2mm; justify-content:space-between; align-items:baseline; }
    header { font-weight:600; }
    b { border:1.5pt solid; padding:1mm 2mm; letter-spacing:.12em; font-size:10pt; }
    h1 { margin:4mm 0 1.5mm; font-size:23pt; line-height:1.1; letter-spacing:-.02em; }
    p { margin:0 0 4mm; font-size:14pt; }
    footer { padding-top:3mm; border-top:.6pt solid; font:10pt ui-monospace, monospace; align-items:flex-end; }
    footer div { flex:1; display:flex; flex-wrap:wrap; gap:1mm 6mm; justify-content:space-between; }
    footer svg { display:block; width:16mm; height:16mm; margin:-1mm -1mm -1mm 0; }
  </style>
</head>
<body>
  <article>
    <header><b>HOLD</b>Pickup ${escapeHtml(date)}</header>
    <h1>${escapeHtml(customer)}</h1>
    <p>${escapeHtml(line.qty_ordered)}${line.unit === "ea" ? " × " : " " + escapeHtml(line.unit) + " · "}${escapeHtml(line.description)}</p>
    <footer><div><span>${escapeHtml(line.item_id)}</span><span>${escapeHtml(order.id)}</span></div>${code ? qrSvg(code) : ""}</footer>
  </article>
</body>
</html>`);
}
