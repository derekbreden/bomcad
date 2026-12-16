import { arrayBufferToBase64, formatMoney, formatShortDate } from "../../lib/format";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import { requestedShipDate, studyOf } from "./SalesStudy";

const fold = (encoded: string) => encoded.match(/.{1,76}/g)?.join("\r\n") ?? "";
const encodeText = (value: string) => arrayBufferToBase64(new TextEncoder().encode(value).buffer);

export async function quoteDraft(quote: UnifiedQuoteRow, recipient: string, seller: string, document: Blob) {
  const to = recipient.trim();
  if (to && !/^[^\s,;<>@]+@[^\s,;<>@]+$/.test(to)) throw new Error("Enter one email address, or leave it blank.");
  const id = quote.id.replace(/[^A-Za-z0-9_-]/g, "_");
  const summary = [`Please find quote ${quote.id} attached.`,
    quote.validUntil ? `The offer is valid through ${formatShortDate(quote.validUntil, true)}.` : "",
    "", "Thank you,", seller,
  ].join("\r\n");
  const boundary = "bomcad_" + id;
  const lines = [
    "X-Unsent: 1",
    `To: ${to}`,
    `Subject: =?UTF-8?B?${encodeText(`Quote ${quote.id} · ${quote.title}`)}?=`,
    "MIME-Version: 1.0",
    `Content-Type: multipart/mixed; boundary="${boundary}"`, "",
    `--${boundary}`,
    'Content-Type: text/plain; charset="UTF-8"',
    "Content-Transfer-Encoding: base64", "",
    fold(encodeText(summary)), "",
    `--${boundary}`,
    "Content-Type: application/pdf",
    `Content-Disposition: attachment; filename="${id}.pdf"`,
    "Content-Transfer-Encoding: base64", "",
    fold(arrayBufferToBase64(await document.arrayBuffer())), "",
    `--${boundary}--`, "",
  ];
  return new Blob([lines.join("\r\n")], { type: "message/rfc822" });
}

function escape(value: string) {
  return value.replaceAll("&", "&amp;").replaceAll("<", "&lt;").replaceAll(">", "&gt;").replaceAll('"', "&quot;");
}

export function sampleQuoteDocument(quote: UnifiedQuoteRow, seller: string) {
  const study = studyOf(quote);
  const ship = requestedShipDate(quote);
  const lines = quote.lines.map((line, index) => `<tr>
    <td>${escape(line.description)}<br><small>${escape(line.item_id ?? "")}${index === 0 && study ? " · Rev " + escape(study.toRevision) : ""}</small></td>
    <td>${escape(line.qty)} ${escape(line.unit)}</td>
    <td>${formatMoney(line.unit_price)}</td><td>${formatMoney(Number(line.qty) * Number(line.unit_price))}</td>
  </tr>`).join("");
  const html = `<!doctype html>
<html lang="en"><meta charset="utf-8"><meta name="viewport" content="width=device-width">
<title>Sample quote ${escape(quote.id)}</title><style>
body {font:15px/1.55 system-ui,sans-serif;color:#102d43; max-width:740px; margin:6% auto;padding:0 4%}
h1 {color:#095d56;font-size:25px}h2{font-size:17px} table{margin:34px 0;width:100%;border-collapse:collapse;}
td,th{border-bottom:1px solid #d0d9e4;padding:10px 5px;text-align:right;}td:first-child,th:first-child{text-align:left;}
p{white-space:pre-line}small{color:#3c4d5e}footer{margin-top:48px;border-top:2px solid #095d56;padding-top:12px;}
</style>
<h1>${escape(seller)}</h1><small>Sample quote ${escape(quote.id)} · ${formatShortDate(quote.date, true)}</small>
<h2>${escape(quote.title)}</h2><p>Prepared for ${escape(quote.customerName)}<br>Valid through ${formatShortDate(quote.validUntil, true)}${ship ? "<br>Requested ship date " + formatShortDate(ship, true) : ""}</p>
<table><thead><tr><th>Item</th><th>Quantity</th><th>Price</th><th>Amount</th></tr></thead><tbody>${lines}</tbody>
<tfoot><tr><td colspan="3">Total before tax</td><th>${escape(quote.totalDisplay)}</th></tr></tfoot></table>
<p>${escape(quote.notes ?? "")}</p><footer>Customer signature ______________________　 Date ___________</footer></html>`;
  return { blob: new Blob([html], {type: "text/html;charset=utf-8"}), filename: `${quote.id}.html` };
}
