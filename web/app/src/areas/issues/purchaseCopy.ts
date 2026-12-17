import type { IssueRecord } from "../../api/issuesClient";
import { cents, cost, currencies, currentApproval, maxCents, total, type Offer } from "./purchase";

export type PurchaseCopyAudience = "supplier" | "internal";

function purchaseDocument(name: string, responsive: boolean) {
  const page = document.implementation.createHTMLDocument(name);
  page.documentElement.lang = "en";
  const encoding = page.createElement("meta");
  encoding.setAttribute("charset", "utf-8");
  page.head.prepend(encoding);
  if (responsive) {
    const viewport = page.createElement("meta");
    viewport.name = "viewport";
    viewport.content = "width=device-width, initial-scale=1";
    page.head.append(viewport);
  }
  const style = page.createElement("style");
  style.textContent = [
    "@page{margin:20mm}body{max-width:660px;margin:6vw auto;padding:0 18px;color:#182e35;font:16px/1.45 system-ui,sans-serif;overflow-wrap:anywhere}",
    "header,footer{color:#486269;font-size:14px}header{border-bottom:3px solid #245d54;padding-bottom:12px}",
    "h1{font-size:28px;line-height:1.15;margin:28px 0}h2{font-size:20px;margin-bottom:5px}",
    "p{margin:4px 0 16px;white-space:pre-wrap}section{display:flex;justify-content:space-between;gap:16px;padding:12px 0;border-bottom:1px solid #c8d3d2}",
    "section:last-of-type{font-size:22px;font-weight:650;color:#14564d}footer{border-top:1px solid #c8d3d2;margin-top:40px;padding-top:12px}",
    ...(responsive ? [
      "section{align-items:baseline;flex-wrap:wrap;row-gap:4px}",
      "section span{flex:1 1 8em;min-width:0}",
      "section strong{flex:none;margin-inline-start:auto;white-space:nowrap}",
    ] : []),
    "@media print{body{margin:0;padding:0}}",
  ].join("");
  page.head.append(style);
  const line = (tag: string, text: string, parent: HTMLElement = page.body) => {
    const element = page.createElement(tag);
    element.textContent = text;
    parent.append(element);
    return element;
  };
  const row = (name: string, amount: string) => {
    const section = line("section", "");
    line("span", name, section);
    line("strong", amount, section);
  };
  return {line, row, html: () => "<!doctype html>" + page.documentElement.outerHTML};
}

export function purchaseCopy(current: IssueRecord, seen: IssueRecord, example: boolean, audience: PurchaseCopyAudience = "supplier"): string | null {
  const signed = currentApproval(current);
  if (!signed || current.id !== seen.id || current.company !== seen.company || current.key !== seen.key ||
    current.version !== seen.version || currentApproval(seen)?.at !== signed.at) return null;
  const { offer } = signed;
  const internal = audience === "internal";
  const title = internal ? "Internal purchase decision" : "Purchase approval";
  const {line, row, html} = purchaseDocument(current.key + " · " + title, internal);
  line("header", (example ? "Sample · " : "") + title + " · " + current.company + " · " + current.key + " · Request " + signed.revision);
  line("h1", signed.title);
  line("h2", offer.supplier + " · " + offer.quote);
  line("p", offer.terms);
  row("Price", cost(offer, offer.price_cents));
  if (offer.extras_cents > 0) row("Additional costs", cost(offer, offer.extras_cents));
  row("Approved total · " + offer.currency, cost(offer));
  line("h2", "Approved by " + signed.by);
  line("p", new Date(signed.at).toUTCString());
  if (internal) {
    line("h2", offer.account);
    if (signed.balance != null) {
      row("Available before approval", cost(offer, signed.balance));
      row("Available after approval", cost(offer, signed.balance - total(offer)));
    }
    line("h2", "Reason for approving");
    line("p", signed.note);
  } else {
    line("footer", "Approval applies only to these terms. Confirm the current request in Bomcad before placing an order.");
  }
  return html();
}

const decisionTitle = " · Internal purchase decision";
const decisionDate = "Internal purchase decision · ";
const earlierQuote = "Revises quote · ";
export const localDecisionActions = ["Approve", "Hold for review", "Decline"];
export const purchaseDecisionMaxBytes = 32_768;

function purchaseBasename(quote: string) {
  const reference = quote.replace(/[^\p{L}\p{N} -]+/gu, "-").trim().slice(0, 60);
  return ["Purchase decision", reference].filter(Boolean).join(" - ");
}

export function localPurchaseFilename(quote: string, previous: { quote: string; filename: string } | null) {
  const base = purchaseBasename(quote);
  const filename = base + ".html";
  if (!previous) return filename;
  const fold = (name: string) => name.normalize("NFKC").toLowerCase();
  const priorFile = fold(previous.filename);
  if (fold(base) !== fold(purchaseBasename(previous.quote)) && fold(filename) !== priorFile) return filename;
  const revised = base + " - revised";
  const foldedRevised = fold(revised);
  const priorSuffix = priorFile.startsWith(foldedRevised) ? priorFile.slice(foldedRevised.length) : "";
  const revision = /^(?: ([1-9][0-9]{0,5}))?\.html?$/.exec(priorSuffix);
  return revised + (revision ? " " + (Number(revision[1] ?? 1) + 1) : "") + ".html";
}

export function localPurchaseCopy(
  title: string, offer: Offer, available: number, decision: string, reason: string, priorQuote = "",
) {
  const {line, row, html} = purchaseDocument(offer.quote + decisionTitle, true);
  line("header", decisionDate + new Date().toLocaleDateString());
  line("h1", title);
  line("h2", offer.supplier + " · " + offer.quote);
  if (offer.terms) line("p", offer.terms);
  row("Quoted price", cost(offer, offer.price_cents));
  if (offer.extras_cents > 0) row("Additional costs", cost(offer, offer.extras_cents));
  row("Quote total · " + offer.currency, cost(offer));
  const difference = available - total(offer);
  line("h2", offer.account || "Budget");
  row("Available before purchase", cost(offer, available));
  row(difference < 0 ? "Over budget" : "Would remain after purchase", cost(offer, Math.abs(difference)));
  line("h2", decision);
  line("p", reason);
  if (priorQuote) line("footer", earlierQuote + priorQuote);
  return html();
}

function plainText(element: Element | undefined, tag: string, length: number) {
  if (element?.localName !== tag || element.children.length) return "";
  const text = element.textContent ?? "";
  return text && text.length <= length && text.trim() === text ? text : "";
}

function savedMoney(section: Element | undefined, label: string, offer: Offer) {
  if (section?.localName !== "section" || section.children.length !== 2 ||
    plainText(section.children[0], "span", 48) !== label) return null;
  const displayed = plainText(section.children[1], "strong", 36);
  const number = /[0-9][0-9,]*\.[0-9]{2}$/.exec(displayed)?.[0];
  const amount = number ? cents(number) : null;
  return amount !== null && cost(offer, amount) === displayed ? amount : null;
}

export function readLocalPurchaseCopy(source: string) {
  if (source.length > purchaseDecisionMaxBytes) return null;
  // The template remains inert. Only bounded text and verified amounts leave it.
  const template = document.createElement("template");
  template.innerHTML = source;
  const nodes = [...template.content.children];
  if (nodes.slice(0, 4).map(node => node.localName).join(" ") !== "meta title meta style") return null;
  const reference = plainText(nodes[1], "title", 150);
  const date = plainText(nodes[4], "header", 72);
  const title = plainText(nodes[5], "h1", 120);
  if (!reference.endsWith(decisionTitle) || !date.startsWith(decisionDate) ||
    !date.slice(decisionDate.length) || !title) return null;
  const quote = reference.slice(0, -decisionTitle.length);
  const supplierAndQuote = plainText(nodes[6], "h2", 303);
  const quoteSuffix = " · " + quote;
  const supplier = supplierAndQuote.endsWith(quoteSuffix) ? supplierAndQuote.slice(0, -quoteSuffix.length) : "";
  if (!quote || quote.length > 120 || quote.trim() !== quote ||
    !supplier || supplier.length > 180 || supplier.trim() !== supplier) return null;

  let index = 7;
  const priceRow = nodes[index++];
  const extrasRow = nodes[index]?.children[0]?.textContent === "Additional costs" ? nodes[index++] : undefined;
  const totalRow = nodes[index++];
  const totalLabel = plainText(totalRow?.children[0], "span", 48);
  const currency = currencies.find(code => totalLabel === "Quote total · " + code);
  if (!currency || plainText(nodes[index++], "h2", 6) !== "Budget") return null;
  const budgetRow = nodes[index++];
  const balanceRow = nodes[index++];
  const decision = plainText(nodes[index++], "h2", 20);
  const reason = plainText(nodes[index++], "p", 2000);
  if (!localDecisionActions.includes(decision) || !reason) return null;
  const revisedFrom = nodes.length > index ? plainText(nodes[index++], "footer", 140) : null;
  if (nodes.length !== index || (revisedFrom !== null && !revisedFrom.startsWith(earlierQuote))) return null;

  const offer: Offer = {supplier, quote, currency, account: "", terms: "", price_cents: 0, extras_cents: 0};
  const price = savedMoney(priceRow, "Quoted price", offer);
  const extras = extrasRow ? savedMoney(extrasRow, "Additional costs", offer) : 0;
  const quoted = savedMoney(totalRow, totalLabel, offer);
  const available = savedMoney(budgetRow, "Available before purchase", offer);
  if (price === null || price <= 0 || extras === null || quoted === null ||
    price + extras > maxCents || price + extras !== quoted || available === null) return null;
  const balance = available - quoted;
  if (savedMoney(balanceRow, balance < 0 ? "Over budget" : "Would remain after purchase", offer) !== Math.abs(balance)) return null;
  return {title, supplier, quote, currency, available: (available / 100).toFixed(2)};
}
