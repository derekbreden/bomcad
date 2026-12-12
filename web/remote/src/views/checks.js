// Checks Workspace: summary count pills, Run All Checks, live checks.changed updates,
// plain-English results, and tap-to-inspect jumping straight to evidence_view.

import { cleanParams, formatTimestamp, normalizeChecks } from "../api.js";
import { h, clear, icon } from "../dom.js";

const STATE_META = {
  fail: { label: "Fail", tone: "bad" },
  measuring: { label: "Measuring", tone: "warn" },
  unmeasured: { label: "Unmeasured", tone: "muted" },
  pass: { label: "Pass", tone: "good" },
};

export function createChecksView(ctx) {
  const root = h("section", { class: "bc-workspace bc-checks", "aria-label": "Checks" });

  let currentProject = null;
  let data = { checks: [], counts: { total: 0, pass: 0, fail: 0, measuring: 0, unmeasured: 0 } };
  let activeFilter = "all";
  let runningAll = false;

  const btnRunAll = h(
    "button",
    {
      class: "bc-btn bc-btn--primary bc-btn--sm",
      type: "button",
      onClick: () => runChecks(null),
    },
    icon("refresh", 14),
    "Run All Checks",
  );

  const filterBar = h("div", { class: "bc-pill-strip", role: "tablist", "aria-label": "Filter checks by status" });

  const header = h(
    "div",
    { class: "bc-ws-header" },
    h(
      "div",
      { class: "bc-ws-title-row" },
      h("h1", { class: "bc-ws-title" }, "Checks"),
      h("div", { class: "bc-ws-actions" }, btnRunAll),
    ),
    filterBar,
  );

  const body = h("div", { class: "bc-ws-scroll bc-checks-body" });
  root.append(header, body);

  function renderFilters() {
    clear(filterBar);
    const c = data.counts;
    const pills = [
      { id: "all", label: "All", count: c.total, tone: "default" },
      { id: "fail", label: "Fail", count: c.fail, tone: "bad" },
      { id: "measuring", label: "Measuring", count: c.measuring, tone: "warn" },
      { id: "unmeasured", label: "Unmeasured", count: c.unmeasured, tone: "muted" },
      { id: "pass", label: "Pass", count: c.pass, tone: "good" },
    ];
    for (const p of pills) {
      if (p.id !== "all" && p.count === 0 && activeFilter !== p.id) continue;
      filterBar.appendChild(
        h(
          "button",
          {
            class: `bc-pill-tab ${activeFilter === p.id ? "is-active" : ""}`,
            type: "button",
            role: "tab",
            "aria-selected": String(activeFilter === p.id),
            onClick: () => {
              activeFilter = p.id;
              renderFilters();
              renderList();
            },
          },
          p.id !== "all" ? h("span", { class: `bc-dot bc-dot--${p.tone}` }) : null,
          p.label,
          h("span", { class: "bc-tab-count bc-num" }, String(p.count)),
        ),
      );
    }
  }

  function renderList() {
    clear(body);
    const items = data.checks.filter((c) => activeFilter === "all" || c.state === activeFilter);
    if (!items.length) {
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("check", 28, "bc-empty-icon"),
          h("h2", null, data.checks.length ? "No checks in this status" : "No checks defined"),
          h(
            "p",
            null,
            data.checks.length
              ? "Switch the status filter above to see the rest of your checks."
              : "Add rules, fits, or sliced prints to this project to run automated checks.",
          ),
        ),
      );
      return;
    }

    const listEl = h("div", { class: "bc-check-list" });
    for (const check of items) {
      const meta = STATE_META[check.state] || STATE_META.unmeasured;
      const evidenceStrings =
        Array.isArray(check.evidence) && check.evidence.every((e) => typeof e === "string")
          ? check.evidence
          : [];

      const card = h(
        "article",
        { class: `bc-check-card bc-check-card--${meta.tone}` },
        h(
          "div",
          { class: "bc-check-head" },
          h(
            "div",
            { class: "bc-check-title-wrap" },
            h("span", { class: `bc-status-badge bc-status-badge--${meta.tone}` }, meta.label),
            h("h2", { class: "bc-check-title" }, check.title),
            h("span", { class: "bc-kind-pill" }, check.kind),
          ),
          h(
            "div",
            { class: "bc-check-actions" },
            check.evidenceView
              ? h(
                  "button",
                  {
                    class: "bc-btn bc-btn--sm",
                    type: "button",
                    onClick: () => ctx.navigate(check.evidenceView),
                  },
                  "Inspect",
                  icon("chevronRight", 13),
                )
              : null,
            h(
              "button",
              {
                class: "bc-icon-btn bc-icon-btn--sm",
                type: "button",
                title: "Re-run this check",
                disabled: runningAll,
                onClick: () => runChecks(check.id),
              },
              icon("refresh", 14),
            ),
          ),
        ),
        h(
          "div",
          { class: "bc-check-body" },
          check.measured
            ? h("div", { class: "bc-check-measured" }, check.measured)
            : null,
          check.meant
            ? h("div", { class: "bc-check-meant" }, `Expected: ${check.meant}`)
            : null,
          check.reason
            ? h("div", { class: "bc-check-reason" }, check.reason)
            : null,
          check.next
            ? h("div", { class: "bc-check-next" }, check.next)
            : null,
          evidenceStrings.length
            ? h(
                "ul",
                { class: "bc-reasons-list" },
                ...evidenceStrings.slice(0, 6).map((line) => h("li", null, line)),
                evidenceStrings.length > 6
                  ? h("li", { class: "bc-soft" }, `…and ${evidenceStrings.length - 6} more`)
                  : null,
              )
            : null,
        ),
        check.at
          ? h("div", { class: "bc-check-foot bc-num" }, `Measured ${formatTimestamp(check.at)}`)
          : null,
      );
      listEl.appendChild(card);
    }
    body.appendChild(listEl);
  }

  async function runChecks(checkId) {
    if (!currentProject || runningAll) return;
    runningAll = true;
    btnRunAll.disabled = true;
    btnRunAll.textContent = checkId ? "Running…" : "Running all…";
    try {
      const res = await ctx.tunnel.call("check.run", cleanParams({ project: currentProject, id: checkId }));
      if (checkId) {
        // Reload full list to keep counts and untouched checks consistent
        await load(currentProject, { force: true });
      } else {
        data = normalizeChecks(res);
        ctx.onChecksUpdated?.(data);
        renderFilters();
        renderList();
      }
      ctx.toast(checkId ? "Check updated" : "All checks complete", "good");
    } catch (err) {
      ctx.toast(`Check run failed: ${err?.message || err}`, "bad");
    } finally {
      runningAll = false;
      btnRunAll.disabled = false;
      clear(btnRunAll);
      btnRunAll.append(icon("refresh", 14), "Run All Checks");
    }
  }

  async function load(project, { checksData = null, force = false } = {}) {
    currentProject = project;
    if (!project) {
      data = { checks: [], counts: { total: 0, pass: 0, fail: 0, measuring: 0, unmeasured: 0 } };
      renderFilters();
      renderList();
      return;
    }
    if (checksData && !force) {
      data = checksData;
      renderFilters();
      renderList();
      return;
    }
    clear(body);
    body.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Loading checks…"),
    );
    try {
      const res = await ctx.tunnel.call("checks.list", cleanParams({ project }));
      data = normalizeChecks(res);
      ctx.onChecksUpdated?.(data);
      renderFilters();
      renderList();
    } catch (err) {
      clear(body);
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          h("h2", null, "Could not load checks"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  return { el: root, load };
}
