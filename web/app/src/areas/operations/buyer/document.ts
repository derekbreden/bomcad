import { formatMoney, formatShortDate, paymentTermsLabel } from "../../../lib/format";
import { escapeHtml as esc } from "../../../lib/printDocument";
import type { UnifiedQuoteRow } from "../SalesQuoteModel";
import { changeAllowed, offerTerms, replyStudy } from "./offer";
import css from "./paper.css?raw";
import replyForm from "./response.js?raw";

function replyWords(quote: UnifiedQuoteRow) {
  const { choices } = offerTerms(quote);
  return [
    choices.map(c => "Accept " + c.selection + " / Your name").join("\n\n"),
    "",
    (choices.length > 1 ? "Copy one line" : "Copy the line") + " and replace “Your name”. Add / PO and your PO number if needed.",
    "Request changes using “Change” instead of “Accept”. Add / and your request.",
  ].join("\n");
}

export function buyerMessage(quote: UnifiedQuoteRow, seller: string, sample: boolean) {
  const {currency, lines, options, ship} = offerTerms(quote);
  const choice = quote.qtyOptions[0]?.batch;
  const study = replyStudy(quote, options[0]?.choice);
  const item = choice?.description ?? (lines.length === 1 ? lines[0].description : undefined);
  const cash = (n: string | number) => formatMoney(n, currency);
  const details = [
    (quote.seller || seller) + " · " + (sample ? "Sample quote " : "Quote ") + quote.id,
    "For " + quote.customerName + " · " + formatShortDate(quote.date, true),
    quote.previousQuote && "Replaces " + quote.previousQuote,
    "",
    quote.title,
    item && item !== quote.title && item,
    study && study.partId + " · Rev " + study.toRevision,
    ...(lines.length > 1 && !choice ? lines.map(l => l.description + " · " + l.qty + " " + l.unit +
      " at " + cash(l.unit_price) + " = " + cash(l.total)) : []),
    ship && "Requested ship date " + formatShortDate(ship, true),
    quote.validUntil && "Valid through " + formatShortDate(quote.validUntil, true),
    quote.paymentDays == null ? undefined : paymentTermsLabel(quote.paymentDays),
    quote.notes || undefined,
    "",
    (options.length ? "Choose one quantity · " : "") + currency + " before tax",
    replyWords(quote),
  ];
  return details.filter(v => typeof v === "string").join("\n");
}

function when(date: string) {
  return esc(formatShortDate(date, true));
}

export function buyerDocument(quote: UnifiedQuoteRow, seller: string, sample: boolean, practice = false) {
  const confirmed = ["accepted","approved","converted"].includes(quote.status);
  const {heading, currency, lines, options, choices, ship} = offerTerms(quote);
  const money = (n: string | number) => esc(formatMoney(n, currency));
  const name = esc(quote.seller || seller);
  const filename = (confirmed ? "Confirmation-" : "Quote-") + quote.id.replace(/[^A-Za-z0-9_-]/g, "-") + ".html";
  const terms = quote.paymentDays;
  const change = changeAllowed(quote);
  const proposal = (options.length || lines.length === 1) && change;
  const identity = replyStudy(quote, options[0]?.choice);
  const selected = quote.qtyOptions.find(o => o.selected);
  const body = (content: string) => '<div class="invoice">' + content + '</div>';
  const choicesHtml = confirmed && selected ? body(
    '<div><span><b>' + esc(selected.qty) + ' ' + esc(selected.batch?.unit ?? "ea") + '</b><small>' +
      money(selected.unitPrice) + ' each' + (Number(selected.setupFee) ? ' + ' + money(selected.setupFee) + ' setup' : '') +
    '</small></span></div><div class="total"><span>Total before tax · ' + esc(currency) + '</span><strong>' + money(selected.totalPrice) + '</strong></div>'
  ) : options.length ?
    '<fieldset><legend>Choose one quantity</legend><div class="choices">' + choices.map((c,i) => {
      const opt = quote.qtyOptions[i];
      const rate = Number(opt.unitPrice);
      return '<label class="choice"><input type="radio" name="choice" required data-qty="' + esc(opt.qty) + '" data-rate="' +
        esc(opt.unitPrice) + '" data-details="' + esc(c.wording) + '" data-amount="' + money(c.amount) + '" data-unit="' + esc(c.unit) + '" data-terms="' + esc(c.confirmation) +
        '" value="' + esc(opt.qty) + '"><span><b>' + esc(opt.qty) + ' ' + esc(c.unit) + '</b><small>' +
        money(rate) + ' each' + (Number(opt.setupFee) ? ' + ' + money(opt.setupFee) + ' setup' : '') +
        (opt.leadDays == null ? '' : ' · ' + Number(opt.leadDays) + ' days') + '</small></span><strong>' + money(c.amount) + '</strong></label>';
    }).join("") + '</div><small>Choose one total, before tax · ' + esc(currency) + '</small></fieldset>'
    : '<div class="invoice">' + lines.map(l =>
        '<div><span><b>' + esc(l.description) + '</b><small>' + esc(l.qty) + ' ' + esc(l.unit) + ' × ' + money(l.unit_price) +
        '</small></span><strong>' + money(l.total) + '</strong></div>').join("") +
      '<div class="total"><span>Total before tax · ' + esc(currency) + '</span><strong>' + money(choices[0].amount) +
      '</strong></div></div><input type="hidden" id="single" data-qty="' +
      esc(lines[0]?.qty || "") + '" data-rate="' + esc(lines[0]?.unit_price || "") + '" data-details="' + esc(choices[0].wording) + '" data-amount="' + money(choices[0].amount) +
      '" data-unit="' + esc(lines[0]?.unit || "") + '" data-terms="' + esc(choices[0].confirmation) + '">';
  const fallback = '<p>Open this file in a browser for a guided reply, or reply by message.</p><p class="words">' +
    esc(replyWords(quote)) + '</p>';
  const accepted = '<section class="confirmed"><h2>' + (quote.convertedSoId ? "Order confirmation" : "Quote accepted") + '</h2>' +
    (quote.customerPo ? '<p>Customer PO · <b>' + esc(quote.customerPo) + '</b></p>' : '') +
    (quote.convertedSoId ? '<p>Sales order · <b>' + esc(quote.convertedSoId) + '</b></p>' : '') +
    '<small>Delivery will be confirmed separately.</small></section>';
  const html = [
    '<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width,initial-scale=1">',
    '<meta http-equiv="Content-Security-Policy" content="default-src \'none\'; script-src \'unsafe-inline\'; style-src \'unsafe-inline\'; base-uri \'none\'; form-action \'none\'">',
    '<meta name="referrer" content="no-referrer"><title>',name,' · Quote ',esc(quote.id),'</title><style>',css,'</style></head>',
    '<body><main><header><strong>',name,'</strong><span>',sample ? 'Sample quote ' : 'Quote ',esc(quote.id),'</span></header>',
    '<section class="intro"><small>Prepared for ',esc(quote.customerName),'</small><h1>',esc(quote.title),'</h1>',
    options[0] && quote.qtyOptions[0].batch ? '<p>' + esc(quote.qtyOptions[0].batch!.description) + '</p>' : '',
    identity ? '<p class="part">' + esc(identity.partId) + ' · Rev ' + esc(identity.toRevision) + '</p>' : '',
    quote.previousQuote ? '<p class="revision">Replaces ' + esc(quote.previousQuote) + '</p>' : '',
    '<dl><div><dt>Issued</dt><dd>',when(quote.date),'</dd></div>',
    quote.validUntil && !confirmed ? '<div><dt>Valid through</dt><dd>' + when(quote.validUntil) + '</dd></div>' : '',
    ship ? '<div><dt>Ship requested</dt><dd>' + when(ship) + '</dd></div>' : '',
    terms == null ? '' : '<div><dt>Payment</dt><dd>' + esc(paymentTermsLabel(terms)) + '</dd></div>',
    '</dl></section>',
    confirmed ? accepted : '<form id="offer" autocomplete="off" data-header="' + esc(heading) +
      '" data-expiry="' + esc(quote.validUntil || "") + '" data-ship="' + esc(ship || "") + '">',
    choicesHtml,quote.notes ? '<p class="terms">' + esc(quote.notes) + '</p>' : '',
    ...(confirmed ? [] : [
    '<div id="fallback">',fallback,'</div><div id="questions" hidden>',
    '<h2>Your reply</h2><div class="switch"><label><input type="radio" name="decision" value="accept" required>Accept quote</label>',
    '<label><input type="radio" name="decision" value="change">Request changes</label></div>',
    '<label>Your name<input id="name" autocomplete="name" maxlength="100" required placeholder="First and last name"></label>',
    '<label id="purchase" hidden>PO or reference <small>Optional</small><input id="po" maxlength="100"></label>',
    '<fieldset id="changes" hidden disabled><legend>What would you like instead?</legend>',
    proposal ? '<div class="pair"><label>Quantity<input id="qty" inputmode="decimal" placeholder="Same" maxlength="14"></label><label>Unit price · USD<input id="price" inputmode="decimal" placeholder="Same" maxlength="13"></label></div>' : '',
    proposal ? '<output id="proposal" aria-live="polite"></output>' : '',
    '<label>Requested ship date<input id="ship" type="date"></label>',
    '<label>Message<textarea maxlength="800" rows="3" id="note" placeholder="What else should we know?"></textarea></label></fieldset>',
    '<p role="alert" id="error"></p><button id="review" type="submit">Review reply <span>→</span></button>',
    '<small class="quiet">This file works offline. Nothing is sent automatically.</small></div></form>',
    '<section hidden id="done"><h2 id="action"></h2><div class="confirmed">',
    '<strong id="old"></strong><b id="total"></b><p id="terms"></p></div>',
    '<p>Return the reply to ',name,' by message or attach the saved file.</p>',
    '<details><summary>View reply text</summary><textarea readonly id="text" aria-label="Your reply" rows="9"></textarea></details>',
    '<button type="button" id="copy">Copy reply</button><div class="actions"><button id="save" type="button">Save reply file</button>',
    '<button id="share" hidden type="button">Share reply…</button>',
    practice ? '<button type="button" id="trial">Review in sample Sales</button>' : '',
    '</div><p role="status" id="status"></p><button type="button" id="edit">Edit reply</button></section>',
    ]),
    '<footer><span>',esc(quote.id),'</span><button id="print" type="button" hidden>Print a copy</button></footer>',
    '</main>', confirmed ? '' : '<script>' + replyForm + '</script>', '</body></html>',
  ].join("");
  return {html, filename, blob: new Blob([html], { type:"text/html;charset=utf-8" })};
}
