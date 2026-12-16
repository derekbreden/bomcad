import { arrayBufferToBase64, formatMoney, formatShortDate } from "../../lib/format";
import type { UnifiedQuoteRow } from "./SalesQuoteModel";
import { buyerDocument, buyerMessage } from "./buyer/document";
import { portable } from "./buyer/offer";
import { requestedShipDate, studyOf } from "./SalesStudy";
import { salesCopyHtml, salesCopyStem, type SalesCustomerCopy } from "./SalesCustomerCopy";

const fold = (encoded: string) => encoded.match(/.{1,76}/g)?.join("\r\n") ?? "";
const encodeText = (value: string) => arrayBufferToBase64(new TextEncoder().encode(value).buffer);

export async function quoteDraft(quote: UnifiedQuoteRow, recipient: string, seller: string, document: Blob) {
  const to = recipient.trim();
  if (to && !/^[^\s,;<>@]+@[^\s,;<>@]+$/.test(to)) throw new Error("Enter one email address, or leave it blank.");
  const id = quote.id.replace(/[^A-Za-z0-9_-]/g, "_");
  const buyer = portable(quote) ? buyerDocument(quote, seller, false) : undefined;
  const summary = buyer ? [
    buyerMessage(quote, seller, false).replace(/\r?\n/g, "\r\n"), "",
    "The PDF and an interactive buyer copy are attached. You can open the buyer copy in a browser to reply offline.",
  ].join("\r\n") : [`Please find quote ${quote.id} attached.`,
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
    ...(buyer ? [
      `--${boundary}`,
      'Content-Type: text/html; charset="UTF-8"',
      `Content-Disposition: attachment; filename="${buyer.filename}"`,
      "Content-Transfer-Encoding: base64", "",
      fold(encodeText(buyer.html)), "",
    ] : []),
    `--${boundary}--`, "",
  ];
  return new Blob([lines.join("\r\n")], { type: "message/rfc822" });
}

export function sampleQuoteDocument(quote: UnifiedQuoteRow, seller: string) {
  const study = studyOf(quote);
  const document: SalesCustomerCopy = {
    label: quote.seller ? "Estimate" : "Sample quote", number: quote.id, seller, customer: quote.customerName,
    date: quote.date, dueDate: quote.validUntil, job: quote.title, requestedShipDate: requestedShipDate(quote),
    notes: quote.notes,
    ...(quote.qtyOptions.length ? {
      introduction: quote.qtyOptions[0].batch?.description,
      section: quote.qtyOptions.some(option => option.selected) ? "Accepted quantity" : "Choose one quantity",
      columns: ["Quantity", "Unit price", "Total before tax"],
      rows: quote.qtyOptions.map(option => ({ cells: [
        `${option.selected ? "Accepted" : "□"} ${option.qty} ${option.batch?.unit ?? "ea"}`,
        formatMoney(option.unitPrice), formatMoney(option.totalPrice),
      ] })),
    } : {
      columns: ["Item", "Quantity", "Price", "Amount"],
      rows: quote.lines.map((line, index) => ({
        cells: [line.description, `${line.qty} ${line.unit}`, formatMoney(line.unit_price),
          formatMoney(line.line_total ?? Number(line.qty) * Number(line.unit_price))],
        detail: (line.item_id ?? "") + (index === 0 && study ? " · Rev " + study.toRevision : ""),
      })),
      totals: [{ label: "Total before tax", amount: quote.totalDisplay }],
    }),
  };
  const html = salesCopyHtml(document);
  const filename = (quote.seller ? salesCopyStem(quote.customerName, quote.printableJob ?? "", quote.id) : quote.id) + ".html";
  return { html, blob: new Blob([html], {type: "text/html;charset=utf-8"}), filename };
}
