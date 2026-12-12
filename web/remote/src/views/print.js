// Print Workspace: summary KPI strip, Slice Freshness verdict banner,
// Metal-rendered toolpath PNG with interactive debounced Layer Scrubber & Color Mode selector.

import {
  buildRenderUrl,
  cleanParams,
  formatDuration,
  formatGrams,
  normalizePrintColor,
  normalizePrintSummary,
} from "../api.js";
import { h, clear, icon } from "../dom.js";

const COLOR_MODES = [
  { id: "type", label: "Feature" },
  { id: "height", label: "Layer" },
  { id: "speed", label: "Speed" },
  { id: "filament", label: "Filament" },
];

export function createPrintView(ctx) {
  const root = h("section", { class: "bc-workspace bc-print", "aria-label": "Print preview" });

  let currentProject = null;
  let currentPartName = null;
  let currentComponent = null;
  let currentSummary = null;
  let currentLayer = 1;
  let currentColor = "type";
  let printChoices = [];
  let renderSeq = 0;
  let scrubTimer = null;

  const partSelect = h("select", {
    class: "bc-select",
    "aria-label": "Choose printable part",
    onChange: () => {
      const val = partSelect.value;
      if (!val) return;
      if (val.startsWith("comp:")) {
        currentComponent = val.slice(5);
        ctx.navigate({ view: "print", name: currentPartName, component: currentComponent });
      } else {
        currentComponent = null;
        ctx.navigate({ view: "print", name: val });
      }
    },
  });

  const btnOpen3D = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      onClick: () => {
        if (currentPartName) ctx.navigate({ view: "3d", name: currentComponent || currentPartName });
      },
    },
    icon("cube", 14),
    "3D Model",
  );

  const btnOpenMac = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      onClick: () => ctx.openOnMac(buildPrintViewObj()),
    },
    icon("mac", 14),
    "Open on Mac",
  );

  const header = h(
    "div",
    { class: "bc-ws-header" },
    h(
      "div",
      { class: "bc-ws-title-row" },
      h("h1", { class: "bc-ws-title" }, "Print"),
      h("div", { class: "bc-ws-actions" }, partSelect, btnOpen3D, btnOpenMac),
    ),
  );

  const content = h("div", { class: "bc-ws-scroll bc-print-body" });
  root.append(header, content);

  let renderImgEl = null;
  let renderSpinnerEl = null;
  let layerReadoutEl = null;
  let layerSliderEl = null;

  function buildPrintViewObj() {
    const view = { view: "print", name: currentPartName };
    if (currentComponent) view.component = currentComponent;
    if (currentSummary && currentSummary.layers > 0) {
      view.layer = Math.max(1, Math.min(currentSummary.layers, currentLayer));
    }
    if (currentColor && currentColor !== "type") {
      view.color = normalizePrintColor(currentColor);
    }
    return view;
  }

  async function refreshRender({ force = false } = {}) {
    if (!currentProject || !currentPartName || !renderImgEl) return;
    const seq = ++renderSeq;
    renderSpinnerEl?.classList.remove("hidden");
    try {
      const viewObj = buildPrintViewObj();
      const urlPath = buildRenderUrl(currentProject, viewObj, 1000, 750);
      const asset = await ctx.assets.getUrl(urlPath, { force, fallbackType: "image/png" });
      if (seq !== renderSeq) return;
      renderImgEl.src = asset.url;
      renderImgEl.classList.add("is-loaded");
      renderSpinnerEl?.classList.add("hidden");
    } catch (err) {
      if (seq !== renderSeq) return;
      renderSpinnerEl?.classList.add("hidden");
      ctx.toast(`Print preview failed: ${err?.message || err}`, "bad");
    }
  }

  function scheduleScrubRender(immediate = false) {
    if (scrubTimer) {
      clearTimeout(scrubTimer);
      scrubTimer = null;
    }
    if (layerReadoutEl && currentSummary) {
      layerReadoutEl.textContent = `Layer ${currentLayer} / ${currentSummary.layers}`;
    }
    if (immediate) {
      refreshRender();
      return;
    }
    scrubTimer = setTimeout(() => {
      scrubTimer = null;
      refreshRender();
    }, 140);
  }

  function populatePartSelector(printableParts) {
    clear(partSelect);
    if (printChoices.length > 1) {
      for (const c of printChoices) {
        const value = `comp:${c.id}`;
        partSelect.appendChild(
          h(
            "option",
            { value, selected: (currentComponent || currentPartName) === c.id },
            c.name || c.id,
          ),
        );
      }
      partSelect.classList.remove("hidden");
      return;
    }
    if (printableParts.length > 0) {
      for (const p of printableParts) {
        partSelect.appendChild(
          h("option", { value: p.name, selected: p.name === currentPartName }, p.title),
        );
      }
      partSelect.classList.remove("hidden");
    } else {
      partSelect.classList.add("hidden");
    }
  }

  function renderWorkspace() {
    clear(content);
    const s = currentSummary;
    if (!s) {
      content.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("layers", 28, "bc-empty-icon"),
          h("h2", null, "No sliced print available"),
          h(
            "p",
            null,
            "Slice a part in your slicer and save the .gcode.3mf or .gcode in your project folder to inspect toolpaths and layer previews here.",
          ),
        ),
      );
      return;
    }

    // Slice freshness banner
    const tone = s.freshness === "current" ? "good" : s.freshness === "stale" ? "warn" : "muted";
    const banner = h(
      "div",
      { class: `bc-banner bc-banner--${tone}` },
      h(
        "div",
        { class: "bc-banner-head" },
        h("span", { class: `bc-status-badge bc-status-badge--${tone}` }, s.freshness === "current" ? "Current" : s.freshness === "stale" ? "Out of date" : "Unverified"),
        h("strong", null, s.verdict),
      ),
      s.why || s.said
        ? h("p", { class: "bc-banner-copy" }, s.why || s.said)
        : null,
      s.next ? h("p", { class: "bc-banner-hint" }, s.next) : null,
    );

    // KPI strip
    const printerLabel = [
      s.printer,
      s.nozzle ? `${s.nozzle} mm nozzle` : null,
      s.slicer,
    ]
      .filter(Boolean)
      .join(" · ");

    const kpis = h(
      "div",
      { class: "bc-kpi-grid" },
      kpiCard("Layers", s.layers ? s.layers.toLocaleString("en-US") : "—", s.plates > 1 ? `Plate ${s.plate} of ${s.plates}` : `Plate ${s.plate}`),
      kpiCard("Print Time", s.seconds !== null ? formatDuration(s.seconds) : "Recorded", s.isRecording ? "Layer recording" : "Estimated total"),
      kpiCard("Filament", s.grams !== null ? formatGrams(s.grams) : "—", s.materials.length ? s.materials.join(", ") : "Material"),
      kpiCard("Printer", s.printer || s.slicer || "—", printerLabel || "Slicer profile"),
    );

    // Metal-rendered preview card
    renderImgEl = h("img", {
      class: "bc-render-img",
      alt: `Print toolpath preview for ${currentPartName}`,
    });
    renderSpinnerEl = h(
      "div",
      { class: "bc-render-busy" },
      h("div", { class: "bc-spinner" }),
      h("span", null, "Rendering plate…"),
    );

    const colorSeg = h("div", { class: "bc-seg bc-seg--inline", role: "radiogroup", "aria-label": "Toolpath color mode" });
    for (const mode of COLOR_MODES) {
      const disabled = s.isRecording && (mode.id === "speed" || mode.id === "filament");
      colorSeg.appendChild(
        h(
          "button",
          {
            class: `bc-seg-btn ${currentColor === mode.id ? "is-active" : ""}`,
            type: "button",
            disabled,
            "aria-pressed": String(currentColor === mode.id),
            onClick: () => {
              if (disabled || currentColor === mode.id) return;
              currentColor = mode.id;
              renderWorkspace();
              refreshRender();
            },
          },
          mode.label,
        ),
      );
    }

    layerReadoutEl = h(
      "span",
      { class: "bc-num bc-layer-readout" },
      s.layers > 0 ? `Layer ${currentLayer} / ${s.layers}` : "All layers",
    );
    layerSliderEl = h("input", {
      class: "bc-range",
      type: "range",
      min: "1",
      max: String(Math.max(1, s.layers || 1)),
      value: String(Math.max(1, Math.min(s.layers || 1, currentLayer))),
      "aria-label": "Print layer",
      onInput: () => {
        currentLayer = Number(layerSliderEl.value) || 1;
        scheduleScrubRender(false);
      },
      onChange: () => {
        currentLayer = Number(layerSliderEl.value) || 1;
        scheduleScrubRender(true);
      },
    });

    const scrubber =
      s.layers > 1
        ? h(
            "div",
            { class: "bc-scrubber-bar" },
            h(
              "div",
              { class: "bc-scrubber-head" },
              h("span", { class: "bc-scrubber-label" }, "Layer Scrubber"),
              layerReadoutEl,
            ),
            h(
              "div",
              { class: "bc-scrubber-row" },
              h(
                "button",
                {
                  class: "bc-btn bc-btn--sm",
                  type: "button",
                  title: "Previous layer",
                  onClick: () => {
                    currentLayer = Math.max(1, currentLayer - 1);
                    layerSliderEl.value = String(currentLayer);
                    scheduleScrubRender(true);
                  },
                },
                "−",
              ),
              layerSliderEl,
              h(
                "button",
                {
                  class: "bc-btn bc-btn--sm",
                  type: "button",
                  title: "Next layer",
                  onClick: () => {
                    currentLayer = Math.min(s.layers, currentLayer + 1);
                    layerSliderEl.value = String(currentLayer);
                    scheduleScrubRender(true);
                  },
                },
                "+",
              ),
            ),
          )
        : null;

    const previewCard = h(
      "div",
      { class: "bc-card bc-render-card" },
      h(
        "div",
        { class: "bc-card-toolbar" },
        h("span", { class: "bc-card-title" }, "Toolpath Preview"),
        colorSeg,
      ),
      h("div", { class: "bc-render-stage" }, renderImgEl, renderSpinnerEl),
      scrubber,
    );

    // Optional feature breakdown table
    const featuresCard =
      s.features.length > 0
        ? h(
            "div",
            { class: "bc-card" },
            h("div", { class: "bc-card-toolbar" }, h("span", { class: "bc-card-title" }, "Feature Breakdown")),
            h(
              "div",
              { class: "bc-table-wrap" },
              h(
                "table",
                { class: "bc-table" },
                h(
                  "thead",
                  null,
                  h("tr", null, h("th", null, "Feature"), h("th", { class: "is-num" }, "Time"), h("th", { class: "is-num" }, "Filament")),
                ),
                h(
                  "tbody",
                  null,
                  ...s.features.map((f) =>
                    h(
                      "tr",
                      null,
                      h("td", null, String(f.type || "—").replace(/_/g, " ")),
                      h("td", { class: "is-num bc-num" }, formatDuration(f.seconds)),
                      h("td", { class: "is-num bc-num" }, formatGrams(f.grams)),
                    ),
                  ),
                ),
              ),
            ),
          )
        : null;

    content.append(banner, kpis, previewCard, featuresCard);
  }

  function kpiCard(label, value, sub = "") {
    return h(
      "div",
      { class: "bc-kpi" },
      h("div", { class: "bc-kpi-label" }, label),
      h("div", { class: "bc-kpi-value bc-num" }, value),
      sub ? h("div", { class: "bc-kpi-sub" }, sub) : null,
    );
  }

  async function load(project, view = {}, { printableParts = [], force = false } = {}) {
    currentProject = project;
    printChoices = [];
    currentComponent = view.component || null;
    currentColor = normalizePrintColor(view.color || "type");

    let targetName = view.name || null;
    if (!targetName && printableParts.length > 0) {
      targetName = printableParts[0].name;
    }
    currentPartName = targetName;

    if (!project || !targetName) {
      currentSummary = null;
      populatePartSelector(printableParts);
      renderWorkspace();
      return;
    }

    clear(content);
    content.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), `Reading print summary for ${targetName}…`),
    );

    try {
      // Resolve view first to discover printable sub-components if targeting an assembly
      const [resolved, summaryRaw] = await Promise.all([
        ctx.tunnel
          .call("view.resolve", { project, view: cleanParams({ view: "print", name: targetName, component: currentComponent }) })
          .catch(() => null),
        ctx.tunnel.call(
          "print.summary",
          cleanParams({ project, name: targetName, component: currentComponent, plate: view.plate }),
        ),
      ]);

      if (Array.isArray(resolved?.prints)) {
        printChoices = resolved.prints;
      }
      if (!currentComponent && resolved?.printPart && resolved.printPart !== targetName) {
        currentComponent = resolved.printPart;
      }

      currentSummary = normalizePrintSummary(summaryRaw);
      currentLayer = view.layer
        ? Math.max(1, Math.min(currentSummary?.layers || 1, Number(view.layer)))
        : currentSummary?.layers || 1;

      populatePartSelector(printableParts);
      renderWorkspace();
      refreshRender({ force });
    } catch (err) {
      currentSummary = null;
      populatePartSelector(printableParts);
      clear(content);
      content.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          icon("layers", 28, "bc-empty-icon"),
          h("h2", null, "Could not load print"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  function destroy() {
    if (scrubTimer) clearTimeout(scrubTimer);
  }

  return { el: root, load, destroy };
}
