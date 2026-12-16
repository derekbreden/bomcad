import { currencyMinorUnits, formatMoney, todayIsoDate } from "../../../lib/format";
import type { QuoteEntry } from "../SalesQuoteInput";
import type { UnifiedQuoteRow } from "../SalesQuoteModel";
import { requestedShipDate, studyOf } from "../SalesStudy";

type Quote = UnifiedQuoteRow;

export interface BuyerReply {
  quote: Quote;
  decision: "accept" | "change";
  name: string;
  po?: string;
  choice?: string;
  qty?: string;
  price?: string;
  ship?: string;
  message?: string;
  text: string;
}

export function newSampleKey() {
  return [...crypto.getRandomValues(new Uint8Array(12))].map(n => n.toString(16).padStart(2, "0")).join("").toUpperCase();
}

export function replyLines(quote: Quote, choice?: string) {
  if (!choice) return quote.lines;
  const batch = quote.qtyOptions.find(o => o.qty === choice)?.batch;
  return batch ? [batch] : [];
}

function flat(value: string) {
  return value.replace(/\s+/g, " ").trim();
}

export function offerTerms(quote: Quote) {
  const ship = requestedShipDate(quote);
  const currency = quote.currency || "USD";
  const digits = currencyMinorUnits(currency);
  const money = (value: string | number) => currency + " " + Number(value).toFixed(digits);
  const price = (quantity: string, unit: string, price: string) => quantity + " " + flat(unit) + " at " + money(price);
  const options = quote.qtyOptions.map(option => {
    const unit = option.batch?.unit || "ea";
    const wording = price(option.qty, unit, option.unitPrice)
      + (Number(option.setupFee) ? " + " + money(option.setupFee) + " setup" : "");
    return {choice:option.qty, unit, amount: option.totalPrice, wording, rate:option.unitPrice, setup:option.setupFee};
  });
  const lines = quote.lines.map(l => ({...l, total: l.line_total ?? (Number(l.qty) * Number(l.unit_price)).toFixed(digits)}));
  const choices = options.length ? options : [{
    choice: undefined, rate: lines[0]?.unit_price, setup:"0", unit: lines[0]?.unit || "", amount: lines.reduce((sum,l) => sum + Number(l.total), 0).toFixed(digits),
    wording: lines.length === 1 ? price(lines[0].qty, lines[0].unit, lines[0].unit_price) : lines.length + " items",
  }];
  const selection = (choice: typeof choices[number]) => {
    const qty = choice.choice || (lines.length === 1 ? lines[0].qty : undefined);
    const setup = Number(choice.setup) ? " + " + formatMoney(choice.setup, currency) + " setup" : "";
    const summary = qty ? qty + " " + flat(choice.unit) + " at " + formatMoney(choice.rate, currency) + setup : choice.wording;
    return summary + " = " + formatMoney(choice.amount, currency) + " #" + quote.offerKey?.slice(0,10);
  };
  const heading = "Quote " + flat(quote.id) + " · " + quote.offerKey;
  return {
    heading, currency, lines, ship, options, choices: choices.map(choice => ({
      ...choice, selection:selection(choice), confirmation: choice.wording + " · " + money(choice.amount) + " before tax" + (ship ? " · Ship requested " + ship : ""),
    })),
  };
}

export function portable(quote: Quote) {
  return quote.source === "sales_quote" && !!quote.offerKey && !Number(quote.tax) && !!(quote.lines.length || quote.qtyOptions.length);
}

export function changeAllowed(quote: Quote) {
  const lines = quote.qtyOptions.length ? quote.qtyOptions.flatMap(o => o.batch ? [o.batch] : []) : quote.lines;
  return (!quote.currency || quote.currency === "USD") && lines.length > 0 &&
    lines.every(line => !(line.is_configured_mto || line.configured_sku) || !!line.configuration_json?.study);
}

export function replyStudy(quote: Quote, choice?: string) {
  return studyOf({...quote, lines: replyLines(quote, choice)});
}

export const maxReplyBytes = 8192;

function messageReply(text: string, quotes: Quote[]) {
  const [line, name, detail, ...extra] = text.split(/\s+\/\s+/);
  const match = /^(Accept|Change)\s+(.+\s+#([A-F0-9]{10}))$/i.exec(line);
  if (!match || text.includes("\n") || !name || extra.length) {
    throw Error("Paste one Accept or Change line with the buyer’s name and any PO or request.");
  }
  const code = match[3].toUpperCase();
  const candidates = quotes.filter(q => q.offerKey?.startsWith(code) && portable(q));
  if (candidates.length !== 1) throw Error(candidates.length ?
    "This code matches more than one quote. Ask for the reply file." :
    "No current offer matches this code. Check the company and the latest quote.");
  const quote = candidates[0];
  const {heading, choices} = offerTerms(quote);
  const option = choices.find(c => flat(c.selection).toLowerCase() === flat(match[2]).toLowerCase());
  if (!option) throw Error("The quantity or amount differs from this quote. Ask for the original reply.");
  const accept = match[1].toLowerCase() === "accept";
  const body = [heading, (accept ? "Accept · " : "Request changes · ") + option.confirmation, "Buyer · " + name];
  if (accept && detail) {
    const po = /^PO\s+(.+)$/i.exec(detail);
    if (!po) throw Error("Check whether the buyer is accepting or asking for changes. A PO starts with “PO ”.");
    body.push("PO · " + po[1]);
  }
  if (!accept && detail) {
    const target = /^(\d+(?:\.\d+)?)\s*(?:@|at)\s*\$(\d+(?:\.\d+)?)(?:\s+by\s+(\d{4}-\d{2}-\d{2}))?$/i.exec(detail);
    if (target && changeAllowed(quote) && replyLines(quote, option.choice).length === 1) {
      body.push("Quantity · " + target[1], "Unit price · " + target[2]);
      if (target[3]) body.push("Ship date · " + target[3]);
    } else body.push("Request · " + detail);
  }
  return body.join("\n");
}

export function readReply(input: string, quotes: Quote[]): BuyerReply {
  const text = input.trim().replace(/\r\n/g, "\n");
  if (!text || new TextEncoder().encode(text).length > maxReplyBytes || /[\u0000-\u0009\u000b-\u001f\u007f\u202a-\u202e\u2066-\u2069]/.test(text)) {
    throw Error("Use the short text reply from the buyer, or choose their reply file.");
  }
  const full = /^(Accept|Change)\s/i.test(text) ? messageReply(text, quotes) : text;
  const [heading, response, ...body] = full.split("\n");
  const match = /^Quote (.+) · ([A-F0-9]{24})$/.exec(heading);
  if (!match) throw Error("Paste the buyer’s Accept or Change line, or the full reply starting with the quote number.");
  const quote = quotes.find(q => flat(q.id) === match[1] && q.offerKey === match[2]);
  if (!quote || !portable(quote)) {
    const prior = quotes.find(q => flat(q.id) === match[1]);
    if (prior?.nextQuote) throw Error("This offer was replaced by " + prior.nextQuote + ". Ask for a reply to that revision.");
    if (prior?.convertedSoId) throw Error("This quote is already on order " + prior.convertedSoId + ".");
    if (prior && ["approved","accepted","converted"].includes(prior.status)) throw Error("The customer’s reply was already recorded.");
    throw Error(prior ? "The customer or terms changed. Ask for a new reply to the current offer." :
      "This reply belongs to a different quote. Check the company and the quote number.");
  }
  if (quote.nextQuote || quote.status === "superseded") throw Error("This offer was replaced. Ask for a reply to the latest revision.");
  if (quote.status === "expired" || (quote.validUntil && quote.validUntil < todayIsoDate())) throw Error("This offer expired. Prepare a new revision before accepting a reply.");
  if (quote.status === "draft") throw Error("Record when you sent " + quote.id + " before reviewing its reply.");
  if (quote.status !== "sent" || quote.convertedSoId) throw Error("This quote is no longer awaiting a reply.");
  const decision = response?.startsWith("Accept · ") ? "accept" : "change";
  const option = offerTerms(quote).choices.find(o =>
    response === (decision === "accept" ? "Accept · " : "Request changes · ") + o.confirmation);
  if (!option) throw Error("The reply differs from the quoted quantity, price or date. Ask for a fresh reply.");
  const fields = new Map<string,string>();
  const allowed = decision === "accept" ? ["Buyer","PO"] : ["Buyer","Quantity","Unit price","Ship date","Request"];
  for (const line of body) {
    const field = /^([^·]+) · (.+)$/.exec(line);
    if (!field || !allowed.includes(field[1]) || fields.has(field[1]) || field[2] !== field[2].trim()) {
      throw Error("The reply has extra or incomplete text. Review the original message with the buyer.");
    }
    fields.set(field[1], field[2]);
  }
  const name = fields.get("Buyer"), po = fields.get("PO");
  if (!name || /^your name$/i.test(name) || name.length > 100 || po === "Your reference" || (po && po.length > 100)) throw Error("Check the buyer’s name and PO with the customer.");
  const reply: BuyerReply = {quote, decision, name, po, choice:option.choice, text};
  if (decision === "accept") return reply;
  const qty = fields.get("Quantity"), price = fields.get("Unit price"), ship = fields.get("Ship date"), message = fields.get("Request");
  const items = replyLines(quote, option.choice);
  if (qty || price) {
    if (items.length !== 1 ||
      (qty && (!/^\d{1,9}(?:\.\d{1,4})?$/.test(qty) || Number(qty) <= 0)) ||
      (price && (!/^\d{1,10}(?:\.\d{1,2})?$/.test(price) || Number(price) <= 0))) {
      throw Error("Check the new quantity or target price with the buyer.");
    }
  }
  if (ship && (!/^\d{4}-\d{2}-\d{2}$/.test(ship) || !Number.isFinite(Date.parse(ship)) ||
    new Date(ship).toISOString().slice(0,10) !== ship)) throw Error("Check the requested date with the buyer.");
  if (!(qty || price || ship || message) || (message && message.length > 800)) throw Error("Ask which terms the buyer wants to change.");
  return {...reply, qty, price, ship, message};
}

export function describeReply(reply: BuyerReply) {
  const { quote, name, choice, ship, qty, price, message } = reply;
  const original = replyLines(quote, choice)[0];
  return [name + " · " + quote.id, choice && "Based on " + choice + " " + (original?.unit || "ea"),
    qty && qty + " " + original?.unit, price && (quote.currency || "USD") + " " + price + " each",
    ship && "Ship " + ship, message].filter(Boolean).join(" · ");
}

export function proposedEntries(reply: BuyerReply): QuoteEntry[] {
  return replyLines(reply.quote, reply.choice).map((line,i) => ({
    part: line.item_id ?? "", unit:line.unit, description:line.description,
    quantity: i === 0 && reply.qty ? reply.qty : line.qty,
    price: i === 0 && reply.price ? reply.price : Number(line.unit_price).toFixed(2),
    cost: String(line.configuration_json?.estimated_unit_cost ?? ""),
  }));
}

type Raw = Record<string,unknown>;

export function sampleRevision(quotes: Raw[], reply: BuyerReply, draft: Raw) {
  const source = quotes.find(q => q.id === reply.quote.id);
  if (!source || source.status !== "sent" || source.offer_key !== reply.quote.offerKey ||
      source.customer_id !== draft.customer_id || source.superseded_by_quote_id) {
    throw Error("The quote changed. Open the latest offer.");
  }
  const base = reply.quote.id.replace(/-R[1-9]\d*$/, "");
  let rev = Number(/-R([1-9]\d*)$/.exec(reply.quote.id)?.[1] || 1) + 1;
  const next = () => base + "-R" + rev;
  while (quotes.some(q => q.id === next())) rev++;
  const id = next();
  const revision = { ...draft, id, previous_quote_id:source.id, customer_request:describeReply(reply) };
  const superseded = { ...source, status:"declined", lifecycle_status:"superseded", superseded_by_quote_id:id };
  return { quote:revision, quotes:[revision, ...quotes.map(q => q === source ? superseded : q)] };
}
