// Parts Catalog workspace: live search, category filter pills, lazy 4:3 thumbnail grid,
// kind badges, print & failing check indicators.

import {
  buildThumbUrl,
  defaultViewForPart,
  cleanParams,
  normalizeParts,
} from "../api.js";
import { findPartByName, partSupportsMode } from "../navigation.js";
import { h, clear, icon } from "../dom.js";

const KIND_LABELS = {
  assembly: "Assembly",
  made: "Made",
  bought: "Bought",
  tool: "Tool",
  other: "Other",
  file: "File",
};

export function createPartsView(ctx) {
  const root = h("section", { class: "bc-workspace bc-parts", "aria-label": "Parts catalog" });

  let searchTerm = "";
  let activeSection = "all";
  let catalog = { sections: [], all: [], total: 0 };
  let currentProject = null;
  let selectedPartName = null;
  const thumbSlots = new Map(); // partName -> { img, placeholder, loaded }

  const searchInput = h("input", {
    class: "bc-search-input",
    type: "search",
    placeholder: "Search parts, IDs, or filenames…",
    "aria-label": "Search parts",
    onInput: () => {
      searchTerm = searchInput.value.trim().toLowerCase();
      renderCatalog();
    },
  });

  const filterBar = h("div", { class: "bc-pill-strip", role: "tablist", "aria-label": "Filter sections" });
  const selectionBanner = h("div", { class: "bc-selected-strip hidden" });
  const countEl = h("span", { class: "bc-ws-count bc-num" });
  const header = h(
    "div",
    { class: "bc-ws-header" },
    h(
      "div",
      { class: "bc-ws-title-row" },
      h("h1", { class: "bc-ws-title" }, "Parts"),
      countEl,
    ),
    selectionBanner,
    h(
      "div",
      { class: "bc-search-wrap" },
      icon("search", 15, "bc-search-icon"),
      searchInput,
    ),
    filterBar,
  );

  const body = h("div", { class: "bc-ws-scroll bc-parts-body" });
  root.append(header, body);

  // Lazy thumbnail loader using IntersectionObserver
  const io =
    typeof IntersectionObserver !== "undefined"
      ? new IntersectionObserver(
          (entries) => {
            for (const entry of entries) {
              if (!entry.isIntersecting) continue;
              const name = entry.target.dataset.thumbPart;
              if (name) {
                io.unobserve(entry.target);
                loadThumbnail(name);
              }
            }
          },
          { root: body, rootMargin: "160px 0px" },
        )
      : null;

  async function loadThumbnail(partName, { force = false } = {}) {
    if (!currentProject) return;
    const slot = thumbSlots.get(partName);
    if (!slot || (slot.loaded && !force)) return;
    try {
      const path = buildThumbUrl(currentProject, partName, 320);
      const asset = await ctx.assets.getUrl(path, { force, fallbackType: "image/png" });
      if (slot.img.isConnected) {
        slot.img.src = asset.url;
        slot.img.classList.add("is-loaded");
        slot.placeholder.classList.add("hidden");
        slot.loaded = true;
      }
    } catch {
      // Leave clean placeholder glyph when a part has no renderable thumbnail.
    }
  }

  function renderFilterPills() {
    clear(filterBar);
    const tabs = [{ id: "all", label: `All (${catalog.total})` }];
    for (const sec of catalog.sections) {
      tabs.push({ id: sec.title, label: `${sec.title} (${sec.items.length})` });
    }
    if (!tabs.some((t) => t.id === activeSection)) activeSection = "all";
    for (const tab of tabs) {
      filterBar.appendChild(
        h(
          "button",
          {
            class: `bc-pill-tab ${activeSection === tab.id ? "is-active" : ""}`,
            type: "button",
            role: "tab",
            "aria-selected": String(activeSection === tab.id),
            onClick: () => {
              activeSection = tab.id;
              renderFilterPills();
              renderCatalog();
            },
          },
          tab.label,
        ),
      );
    }
  }

  function matchesSearch(item) {
    if (!searchTerm) return true;
    return (
      item.title.toLowerCase().includes(searchTerm) ||
      item.name.toLowerCase().includes(searchTerm) ||
      item.subtitle.toLowerCase().includes(searchTerm) ||
      item.kind.toLowerCase().includes(searchTerm)
    );
  }

  function renderSelectionBanner() {
    clear(selectionBanner);
    const part = selectedPartName ? findPartByName(catalog, selectedPartName) : null;
    if (!part) {
      selectionBanner.classList.add("hidden");
      return;
    }
    const modes = [
      { id: "3d", label: "3D", supported: partSupportsMode(part, "3d") },
      { id: "print", label: "Print", supported: partSupportsMode(part, "print") },
      { id: "fit", label: "Fit", supported: partSupportsMode(part, "fit") },
    ];
    selectionBanner.append(
      h(
        "div",
        { class: "bc-selected-strip-info" },
        h("span", { class: "bc-selected-strip-kicker" }, "Selected"),
        h("strong", { class: "bc-selected-strip-name" }, part.title),
      ),
      h(
        "div",
        { class: "bc-seg bc-seg--inline", role: "group", "aria-label": `Inspect ${part.title}` },
        ...modes.map((m) =>
          h(
            "button",
            {
              class: `bc-seg-btn ${!m.supported ? "is-muted" : ""}`,
              type: "button",
              title: m.supported ? `Open ${part.title} in ${m.label}` : `Open ${m.label} for ${part.title}`,
              onClick: () => ctx.navigate({ view: m.id, name: part.name }, { part }),
            },
            m.label,
          ),
        ),
      ),
    );
    selectionBanner.classList.remove("hidden");
  }

  function renderCatalog() {
    clear(body);
    thumbSlots.clear();
    renderSelectionBanner();

    const visibleSections = catalog.sections
      .filter((sec) => activeSection === "all" || sec.title === activeSection)
      .map((sec) => ({
        title: sec.title,
        items: sec.items.filter(matchesSearch),
      }))
      .filter((sec) => sec.items.length > 0);

    const visibleTotal = visibleSections.reduce((sum, s) => sum + s.items.length, 0);
    countEl.textContent =
      searchTerm || activeSection !== "all"
        ? `${visibleTotal} of ${catalog.total}`
        : `${catalog.total} part${catalog.total === 1 ? "" : "s"}`;

    if (!visibleSections.length) {
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("grid", 28, "bc-empty-icon"),
          h("h2", null, searchTerm ? "No matching parts" : "No parts in this project"),
          h(
            "p",
            null,
            searchTerm
              ? `Nothing matched "${searchTerm}". Try another name or ID.`
              : "Add a 3D model or catalog file to this folder on your Mac to see it here.",
          ),
          searchTerm
            ? h(
                "button",
                {
                  class: "bc-btn",
                  type: "button",
                  onClick: () => {
                    searchInput.value = "";
                    searchTerm = "";
                    renderCatalog();
                  },
                },
                "Clear search",
              )
            : null,
        ),
      );
      return;
    }

    for (const sec of visibleSections) {
      const grid = h("div", { class: "bc-parts-grid" });
      for (const item of sec.items) {
        const img = h("img", {
          class: "bc-part-thumb-img",
          alt: item.title,
          loading: "lazy",
          decoding: "async",
        });
        const placeholder = h(
          "div",
          { class: "bc-part-thumb-ph" },
          icon(item.views.includes("3d") ? "cube" : item.marks.print ? "layers" : "grid", 26),
        );
        const thumbFrame = h(
          "div",
          { class: "bc-part-thumb", dataset: item.hasThumb ? { thumbPart: item.name } : {} },
          placeholder,
          img,
          h(
            "div",
            { class: "bc-part-marks" },
            item.marks.failing
              ? h("span", { class: "bc-dot-fail", title: "Has failing check", "aria-label": "Failing check" })
              : null,
            item.marks.print
              ? h("span", { class: "bc-mark-chip", title: "Has sliced print preview" }, icon("layers", 12))
              : null,
          ),
        );

        const kindText = KIND_LABELS[item.kind] || item.kind;
        const isSelected = Boolean(selectedPartName && item.name === selectedPartName);
        const card = h(
          "button",
          {
            class: `bc-part-card ${isSelected ? "is-selected" : ""}`,
            type: "button",
            "aria-current": isSelected ? "true" : null,
            onClick: () => {
              const targetView = defaultViewForPart(item);
              const isCatalogOnly = targetView.view === "parts";
              ctx.navigate(targetView, { part: item, openDetails: isCatalogOnly });
            },
          },
          thumbFrame,
          h(
            "div",
            { class: "bc-part-meta" },
            h("div", { class: "bc-part-title" }, item.title),
            h(
              "div",
              { class: "bc-part-subrow" },
              item.subtitle
                ? h("span", { class: "bc-part-id bc-mono" }, item.subtitle)
                : h("span", { class: "bc-part-id bc-mono" }, item.name),
              h("span", { class: `bc-kind-pill bc-kind--${item.kind}` }, kindText),
            ),
          ),
        );

        grid.appendChild(card);

        if (item.hasThumb) {
          thumbSlots.set(item.name, { img, placeholder, loaded: false });
          if (io) io.observe(thumbFrame);
          else loadThumbnail(item.name);
        }
      }

      body.appendChild(
        h(
          "section",
          { class: "bc-parts-section" },
          h(
            "header",
            { class: "bc-section-head" },
            h("h2", null, sec.title),
            h("span", { class: "bc-section-count bc-num" }, String(sec.items.length)),
          ),
          grid,
        ),
      );
    }
  }

  async function load(project, { partsData = null, selectedPart = undefined } = {}) {
    currentProject = project;
    if (selectedPart !== undefined) selectedPartName = selectedPart;
    if (!project) {
      catalog = { sections: [], all: [], total: 0 };
      renderFilterPills();
      renderCatalog();
      return;
    }
    if (partsData) {
      catalog = partsData;
      renderFilterPills();
      renderCatalog();
      return;
    }
    clear(body);
    body.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Loading catalog…"),
    );
    try {
      const res = await ctx.tunnel.call("parts.list", cleanParams({ project }));
      catalog = normalizeParts(res);
      renderFilterPills();
      renderCatalog();
    } catch (err) {
      clear(body);
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          h("h2", null, "Could not load parts"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  function onThumbReady(project, name) {
    if (project !== currentProject || !name) return;
    if (thumbSlots.has(name)) {
      loadThumbnail(name, { force: true });
    }
  }

  function destroy() {
    io?.disconnect();
  }

  function setSelectedPart(name) {
    selectedPartName = name || null;
    if (catalog.total > 0) renderCatalog();
    else renderSelectionBanner();
  }

  return {
    el: root,
    load,
    setSelectedPart,
    onThumbReady,
    destroy,
  };
}
