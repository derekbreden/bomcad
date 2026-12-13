// Collapsible Inspector Drawer (Desktop/Tablet) & Swipeable Bottom Sheet (Phone).
// Displays view.details / part.details sections, Versions & Compare list, and 3D Solids controls.

import {
  cleanParams,
  formatBytes,
  formatTimestamp,
} from "../api.js";
import { h, clear, icon, copyText } from "../dom.js";

export function createInspector(ctx) {
  let activeTab = "details"; // "details" | "versions" | "solids"
  let currentProject = null;
  let currentView = null;
  let detailsData = null;
  let versionsData = null;
  let solidsData = [];
  let loadSeq = 0;

  const titleEl = h("div", { class: "bc-insp-title" }, "Details");
  const subtitleEl = h("div", { class: "bc-insp-sub bc-mono" });
  const tabBar = h("div", { class: "bc-seg bc-insp-tabs", role: "tablist" });
  const bodyEl = h("div", { class: "bc-insp-body" });

  const handleBar = h(
    "div",
    { class: "bc-sheet-handle", title: "Drag or tap to resize" },
    h("span", { class: "bc-sheet-pill" }),
  );

  const btnClose = h(
    "button",
    {
      class: "bc-icon-btn bc-icon-btn--sm",
      type: "button",
      "aria-label": "Close Inspector",
      onClick: () => ctx.onClose?.(),
    },
    icon("close", 15),
  );

  const root = h(
    "aside",
    { class: "bc-inspector", "aria-label": "Inspector" },
    handleBar,
    h(
      "header",
      { class: "bc-insp-head" },
      h("div", { class: "bc-insp-head-text" }, titleEl, subtitleEl),
      btnClose,
    ),
    tabBar,
    bodyEl,
  );

  // Touch drag-to-close / expand on mobile bottom sheet handle
  let dragStartY = null;
  handleBar.addEventListener("pointerdown", (e) => {
    dragStartY = e.clientY;
  });
  handleBar.addEventListener("pointerup", (e) => {
    if (dragStartY === null) return;
    const dy = e.clientY - dragStartY;
    dragStartY = null;
    if (dy > 45) ctx.onClose?.();
    else if (dy < -30) root.classList.toggle("is-expanded", true);
    else root.classList.toggle("is-expanded");
  });

  function renderTabs() {
    clear(tabBar);
    const is3d = currentView?.view === "3d";
    const tabs = [{ id: "details", label: "Details" }];
    if (is3d && currentView?.name) {
      tabs.push({ id: "solids", label: `Solids (${solidsData.length})` });
      tabs.push({ id: "versions", label: "Versions" });
    }
    if (!tabs.some((t) => t.id === activeTab)) activeTab = "details";
    tabBar.classList.toggle("hidden", tabs.length < 2);
    for (const t of tabs) {
      tabBar.appendChild(
        h(
          "button",
          {
            class: `bc-seg-btn ${activeTab === t.id ? "is-active" : ""}`,
            type: "button",
            role: "tab",
            "aria-selected": String(activeTab === t.id),
            onClick: () => {
              activeTab = t.id;
              renderTabs();
              renderBody();
            },
          },
          t.label,
        ),
      );
    }
  }

  function renderBody() {
    clear(bodyEl);
    if (activeTab === "solids") {
      renderSolidsTab();
      return;
    }
    if (activeTab === "versions") {
      renderVersionsTab();
      return;
    }
    renderDetailsTab();
  }

  function resolvedRevisionPart() {
    if (typeof ctx.getRevisionPart === "function") return ctx.getRevisionPart();
    const name = detailsData?.item?.name || currentView?.name;
    if (!name || detailsData?.item?.kind === "file") return null;
    return { name };
  }

  function renderRevisionAction() {
    const part = resolvedRevisionPart();
    if (!part?.name || !ctx.canOpenRevisions?.()) return null;
    return h(
      "div",
      { class: "bc-insp-actions" },
      h(
        "button",
        {
          class: "bc-btn bc-btn--sm bc-btn--full bc-revisions-btn",
          type: "button",
          dataset: { action: "open-revisions", part: part.name },
          onClick: () => ctx.openRevisions?.(part.name),
        },
        icon("changes", 14),
        "Revision Requests…",
      ),
    );
  }

  function renderDetailsTab() {
    const revAction = renderRevisionAction();
    if (revAction) bodyEl.appendChild(revAction);

    if (!detailsData) {
      if (!revAction) {
        bodyEl.appendChild(
          h("div", { class: "bc-muted-empty bc-pad" }, "Select a part, model, fit, or check to inspect its details."),
        );
      }
      return;
    }

    const sections = Array.isArray(detailsData.sections) ? detailsData.sections : [];
    if (!sections.length) {
      if (!revAction) {
        bodyEl.appendChild(h("div", { class: "bc-muted-empty bc-pad" }, "No additional details."));
      }
      return;
    }

    for (const sec of sections) {
      const rowsEl = h("div", { class: "bc-kv-list" });
      for (const row of sec.rows || []) {
        rowsEl.appendChild(renderDetailRow(row));
      }
      bodyEl.appendChild(
        h(
          "section",
          { class: "bc-insp-section" },
          h("h3", { class: "bc-insp-sec-title" }, sec.title),
          rowsEl,
        ),
      );
    }
  }

  function renderDetailRow(row) {
    const labelEl = h("dt", { class: "bc-kv-label" }, row.label || "");
    const valEl = h("dd", { class: `bc-kv-val ${row.stale ? "is-stale" : ""}` });

    if (Array.isArray(row.links) && row.links.length) {
      const wrap = h("div", { class: "bc-link-chips" });
      for (const link of row.links) {
        wrap.appendChild(
          h(
            "button",
            {
              class: "bc-link-chip",
              type: "button",
              onClick: () => {
                if (link.view) ctx.navigate(link.view);
              },
            },
            link.title || "Open",
          ),
        );
      }
      valEl.appendChild(wrap);
      if (row.value) valEl.appendChild(h("span", { class: "bc-soft" }, ` ${row.value}`));
    } else if (row.copy) {
      valEl.append(
        h("pre", { class: "bc-kv-code-block" }, row.copy),
        h(
          "button",
          {
            class: "bc-btn bc-btn--sm",
            type: "button",
            onClick: async () => {
              const ok = await copyText(row.copy);
              ctx.toast(ok ? "Copied" : "Could not copy", ok ? "good" : "warn");
            },
          },
          icon("copy", 13),
          "Copy",
        ),
      );
    } else if (row.time) {
      const lead = row.lead ? `${row.lead} ` : "";
      valEl.classList.add("bc-num");
      valEl.textContent = `${lead}${formatTimestamp(row.time)}`;
    } else if (row.code) {
      valEl.classList.add("bc-mono");
      valEl.textContent = row.value || "";
    } else {
      valEl.textContent = row.value || "";
    }

    return h("dl", { class: "bc-kv-row" }, labelEl, valEl);
  }

  function renderSolidsTab() {
    if (!solidsData.length) {
      bodyEl.appendChild(h("div", { class: "bc-muted-empty bc-pad" }, "No solids loaded in 3D view."));
      return;
    }
    const actions = h(
      "div",
      { class: "bc-insp-toolbar" },
      h("span", { class: "bc-soft bc-num" }, `${solidsData.length} solid${solidsData.length === 1 ? "" : "s"}`),
      h(
        "button",
        {
          class: "bc-link-btn",
          type: "button",
          onClick: () => ctx.stage3d?.resetSolids(),
        },
        "Show all",
      ),
    );
    const list = h("div", { class: "bc-solids-list bc-solids-list--tall" });
    for (const s of solidsData) {
      list.appendChild(
        h(
          "div",
          { class: `bc-solid-row ${s.hidden ? "is-hidden" : ""} ${s.lit ? "is-lit" : ""}` },
          h(
            "button",
            {
              class: "bc-icon-btn bc-icon-btn--xs",
              type: "button",
              title: s.hidden ? "Show" : "Hide",
              onClick: () => ctx.stage3d?.toggleSolidHidden(s.index),
            },
            icon(s.hidden ? "eyeOff" : "eye", 14),
          ),
          h(
            "button",
            {
              class: "bc-solid-name",
              type: "button",
              onClick: () => ctx.stage3d?.highlightSolid(s.index),
            },
            s.name,
          ),
          h(
            "button",
            {
              class: "bc-chip-btn",
              type: "button",
              onClick: () => ctx.stage3d?.soloSolid(s.index),
            },
            "Solo",
          ),
        ),
      );
    }
    bodyEl.append(actions, list);
  }

  function renderVersionsTab() {
    const versions = Array.isArray(versionsData?.versions) ? versionsData.versions : [];
    if (!versions.length) {
      bodyEl.appendChild(
        h(
          "div",
          { class: "bc-muted-empty bc-pad" },
          "Earlier snapshots of this model appear here automatically once the file changes on disk.",
        ),
      );
      return;
    }

    const list = h("div", { class: "bc-versions-list" });
    for (const v of versions) {
      const digestShort = String(v.digest || "").slice(0, 12);
      list.appendChild(
        h(
          "div",
          { class: `bc-version-row ${v.current ? "is-current" : ""}` },
          h(
            "div",
            { class: "bc-version-meta" },
            h(
              "div",
              { class: "bc-version-line" },
              h("span", { class: "bc-mono" }, digestShort),
              v.current ? h("span", { class: "bc-status-badge bc-status-badge--good" }, "Current") : null,
            ),
            h(
              "div",
              { class: "bc-cell-sub bc-num" },
              `${formatTimestamp(v.seen)} · ${formatBytes(v.size)}`,
            ),
          ),
          !v.current && currentView?.name
            ? h(
                "div",
                { class: "bc-version-btns" },
                h(
                  "button",
                  {
                    class: "bc-chip-btn",
                    type: "button",
                    onClick: () =>
                      ctx.navigate({ view: "3d", name: currentView.name, was: digestShort }),
                  },
                  "View",
                ),
                h(
                  "button",
                  {
                    class: "bc-chip-btn is-accent",
                    type: "button",
                    onClick: () =>
                      ctx.navigate({ view: "3d", name: currentView.name, compare: "difference", was: digestShort }),
                  },
                  "Diff",
                ),
              )
            : null,
        ),
      );
    }
    bodyEl.appendChild(list);
  }

  async function load(project, view) {
    currentProject = project;
    currentView = view;
    renderTabs();

    if (!project || !view) {
      detailsData = null;
      versionsData = null;
      titleEl.textContent = "Details";
      subtitleEl.textContent = "";
      renderBody();
      return;
    }

    const seq = ++loadSeq;
    try {
      const detailsPromise = ctx.tunnel.call("view.details", { project, view });
      const versionsPromise =
        view.view === "3d" && view.name
          ? ctx.tunnel.call("versions.list", cleanParams({ project, name: view.name })).catch(() => null)
          : Promise.resolve(null);

      const [detailsRes, versionsRes] = await Promise.all([detailsPromise, versionsPromise]);
      if (seq !== loadSeq) return;
      detailsData = detailsRes;
      versionsData = versionsRes;
      titleEl.textContent = detailsRes?.title || "Details";
      subtitleEl.textContent = detailsRes?.subtitle || "";
      renderTabs();
      renderBody();
    } catch {
      if (seq !== loadSeq) return;
      // Fallback to part.details if view.details isn't applicable
      if (view.name) {
        try {
          const partRes = await ctx.tunnel.call("part.details", cleanParams({ project, name: view.name }));
          if (seq !== loadSeq) return;
          detailsData = partRes;
          titleEl.textContent = partRes?.item?.title || view.name;
          subtitleEl.textContent = partRes?.item?.subtitle || "";
          renderTabs();
          renderBody();
          return;
        } catch {
          // Ignore fallback failure
        }
      }
      detailsData = null;
      versionsData = null;
      titleEl.textContent = "Details";
      subtitleEl.textContent = "";
      renderTabs();
      renderBody();
    }
  }

  function setSolids(solids) {
    solidsData = Array.isArray(solids) ? solids : [];
    renderTabs();
    if (activeTab === "solids") renderBody();
  }

  function refresh() {
    if (activeTab === "details") renderBody();
  }

  return { el: root, load, setSolids, refresh };
}
