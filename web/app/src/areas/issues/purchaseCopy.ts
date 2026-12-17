import type { IssueRecord } from "../../api/issuesClient";
import { cost, currentApproval, total, type Offer } from "./purchase";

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

export function localPurchaseCopy(title: string, offer: Offer, available: number, decision: string, reason: string) {
  const {line, row, html} = purchaseDocument(offer.quote + " · Internal purchase decision", true);
  line("header", "Internal purchase decision · " + new Date().toLocaleDateString());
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
  return html();
}
