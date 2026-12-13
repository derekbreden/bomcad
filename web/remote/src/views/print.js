// Print Mode Workspace: summary KPI strip, Slice Freshness verdict banner,
// Metal-rendered toolpath PNG with interactive debounced Layer Scrubber & Color Mode selector,
// and honest absent-print / invalid-selection handling without silently changing selection.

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
  let currentPart = null;
  let currentComponent = null;
  let currentSummary = null;
  let currentLayer = 1;
  let currentColor = "type";
  let printChoices = [];
  let lastPrintableParts = [];
  let renderSeq = 0;
  let loadSeq = 0;
  let scrubTimer = null;

  const componentSelect = h("select", {
    class: "bc-select hidden",
    "aria-label": "Choose printable component",
    onChange: () => {
      const val = componentSelect.value;
      if (!val || !currentPartName) return;
      currentComponent = val;
      ctx.onPrintStateChanged?.({
        partName: currentPartName,
        component: currentComponent,
        color: currentColor,
      });
      ctx.navigate({ view: "print", name: currentPartName, component: currentComponent });
    },
  });

  const btnOpenMac = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      onClick: () => ctx.openOnMac(getView()),
    },
    icon("mac", 14),
    "Open on Mac",
  );

  const headerSub = h("span", { class: "bc-ws-count" });

  const header = h(
    "div",
    { class: "bc-ws-header bc-ws-header--compact" },
    h(
      "div",
      { class: "bc-ws-title-row" },
      h("div", { class: "bc-ws-title-stack" }, h("h1", { class: "bc-ws-title" }, "Print"), headerSub),
      h("div", { class: "bc-ws-actions" }, componentSelect, btnOpenMac),
    ),
  );

  const content = h("div", { class: "bc-ws-scroll bc-print-body" });
  root.append(header, content);

  let renderImgEl = null;
  let renderSpinnerEl = null;
  let layerReadoutEl = null;
  let layerSliderEl = null;

  function buildPrintViewObj() {
    const view = { view: "print" };
    if (currentPartName) view.name = currentPartName;
    if (currentComponent) view.component = currentComponent;
    if (currentSummary && currentSummary.layers > 0) {
      view.layer = Math.max(1, Math.min(currentSummary.layers, currentLayer));
    }
    if (currentColor && currentColor !== "type") {
      view.color = normalizePrintColor(currentColor);
    }
    return view;
  }

  function getView() {
    return buildPrintViewObj();
  }

  async function refreshRender({ force = false } = {}) {
    if (!currentProject || !currentPartName || !renderImgEl || !currentSummary) return;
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

  function populateComponentSelector() {
    clear(componentSelect);
    if (printChoices.length > 1) {
      for (const c of printChoices) {
        const id = c.id || c.name;
        componentSelect.appendChild(
          h(
            "option",
            { value: id, selected: (currentComponent || currentPartName) === id },
            c.name || id,
          ),
        );
      }
      componentSelect.classList.remove("hidden");
    } else {
      componentSelect.classList.add("hidden");
    }
  }

  function renderPrintableSuggestions(printableParts, heading = "Printable parts in this project") {
    const others = (printableParts || []).filter((p) => p.name !== currentPartName);
    if (!others.length) return null;
    return h(
      "div",
      { class: "bc-alt-choices" },
      h("div", { class: "bc-alt-choices-label" }, heading),
      h(
        "div",
        { class: "bc-alt-choices-list" },
        ...others.slice(0, 12).map((p) =>
          h(
            "button",
            {
              class: "bc-chip-btn",
              type: "button",
              onClick: () => ctx.navigate({ view: "print", name: p.name }, { part: p }),
            },
            icon("layers", 12),
            p.title,
          ),
        ),
      ),
    );
  }

  function renderAbsentState({ title, body, tone = "default", show3D = false, retry = null }) {
    clear(content);
    btnOpenMac.disabled = !currentPartName || tone === "error";
    headerSub.textContent = currentPart?.title || currentPartName || "";

    const actions = h(
      "div",
      { class: "bc-empty-actions" },
      show3D && currentPartName
        ? h(
            "button",
            {
              class: "bc-btn bc-btn--primary",
              type: "button",
              onClick: () => ctx.navigate({ view: "3d", name: currentPartName }, { part: currentPart }),
            },
            icon("cube", 14),
            "Back to 3D",
          )
        : null,
      retry
        ? h(
            "button",
            { class: "bc-btn", type: "button", onClick: retry },
            icon("refresh", 14),
            "Retry",
          )
        : null,
      h(
        "button",
        {
          class: show3D ? "bc-btn" : "bc-btn bc-btn--primary",
          type: "button",
          onClick: () => ctx.navigate({ view: "parts" }),
        },
        "Browse Parts",
      ),
    );

    content.appendChild(
      h(
        "div",
        { class: `bc-empty-state ${tone === "error" ? "is-error" : ""}` },
        icon("layers", 28, "bc-empty-icon"),
        h("h2", null, title),
        h("p", null, body),
        actions,
        renderPrintableSuggestions(lastPrintableParts),
      ),
    );
  }

  function renderWorkspace() {
    clear(content);
    const s = currentSummary;
    if (!s) {
      renderAbsentState({
        title: currentPartName ? `No sliced print for ${currentPart?.title || currentPartName}` : "No part selected",
        body: currentPartName
          ? "Slice this part on your Mac and save its .gcode.3mf or .gcode in the project folder to inspect layers and toolpaths here."
          : "Choose a part from Parts to inspect its sliced print preview.",
        show3D: Boolean(currentPart?.views?.includes("3d")),
      });
      return;
    }

    btnOpenMac.disabled = false;
    headerSub.textContent = currentComponent
      ? `${currentPart?.title || currentPartName} · ${currentComponent}`
      : currentPart?.title || currentPartName || "";

    // Slice freshness banner
    const tone = s.freshness === "current" ? "good" : s.freshness === "stale" ? "warn" : "muted";
    const banner = h(
      "div",
      { class: `bc-banner bc-banner--${tone}` },
      h(
        "div",
        { class: "bc-banner-head" },
        h(
          "span",
          { class: `bc-status-badge bc-status-badge--${tone}` },
          s.freshness === "current" ? "Current" : s.freshness === "stale" ? "Out of date" : "Unverified",
        ),
        h("strong", null, s.verdict),
      ),
      s.why || s.said ? h("p", { class: "bc-banner-copy" }, s.why || s.said) : null,
      s.next ? h("p", { class: "bc-banner-hint" }, s.next) : null,
    );

    // KPI strip
    const printerLabel = [s.printer, s.nozzle ? `${s.nozzle} mm nozzle` : null, s.slicer]
      .filter(Boolean)
      .join(" · ");

    const kpis = h(
      "div",
      { class: "bc-kpi-grid" },
      kpiCard(
        "Layers",
        s.layers ? s.layers.toLocaleString("en-US") : "—",
        s.plates > 1 ? `Plate ${s.plate} of ${s.plates}` : `Plate ${s.plate}`,
      ),
      kpiCard(
        "Print Time",
        s.seconds !== null ? formatDuration(s.seconds) : "Recorded",
        s.isRecording ? "Layer recording" : "Estimated total",
      ),
      kpiCard(
        "Filament",
        s.grams !== null ? formatGrams(s.grams) : "—",
        s.materials.length ? s.materials.join(", ") : "Material",
      ),
      kpiCard("Printer", s.printer || s.slicer || "—", printerLabel || "Slicer profile"),
    );

    // Metal-rendered preview card
    renderImgEl = h("img", {
      class: "bc-render-img",
      alt: `Print toolpath preview for ${currentPart?.title || currentPartName}`,
    });
    renderSpinnerEl = h(
      "div",
      { class: "bc-render-busy" },
      h("div", { class: "bc-spinner" }),
      h("span", null, "Rendering plate…"),
    );

    const colorSeg = h("div", {
      class: "bc-seg bc-seg--inline",
      role: "radiogroup",
      "aria-label": "Toolpath color mode",
    });
    for (const mode of COLOR_MODES) {
      const disabled = s.isRecording && (mode.id === "speed" || mode.id === "filament");
      colorSeg.appendChild(
        h(
          "button",
          {
            class: `bc-seg-btn ${currentColor === mode.id ? "is-active" : ""}`,
            type: "button",
            role: "radio",
            disabled,
            "aria-checked": String(currentColor === mode.id),
            onClick: () => {
              if (disabled || currentColor === mode.id) return;
              currentColor = mode.id;
              ctx.onPrintStateChanged?.({
                partName: currentPartName,
                component: currentComponent,
                color: currentColor,
              });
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
                  "aria-label": "Previous layer",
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
                  "aria-label": "Next layer",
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
                  h(
                    "tr",
                    null,
                    h("th", null, "Feature"),
                    h("th", { class: "is-num" }, "Time"),
                    h("th", { class: "is-num" }, "Filament"),
                  ),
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

  async function load(project, view = {}, { printableParts = [], force = false, assessment = null, part = null } = {}) {
    const seq = ++loadSeq;
    currentProject = project;
    printChoices = [];
    lastPrintableParts = Array.isArray(printableParts) ? printableParts : [];
    currentPart = part || assessment?.part || null;
    currentPartName = view.name || assessment?.targetName || null;
    currentComponent = view.component || null;
    currentColor = normalizePrintColor(view.color || "type");
    currentSummary = null;

    populateComponentSelector();

    if (!project || assessment?.status === "no-selection" || !currentPartName) {
      renderAbsentState({
        title: "No part selected",
        body: "Choose a part from Parts to inspect its print preview.",
      });
      return;
    }

    if (assessment?.status === "invalid-selection") {
      renderAbsentState({
        title: "Selection not found",
        body: assessment.reason || `"${currentPartName}" is not available in this project.`,
        tone: "error",
      });
      return;
    }

    if (assessment?.status === "absent-print") {
      renderAbsentState({
        title: `No sliced print for ${currentPart?.title || currentPartName}`,
        body:
          assessment.reason ||
          "This part does not have a sliced .gcode.3mf or .gcode file in the paired Mac project yet.",
        show3D: Boolean(currentPart?.views?.includes("3d")),
      });
      return;
    }

    headerSub.textContent = currentPart?.title || currentPartName;
    clear(content);
    content.appendChild(
      h(
        "div",
        { class: "bc-loading-row" },
        h("div", { class: "bc-spinner" }),
        `Reading print summary for ${currentPart?.title || currentPartName}…`,
      ),
    );

    try {
      // If probing an assembly without a direct print mark, resolve printable components first.
      if (assessment?.isAssemblyProbe) {
        const resolved = await ctx.tunnel
          .call("view.resolve", { project, view: cleanParams({ view: "print", name: currentPartName }) })
          .catch(() => null);
        if (seq !== loadSeq) return;
        const resolvedPrints = Array.isArray(resolved?.prints) ? resolved.prints : [];
        const resolvedComp = resolved?.printPart || resolvedPrints[0]?.id || null;
        if (!resolvedComp) {
          renderAbsentState({
            title: `No sliced print for ${currentPart?.title || currentPartName}`,
            body: "None of this assembly's components have a sliced .gcode.3mf or .gcode file in the paired project yet.",
            show3D: Boolean(currentPart?.views?.includes("3d")),
          });
          return;
        }
        printChoices = resolvedPrints;
        currentComponent = resolvedComp;
        const summaryRaw = await ctx.tunnel.call(
          "print.summary",
          cleanParams({ project, name: currentPartName, component: currentComponent, plate: view.plate }),
        );
        if (seq !== loadSeq) return;
        currentSummary = normalizePrintSummary(summaryRaw);
      } else {
        const [resolved, summaryRaw] = await Promise.all([
          ctx.tunnel
            .call(
              "view.resolve",
              { project, view: cleanParams({ view: "print", name: currentPartName, component: currentComponent }) },
            )
            .catch(() => null),
          ctx.tunnel.call(
            "print.summary",
            cleanParams({ project, name: currentPartName, component: currentComponent, plate: view.plate }),
          ),
        ]);
        if (seq !== loadSeq) return;

        if (Array.isArray(resolved?.prints)) {
          printChoices = resolved.prints;
        }
        if (!currentComponent && resolved?.printPart && resolved.printPart !== currentPartName) {
          currentComponent = resolved.printPart;
        }
        currentSummary = normalizePrintSummary(summaryRaw);
      }

      if (!currentSummary) {
        renderAbsentState({
          title: `No sliced print for ${currentPart?.title || currentPartName}`,
          body: "No sliced plate metadata was returned for this selection.",
          show3D: Boolean(currentPart?.views?.includes("3d")),
        });
        return;
      }

      currentLayer = view.layer
        ? Math.max(1, Math.min(currentSummary.layers || 1, Number(view.layer)))
        : currentSummary.layers || 1;

      ctx.onPrintStateChanged?.({
        partName: currentPartName,
        component: currentComponent,
        color: currentColor,
      });

      populateComponentSelector();
      renderWorkspace();
      refreshRender({ force });
    } catch (err) {
      if (seq !== loadSeq) return;
      currentSummary = null;
      populateComponentSelector();
      renderAbsentState({
        title: `No sliced print for ${currentPart?.title || currentPartName}`,
        body: String(err?.message || "Could not load print summary from your Mac."),
        tone: "default",
        show3D: Boolean(currentPart?.views?.includes("3d")),
        retry: () => load(project, view, { printableParts: lastPrintableParts, force: true, assessment, part: currentPart }),
      });
    }
  }

  function destroy() {
    if (scrubTimer) clearTimeout(scrubTimer);
  }

  return { el: root, load, getView, destroy };
}
