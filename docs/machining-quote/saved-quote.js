import { keptOf } from "../studios.js";

const actions = document.querySelector(".tour-intro .actions");
const start = actions?.querySelector(".button");
const shown = new Map();

/** Lists the quotes this device keeps from the sample machine shop, newest first, before the sample start. */
async function refreshSavedQuotes() {
  if (!start) return;
  const quotes = new Map();
  for (const record of (await keptOf("machining-quote")).sort((a, b) => String(b.updatedAt).localeCompare(String(a.updatedAt)))) {
    const quote = record?.draft?.quote;
    if (/^QT-\d+(?:-R\d+)?$/.test(quote?.id ?? "") && !quotes.has(quote.id)) quotes.set(quote.id, record.draft.customer?.name);
  }
  for (const [id, link] of shown) {
    if (!quotes.has(id)) {
      link.remove();
      shown.delete(id);
    }
  }
  for (const [id, customer] of quotes) {
    if (shown.has(id)) continue;
    const link = document.createElement("a");
    link.className = "button";
    link.href = "../try/?studio=sales&sample=sunpulse-telemetry#operations/quotes/" + id;
    link.textContent = "Reopen " + id + (customer ? " for " + customer : "");
    shown.set(id, link);
    start.before(link);
  }
  start.className = quotes.size ? "text-link" : "button";
}

refreshSavedQuotes();
addEventListener("pageshow", refreshSavedQuotes);
document.addEventListener("visibilitychange", () => {
  if (document.visibilityState === "visible") refreshSavedQuotes();
});
