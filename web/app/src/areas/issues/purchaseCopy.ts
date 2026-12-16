import type { IssueRecord } from "../../api/issuesClient";
import { cost, currentApproval } from "./purchase";

export function purchaseCopy(current: IssueRecord, seen: IssueRecord, example: boolean): string | null {
  const signed = currentApproval(current);
  if (!signed || current.id !== seen.id || current.company !== seen.company || current.key !== seen.key ||
    current.version !== seen.version || currentApproval(seen)?.at !== signed.at) return null;
  const { offer } = signed;
  const page = document.implementation.createHTMLDocument(current.key + " · Purchase approval");
  page.documentElement.lang = "en";
  const encoding = page.createElement("meta");
  encoding.setAttribute("charset", "utf-8");
  page.head.prepend(encoding);
  const style = page.createElement("style");
  style.textContent = [
    "@page{margin:20mm}body{max-width:660px;margin:6vw auto;padding:0 18px;color:#182e35;font:16px/1.45 system-ui,sans-serif;overflow-wrap:anywhere}",
    "header,footer{color:#486269;font-size:14px}header{border-bottom:3px solid #245d54;padding-bottom:12px}",
    "h1{font-size:28px;line-height:1.15;margin:28px 0}h2{font-size:20px;margin-bottom:5px}",
    "p{margin:4px 0 16px;white-space:pre-wrap}section{display:flex;justify-content:space-between;gap:16px;padding:12px 0;border-bottom:1px solid #c8d3d2}",
    "section:last-of-type{font-size:22px;font-weight:650;color:#14564d}footer{border-top:1px solid #c8d3d2;margin-top:40px;padding-top:12px}",
    "@media print{body{margin:0;padding:0}}",
  ].join("");
  page.head.append(style);
  const line = (tag: string, text: string, parent: HTMLElement = page.body) => {
    const element = page.createElement(tag);
    element.textContent = text;
    parent.append(element);
    return element;
  };
  line("header", (example ? "Sample · " : "") + "Purchase approval · " + current.company + " · " + current.key + " · Request " + signed.revision);
  line("h1", signed.title);
  line("h2", offer.supplier + " · " + offer.quote);
  line("p", offer.terms);
  const row = (name: string, amount: string) => {
    const section = line("section", "");
    line("span", name, section);
    line("strong", amount, section);
  };
  row("Price", cost(offer, offer.price_cents));
  if (offer.extras_cents > 0) row("Additional costs", cost(offer, offer.extras_cents));
  row("Approved total · " + offer.currency, cost(offer));
  line("h2", "Approved by " + signed.by);
  line("p", new Date(signed.at).toUTCString());
  line("footer", "Approval applies only to these terms. Confirm the current request in Bomcad before placing an order.");
  return "<!doctype html>" + page.documentElement.outerHTML;
}
