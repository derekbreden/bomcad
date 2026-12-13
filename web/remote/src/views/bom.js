// BOM & Build Planner ("Materials") workspace:
// Assembly selector, interactive Quantity Stepper + quick chips (1×, 5×, 10×),
// summary metric cards, and tabbed tables (All Parts, Make, Buy, Stock & Shortages, Tools).

import {
  cleanParams,
  formatCurrency,
  formatMinutes,
  formatQty,
  normalizeBuildPlan,
} from "../api.js";
import { h, clear, icon } from "../dom.js";

const QUICK_QTYS = [1, 5, 10];
const TABS = [
  { id: "all", label: "All Parts" },
  { id: "make", label: "Make" },
  { id: "buy", label: "Buy" },
  { id: "stock", label: "Stock & Shortages" },
  { id: "tools", label: "Tools" },
];

export function createBomView(ctx) {
  const root = h("section", { class: "bc-workspace bc-bom", "aria-label": "Materials and Bill of Materials" });

  let currentProject = null;
  let selectedAssembly = null;
  let quantity = 1;
  let activeTab = "all";
  let plan = null;
  let loadSeq = 0;

  const assemblySelect = h("select", {
    class: "bc-select",
    "aria-label": "Choose assembly",
    onChange: () => {
      selectedAssembly = assemblySelect.value || null;
      fetchPlan();
    },
  });

  const qtyInput = h("input", {
    class: "bc-qty-input bc-num",
    type: "number",
    min: "1",
    max: "100000",
    value: "1",
    inputmode: "numeric",
    "aria-label": "Build quantity",
    onChange: () => setQuantity(Number(qtyInput.value) || 1),
  });

  const btnDec = h(
    "button",
    {
      class: "bc-step-btn",
      type: "button",
      "aria-label": "Decrease quantity",
      onClick: () => setQuantity(Math.max(1, quantity - 1)),
    },
    "−",
  );
  const btnInc = h(
    "button",
    {
      class: "bc-step-btn",
      type: "button",
      "aria-label": "Increase quantity",
      onClick: () => setQuantity(Math.min(100000, quantity + 1)),
    },
    "+",
  );

  const quickChips = h("div", { class: "bc-qty-chips" });
  const stepperRow = h(
    "div",
    { class: "bc-qty-controls" },
    h("div", { class: "bc-stepper" }, btnDec, qtyInput, btnInc),
    quickChips,
  );

  const header = h(
    "div",
    { class: "bc-ws-header" },
    h(
      "div",
      { class: "bc-ws-title-row" },
      h("h1", { class: "bc-ws-title" }, "Materials"),
      h("div", { class: "bc-ws-actions" }, assemblySelect),
    ),
    stepperRow,
  );

  const content = h("div", { class: "bc-ws-scroll bc-bom-body" });
  root.append(header, content);

  function renderQuickChips() {
    clear(quickChips);
    for (const q of QUICK_QTYS) {
      quickChips.appendChild(
        h(
          "button",
          {
            class: `bc-pill-tab bc-num ${quantity === q ? "is-active" : ""}`,
            type: "button",
            onClick: () => setQuantity(q),
          },
          `${q}×`,
        ),
      );
    }
  }

  function setQuantity(next) {
    const clamped = Math.max(1, Math.min(100000, Math.round(Number(next) || 1)));
    quantity = clamped;
    qtyInput.value = String(clamped);
    renderQuickChips();
    fetchPlan();
  }

  function populateAssemblies() {
    clear(assemblySelect);
    const list = plan?.assemblies || [];
    for (const a of list) {
      assemblySelect.appendChild(
        h("option", { value: a.id, selected: a.id === (selectedAssembly || plan?.id) }, a.name || a.id),
      );
    }
    assemblySelect.classList.toggle("hidden", list.length <= 1);
  }

  function renderPlan() {
    clear(content);
    if (!plan) {
      content.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("bom", 28, "bc-empty-icon"),
          h("h2", null, "No bill of materials"),
          h("p", null, "This project does not declare an assembly with a bill of materials yet."),
        ),
      );
      return;
    }

    // KPI metric cards
    const kpis = h(
      "div",
      { class: "bc-kpi-grid bc-kpi-grid--5" },
      kpiCard("Unit Cost", plan.unitUsd !== null ? formatCurrency(plan.unitUsd) : "—", "Per unit"),
      kpiCard("Build Total", plan.totalUsd !== null ? formatCurrency(plan.totalUsd) : "—", `For ${plan.quantity}× ${plan.name}`),
      kpiCard(
        "Labor Time",
        plan.totalMinutes !== null ? formatMinutes(plan.totalMinutes) : "—",
        plan.hourlyRate ? `${formatCurrency(plan.hourlyRate)}/hr` : "Estimated build time",
      ),
      kpiCard(
        "From Stock",
        plan.buildableFromStock !== null ? `${plan.buildableFromStock}×` : "—",
        plan.stock.length ? "Buildable on hand" : "No stock ledger",
      ),
      kpiCard(
        plan.shortageCount > 0 ? "Shortages" : "To Buy",
        plan.shortageCount > 0 ? `${plan.shortageCount} item${plan.shortageCount === 1 ? "" : "s"}` : `${plan.toBuyCount} item${plan.toBuyCount === 1 ? "" : "s"}`,
        plan.toBuyUsd !== null ? formatCurrency(plan.toBuyUsd) : plan.shortageCount > 0 ? "Needs reorder" : "Bought parts",
        plan.shortageCount > 0 ? "bad" : "default",
      ),
    );

    // Tab bar
    const tabBar = h("div", { class: "bc-pill-strip", role: "tablist", "aria-label": "Materials categories" });
    for (const t of TABS) {
      const count = countForTab(t.id);
      if (t.id === "stock" && plan.stock.length === 0) continue;
      tabBar.appendChild(
        h(
          "button",
          {
            class: `bc-pill-tab ${activeTab === t.id ? "is-active" : ""}`,
            type: "button",
            role: "tab",
            "aria-selected": String(activeTab === t.id),
            onClick: () => {
              activeTab = t.id;
              renderPlan();
            },
          },
          t.label,
          h("span", { class: "bc-tab-count bc-num" }, String(count)),
        ),
      );
    }

    const tableCard = h("div", { class: "bc-card" }, renderActiveTable());
    content.append(kpis, tabBar, tableCard);
  }

  function countForTab(tabId) {
    if (!plan) return 0;
    switch (tabId) {
      case "all":
        return plan.rows.length;
      case "make":
        return plan.rows.filter((r) => r.kind === "made").length;
      case "buy":
        return plan.rows.filter((r) => r.kind === "bought").length;
      case "tools":
        return plan.rows.filter((r) => r.kind === "tool").length;
      case "stock":
        return plan.stock.length;
      default:
        return 0;
    }
  }

  function renderActiveTable() {
    if (activeTab === "stock") {
      return renderStockTable();
    }
    let rows = plan.rows;
    if (activeTab === "make") rows = rows.filter((r) => r.kind === "made");
    else if (activeTab === "buy") rows = rows.filter((r) => r.kind === "bought");
    else if (activeTab === "tools") rows = rows.filter((r) => r.kind === "tool");

    if (!rows.length) {
      return h("div", { class: "bc-muted-empty bc-pad" }, "No parts in this category.");
    }

    const showCost = plan.totalUsd !== null;
    const showLabor = plan.totalMinutes !== null;

    return h(
      "div",
      { class: "bc-table-wrap" },
      h(
        "table",
        { class: "bc-table bc-table--interactive" },
        h(
          "thead",
          null,
          h(
            "tr",
            null,
            h("th", null, "Part"),
            h("th", null, "Kind"),
            h("th", { class: "is-num" }, "Qty"),
            showCost ? h("th", { class: "is-num" }, "Cost") : null,
            showLabor ? h("th", { class: "is-num" }, "Labor") : null,
          ),
        ),
        h(
          "tbody",
          null,
          ...rows.map((r) =>
            h(
              "tr",
              {
                class: r.view ? "is-clickable" : "",
                onClick: () => {
                  if (r.view) ctx.navigate(r.view);
                },
              },
              h(
                "td",
                null,
                h("div", { class: "bc-cell-main" }, r.name),
                h("div", { class: "bc-cell-sub bc-mono" }, r.id),
              ),
              h("td", null, h("span", { class: `bc-kind-pill bc-kind--${r.kind}` }, r.kind)),
              h("td", { class: "is-num bc-num" }, r.quantity !== null ? formatQty(r.quantity, r.unit) : "—"),
              showCost ? h("td", { class: "is-num bc-num" }, r.usd !== null ? formatCurrency(r.usd) : "—") : null,
              showLabor ? h("td", { class: "is-num bc-num" }, r.minutes !== null ? formatMinutes(r.minutes) : "—") : null,
            ),
          ),
        ),
      ),
    );
  }

  function renderStockTable() {
    // Show shortages first, then remaining items alphabetically
    const sorted = [...plan.stock].sort((a, b) => {
      const aShort = a.shortage !== null && a.shortage > 0 ? 0 : 1;
      const bShort = b.shortage !== null && b.shortage > 0 ? 0 : 1;
      if (aShort !== bShort) return aShort - bShort;
      return a.name.localeCompare(b.name);
    });

    if (!sorted.length) {
      return h("div", { class: "bc-muted-empty bc-pad" }, "No stock records found.");
    }

    return h(
      "div",
      { class: "bc-table-wrap" },
      h(
        "table",
        { class: "bc-table" },
        h(
          "thead",
          null,
          h(
            "tr",
            null,
            h("th", null, "Resource"),
            h("th", { class: "is-num" }, "On Hand"),
            h("th", { class: "is-num" }, "Needed"),
            h("th", { class: "is-num" }, "Shortage"),
            h("th", { class: "is-num" }, "On Order"),
          ),
        ),
        h(
          "tbody",
          null,
          ...sorted.map((s) => {
            const isShort = s.shortage !== null && s.shortage > 0;
            const isUnknown = s.available === null;
            return h(
              "tr",
              { class: isShort ? "is-shortage" : isUnknown ? "is-unknown-stock" : "" },
              h(
                "td",
                null,
                h("div", { class: "bc-cell-main" }, s.name),
                h(
                  "div",
                  { class: "bc-cell-sub" },
                  s.estimated ? h("span", { class: "bc-tag-warn" }, "Estimated") : null,
                  s.location ? h("span", null, s.location) : null,
                  s.url
                    ? h(
                        "a",
                        { href: s.url, target: "_blank", rel: "noopener noreferrer", class: "bc-ext-link" },
                        "Order ↗",
                      )
                    : null,
                ),
              ),
              h(
                "td",
                { class: "is-num bc-num" },
                s.available !== null ? formatQty(s.available, s.unit) : "Unknown",
              ),
              h(
                "td",
                { class: "is-num bc-num" },
                s.needed !== null ? formatQty(s.needed, s.unit) : "—",
              ),
              h(
                "td",
                { class: `is-num bc-num ${isShort ? "bc-text-bad" : ""}` },
                isShort ? `−${formatQty(s.shortage, s.unit)}` : s.needed !== null && !isUnknown ? "OK" : "—",
              ),
              h(
                "td",
                { class: "is-num bc-num" },
                s.incoming > 0 ? `+${formatQty(s.incoming, s.unit)}` : "—",
              ),
            );
          }),
        ),
      ),
    );
  }

  function kpiCard(label, value, sub = "", tone = "default") {
    return h(
      "div",
      { class: `bc-kpi bc-kpi--${tone}` },
      h("div", { class: "bc-kpi-label" }, label),
      h("div", { class: "bc-kpi-value bc-num" }, value),
      sub ? h("div", { class: "bc-kpi-sub" }, sub) : null,
    );
  }

  async function fetchPlan() {
    if (!currentProject) {
      plan = null;
      populateAssemblies();
      renderPlan();
      return;
    }
    const seq = ++loadSeq;
    clear(content);
    content.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Calculating build plan…"),
    );

    const params = cleanParams({
      project: currentProject,
      name: selectedAssembly,
      quantity,
    });

    try {
      const res = await ctx.tunnel.call("build.plan", params);
      if (seq !== loadSeq) return;
      plan = normalizeBuildPlan(res, false);
      if (plan?.id) selectedAssembly = plan.id;
      populateAssemblies();
      renderPlan();
    } catch {
      // Fallback to basic `bom` if `build.plan` fails
      try {
        const res = await ctx.tunnel.call("bom", params);
        if (seq !== loadSeq) return;
        plan = normalizeBuildPlan(res, true);
        if (plan?.id) selectedAssembly = plan.id;
        populateAssemblies();
        renderPlan();
      } catch (err) {
        if (seq !== loadSeq) return;
        plan = null;
        populateAssemblies();
        clear(content);
        content.appendChild(
          h(
            "div",
            { class: "bc-empty-state" },
            icon("bom", 28, "bc-empty-icon"),
            h("h2", null, "No bill of materials"),
            h("p", null, String(err?.message || err)),
          ),
        );
      }
    }
  }

  async function load(project, view = {}) {
    currentProject = project;
    selectedAssembly = view.name || selectedAssembly || null;
    quantity = Math.max(1, Number(view.quantity) || quantity || 1);
    qtyInput.value = String(quantity);
    renderQuickChips();
    await fetchPlan();
  }

  function getView() {
    const view = { view: "build", quantity };
    const id = selectedAssembly || plan?.id || null;
    if (id) view.name = id;
    return view;
  }

  return { el: root, load, getView };
}
