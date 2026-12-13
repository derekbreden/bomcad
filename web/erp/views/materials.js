import { esc } from "../lib/format.js";
import { emptyState, errorBanner } from "../lib/ui.js";

const MAX_BUILDS = 1_000_000;
const number = new Intl.NumberFormat("en-US", { maximumFractionDigits: 6 });
const groups = ["Make", "Buy", "Assemblies", "Tools", "Other"];

function group(row) {
  if (row.kind === "made") return "Make";
  if (row.kind === "bought") return "Buy";
  if (row.kind === "tool") return "Tools";
  return row.assembly || row.kind === "assembly" ? "Assemblies" : "Other";
}

function units(amount, unit) {
  if (amount == null) return "—";
  const label = unit === "pieces" && amount === 1 ? "piece" : unit;
  return number.format(amount) + (label && label !== "ea" ? ` ${label}` : "");
}

function prices(currency) {
  const format = currency && /^[A-Z]{3}$/.test(currency)
    ? { style: "currency", currency }
    : { minimumFractionDigits: 2, maximumFractionDigits: 2 };
  const total = new Intl.NumberFormat("en-US", format);
  const unit = new Intl.NumberFormat("en-US", { ...format, maximumFractionDigits: 6 });
  return {
    total: (amount) => amount == null ? "—" : total.format(amount),
    unit: (amount) => amount == null ? "—" : unit.format(amount),
  };
}

function summary(plan, price) {
  const known = plan.cost ?? plan.known_cost;
  const missing = plan.rows.filter((row) => row.net_need > 0 && row.available == null).length;
  const short = plan.rows.filter((row) => row.shortage > 0).length;
  const details = [
    plan.unpriced > 0 ? `${number.format(plan.unpriced)} unpriced` : "",
    known != null && !plan.currency ? "Currency not set" : "",
    "Excludes labor",
  ].filter(Boolean).join(" · ");
  const stockNotes = [
    short > 0 ? `${number.format(short)} ${short === 1 ? "item" : "items"} short` : "",
    missing > 0 ? `${number.format(missing)} ${missing === 1 ? "balance" : "balances"} unknown` : "",
    plan.rows.some((row) => row.estimated) ? "Includes estimates" : "",
  ].filter(Boolean).join(" · ");
  return `
    <div>
      <span>${plan.cost == null && known != null ? "Priced materials" : "Material cost"}</span>
      <strong>${known == null ? "Unknown" : esc(price.total(known))}</strong>
      <small>${esc(details)}</small>
    </div>
    <div>
      <span>Recorded stock covers</span>
      <strong>${plan.buildable == null ? "Unknown" : `${number.format(plan.buildable)}${plan.buildable === MAX_BUILDS ? "+" : ""} ${plan.buildable === 1 ? "build" : "builds"}`}</strong>
      <small class="${short ? "text-warn" : ""}">${esc(stockNotes || (plan.buildable == null ? "No balances recorded" : "On hand after reservations"))}</small>
    </div>`;
}

function breakdown(plan, price, stock, query, shortagesOnly) {
  const match = query.toLocaleLowerCase().trim();
  const rows = plan.rows.filter((row) =>
    (!stock || !shortagesOnly || row.shortage > 0) &&
    [row.part, row.name, group(row), row.supplier].some((value) => value?.toLocaleLowerCase().includes(match))
  );
  if (!rows.length) return emptyState(match ? "No matching materials" : "No recorded shortages");
  const headers = stock ? ["Needed", "Available", "On order", "Short"] : ["Needed", "Unit cost", "Cost"];
  function cell(index, value, note = "", warning = false) {
    return `<td class="${warning ? "text-warn" : ""}" data-label="${headers[index]}">
      ${esc(value)}${note ? `<small>${esc(note)}</small>` : ""}
    </td>`;
  }
  function item(row) {
    const detail = [
      row.part, row.supplier,
      row.lead_days == null ? "" : `${number.format(row.lead_days)} ${row.lead_days === 1 ? "day" : "days"}`,
    ].filter(Boolean).join(" · ");
    const qty = (amount) => units(amount, row.unit);
    return `<tr class="materials-item" data-material-part="${esc(row.part)}">
      <th scope="row">
        <button type="button" aria-label="Open ${esc(row.name || row.part)} in CAD" title="Open in CAD">
          <span>${esc(row.name || row.part)}</span><small>${esc(detail)}</small>
        </button>
      </th>
      ${stock
        ? cell(0, qty(row.net_need), row.need !== row.net_need ? `${qty(row.need)} before stock` : "") +
          cell(1, qty(row.available), row.estimated ? "Estimated" : "") +
          cell(2, qty(row.on_order)) +
          cell(3, qty(row.shortage), "", row.shortage > 0)
        : cell(0, qty(row.need)) +
          cell(1, price.unit(row.unit_cost)) +
          cell(2, row.cost == null && !row.assembly ? "Unpriced" : price.total(row.cost))}
    </tr>`;
  }
  return `<table class="materials-table ${stock ? "materials-stock" : ""}" aria-label="${stock ? "Stock" : "Parts"} for ${number.format(plan.quantity)} ${plan.quantity === 1 ? "build" : "builds"}">
    <thead><tr><th scope="col">Part</th>${headers.map((label) => `<th scope="col">${label}</th>`).join("")}</tr></thead>
    ${groups.map((title) => {
      const items = rows.filter((row) => group(row) === title);
      return items.length ? `<tbody>
        <tr class="materials-group"><th scope="rowgroup" colspan="${headers.length + 1}">${title} <span>${number.format(items.length)}</span></th></tr>
        ${items.map(item).join("")}
      </tbody>` : "";
    }).join("")}
  </table>`;
}

export async function renderMaterials(host, ctx, isStale, part, openPart) {
  if (isStale()) return;
  if (!part?.id || part.bom?.length === 0) {
    host.innerHTML = emptyState("No components to plan", "Choose a part with a bill of materials.");
    return;
  }
  host.innerHTML = `
    <section class="materials-plan">
      <div class="materials-summary">
        <form id="materials-build">
          <label for="materials-quantity">Build quantity</label>
          <div class="materials-stepper">
            <button type="button" id="materials-less" aria-label="Decrease quantity" disabled>−</button>
            <input id="materials-quantity" type="number" inputmode="numeric" min="1" max="${MAX_BUILDS}" step="1" value="1" required>
            <button type="button" id="materials-more" aria-label="Increase quantity">+</button>
          </div>
        </form>
        <div id="materials-facts" aria-live="polite"></div>
      </div>
      <div id="materials-status" role="status"></div>
      <div id="materials-report" hidden>
        <div class="materials-toolbar">
          <div class="materials-picker" id="materials-picker" role="group" aria-label="Show materials">
            <button type="button" id="materials-parts" aria-pressed="true">Parts</button>
            <button type="button" id="materials-stock" aria-pressed="false">Stock</button>
          </div>
          <label id="materials-short-filter" hidden><input type="checkbox" id="materials-short"> Shortages only</label>
          <input type="search" id="materials-search" aria-label="Find material" placeholder="Find material">
        </div>
        <p id="materials-note"></p>
        <div id="materials-results"></div>
      </div>
    </section>`;

  const get = (name) => host.querySelector(`#materials-${name}`);
  const quantity = get("quantity");
  const report = get("report");
  const results = get("results");
  const facts = get("facts");
  const status = get("status");
  let plan, price, controller;
  let stock = false;
  let disposed = false;
  const stale = () => disposed || isStale();

  function showRows() {
    if (stale() || !plan) return;
    get("parts").setAttribute("aria-pressed", String(!stock));
    get("stock").setAttribute("aria-pressed", String(stock));
    get("short-filter").hidden = !stock;
    get("note").textContent = stock
      ? "Needed accounts for assemblies on hand. Available excludes reservations and incoming orders. A dash means no balance was recorded."
      : "Quantities and prices cover the whole build before using stock. Assembly prices include only their direct cost.";
    results.innerHTML = breakdown(plan, price, stock, get("search").value, get("short").checked);
  }

  async function load() {
    if (stale()) return;
    const n = Number(quantity.value);
    const valid = Number.isSafeInteger(n) && n >= 1 && n <= MAX_BUILDS;
    get("less").disabled = !valid || n === 1;
    get("more").disabled = !valid || n === MAX_BUILDS;
    controller?.abort();
    plan = null;
    report.hidden = true;
    facts.innerHTML = "";
    if (!valid) {
      status.textContent = "Enter a whole number from 1 to 1,000,000.";
      return;
    }
    controller = new AbortController();
    const { signal } = controller;
    status.textContent = "Reading materials…";
    try {
      const data = await ctx.api.get("/api/engineering/materials", { part: part.id, quantity: n }, { signal });
      if (signal.aborted || stale()) return;
      if (data?.part !== part.id || data.quantity !== n || !Array.isArray(data.rows)) {
        throw new Error("The plan does not match the selected part and quantity.");
      }
      if (!data.rows.length) {
        status.textContent = "No components are listed for this part.";
        return;
      }
      plan = data;
      price = prices(plan.currency);
      status.textContent = "";
      facts.innerHTML = summary(plan, price);
      const hasStock = plan.buildable != null || plan.rows.some((row) => row.available != null || row.on_order != null);
      get("picker").hidden = !hasStock;
      if (!hasStock) stock = false;
      report.hidden = false;
      showRows();
    } catch (error) {
      if (signal.aborted || stale()) return;
      status.innerHTML = errorBanner(error, { context: "Could not load materials" }) +
        '<button type="button" id="materials-retry" class="btn">Try again</button>';
      get("retry").addEventListener("click", load);
    }
  }

  get("build").addEventListener("submit", (event) => { event.preventDefault(); return load(); });
  quantity.addEventListener("input", load);
  function adjust(delta) {
    quantity.value = String(Number(quantity.value) + delta);
    return load();
  }
  get("less").addEventListener("click", () => adjust(-1));
  get("more").addEventListener("click", () => adjust(1));
  get("parts").addEventListener("click", () => { stock = false; showRows(); });
  get("stock").addEventListener("click", () => { stock = true; showRows(); });
  get("search").addEventListener("input", showRows);
  get("short").addEventListener("change", showRows);
  results.addEventListener("click", (event) => {
    const id = event.target.closest("[data-material-part]")?.dataset.materialPart;
    if (!stale() && plan?.rows.some((row) => row.part === id)) openPart(id);
  });
  await load();
  return () => { disposed = true; controller?.abort(); };
}
