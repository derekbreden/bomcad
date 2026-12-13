// Fit Mode Workspace: declared fits & neighbour chooser for the current selection,
// color-coded clearance verdict, KPI cards, Seated/Apart Metal clearance heatmap PNG,
// and honest absent-fit / invalid-selection handling without silently altering selection.

import {
  buildRenderUrl,
  cleanParams,
  formatMm,
  formatMm3,
  normalizeFitMeasure,
} from "../api.js";
import { declaredFitsFromChecks } from "../navigation.js";
import { h, clear, icon } from "../dom.js";

export function createFitView(ctx) {
  const root = h("section", { class: "bc-workspace bc-fit", "aria-label": "Fit analysis" });

  let currentProject = null;
  let currentName = null;
  let currentSelectedPart = null;
  let currentPose = "seated";
  let currentMap = true;
  let currentMeasure = null;
  let currentChoices = null;
  let renderSeq = 0;
  let loadSeq = 0;

  const fitSelect = h("select", {
    class: "bc-select hidden",
    "aria-label": "Choose declared fit",
    onChange: () => {
      const val = fitSelect.value;
      if (val) ctx.navigate({ view: "fit", name: val, pose: currentPose });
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
      h("div", { class: "bc-ws-title-stack" }, h("h1", { class: "bc-ws-title" }, "Fit"), headerSub),
      h("div", { class: "bc-ws-actions" }, fitSelect, btnOpenMac),
    ),
  );

  const content = h("div", { class: "bc-ws-scroll bc-fit-body" });
  root.append(header, content);

  let renderImgEl = null;
  let renderSpinnerEl = null;

  function buildFitViewObj() {
    const view = { view: "fit", pose: currentPose, map: currentMap };
    if (currentName) view.name = currentName;
    return view;
  }

  function getView() {
    return buildFitViewObj();
  }

  function notifyFitState() {
    ctx.onFitStateChanged?.({
      partName: currentSelectedPart?.name || null,
      fitName: currentName,
      pose: currentPose,
      map: currentMap,
    });
  }

  async function refreshRender({ force = false } = {}) {
    if (!currentProject || !currentName || !renderImgEl || !currentMeasure) return;
    const seq = ++renderSeq;
    renderSpinnerEl?.classList.remove("hidden");
    try {
      const urlPath = buildRenderUrl(currentProject, buildFitViewObj(), 1000, 750);
      const asset = await ctx.assets.getUrl(urlPath, { force, fallbackType: "image/png" });
      if (seq !== renderSeq) return;
      renderImgEl.src = asset.url;
      renderImgEl.classList.add("is-loaded");
      renderSpinnerEl?.classList.add("hidden");
    } catch (err) {
      if (seq !== renderSeq) return;
      renderSpinnerEl?.classList.add("hidden");
      ctx.toast(`Fit render failed: ${err?.message || err}`, "bad");
    }
  }

  function populateFitSelector(declaredFits) {
    clear(fitSelect);
    const list = Array.isArray(declaredFits) ? declaredFits : [];
    if (currentName && !list.some((f) => f.id === currentName)) {
      fitSelect.appendChild(h("option", { value: currentName, selected: true }, currentSelectedPart?.title || currentName));
    }
    for (const f of list) {
      const suffix = f.state && f.state !== "unmeasured" ? ` · ${f.state}` : "";
      fitSelect.appendChild(
        h("option", { value: f.id, selected: f.id === currentName }, `${f.name || f.id}${suffix}`),
      );
    }
    fitSelect.classList.toggle("hidden", fitSelect.options.length <= 1);
  }

  function renderDeclaredFitsSuggestions(declaredFits, heading = "Declared fits in this project") {
    const others = (declaredFits || []).filter((f) => f.id !== currentName);
    if (!others.length) return null;
    return h(
      "div",
      { class: "bc-alt-choices" },
      h("div", { class: "bc-alt-choices-label" }, heading),
      h(
        "div",
        { class: "bc-alt-choices-list" },
        ...others.map((f) =>
          h(
            "button",
            {
              class: "bc-chip-btn",
              type: "button",
              onClick: () => ctx.navigate({ view: "fit", name: f.id, pose: currentPose }),
            },
            h("span", { class: `bc-dot bc-dot--${fitStateTone(f.state)}` }),
            f.name || f.id,
          ),
        ),
      ),
    );
  }

  function renderAbsentState({ title, body, declaredFits = [], tone = "default", show3D = false, retry = null }) {
    clear(content);
    btnOpenMac.disabled = !currentName || tone === "error";
    headerSub.textContent = currentSelectedPart?.title || currentName || "";

    const actions = h(
      "div",
      { class: "bc-empty-actions" },
      show3D && (currentSelectedPart?.name || currentName)
        ? h(
            "button",
            {
              class: "bc-btn bc-btn--primary",
              type: "button",
              onClick: () =>
                ctx.navigate(
                  { view: "3d", name: currentSelectedPart?.name || currentName },
                  { part: currentSelectedPart },
                ),
            },
            icon("cube", 14),
            "Back to 3D",
          )
        : null,
      retry
        ? h("button", { class: "bc-btn", type: "button", onClick: retry }, icon("refresh", 14), "Retry")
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
        icon("fit", 28, "bc-empty-icon"),
        h("h2", null, title),
        h("p", null, body),
        actions,
        renderDeclaredFitsSuggestions(declaredFits),
      ),
    );
    renderNeighboursCard();
  }

  function renderWorkspace(declaredFits) {
    clear(content);

    const m = currentMeasure;
    if (!m) {
      const hasNeighbours = Array.isArray(currentChoices?.neighbours) && currentChoices.neighbours.length > 0;
      const selectionTitle = currentSelectedPart?.title || currentName || "";
      renderAbsentState({
        title: !currentName
          ? "No part selected"
          : hasNeighbours
            ? `Choose a neighbouring solid for ${selectionTitle}`
            : `No clearance fit for ${selectionTitle}`,
        body: !currentName
          ? "Choose a part from Parts or open a declared fit below."
          : hasNeighbours
            ? "Pick a nearby solid below to measure minimum surface clearance and travel."
            : "This selection has no declared [[fit]] in bomcad.toml and no neighbouring solids reported.",
        declaredFits,
        show3D: Boolean(currentSelectedPart?.views?.includes("3d")),
      });
      return;
    }

    btnOpenMac.disabled = false;
    headerSub.textContent = `${m.a} vs ${m.b}`;

    // Declared fits quick strip when multiple exist
    if (declaredFits.length > 1) {
      const strip = h("div", { class: "bc-pill-strip", role: "tablist", "aria-label": "Declared fits" });
      for (const f of declaredFits) {
        const tone = fitStateTone(f.state);
        strip.appendChild(
          h(
            "button",
            {
              class: `bc-pill-tab ${f.id === currentName ? "is-active" : ""}`,
              type: "button",
              role: "tab",
              "aria-selected": String(f.id === currentName),
              onClick: () => ctx.navigate({ view: "fit", name: f.id, pose: currentPose }),
            },
            h("span", { class: `bc-dot bc-dot--${tone}` }),
            f.name || f.id,
          ),
        );
      }
      content.appendChild(strip);
    }

    // Verdict banner
    const verdict = h(
      "div",
      { class: `bc-banner bc-banner--${m.tone}` },
      h(
        "div",
        { class: "bc-banner-head" },
        h("span", { class: `bc-fit-badge bc-fit-badge--${m.state}` }, m.label),
        h("strong", null, `${m.a} vs ${m.b}`),
      ),
      m.summary ? h("p", { class: "bc-banner-copy" }, m.summary) : null,
      m.reasons.length
        ? h(
            "ul",
            { class: "bc-reasons-list" },
            ...m.reasons.map((r) => h("li", null, r)),
          )
        : null,
    );

    // KPI grid
    const travelText = m.travel
      ? m.travel.freeMm !== null
        ? m.travel.meantMm !== null
          ? `${formatMm(m.travel.freeMm, 1)} / ${formatMm(m.travel.meantMm, 1)}`
          : formatMm(m.travel.freeMm, 1)
        : "—"
      : "—";

    const kpis = h(
      "div",
      { class: "bc-kpi-grid" },
      kpiCard("Least Clearance", m.leastMm !== null ? formatMm(m.leastMm, 3) : "—", "Minimum surface gap"),
      kpiCard("Meant Range", m.meantText, "Target tolerance"),
      kpiCard("Interference", formatMm3(m.interferenceMm3), m.interferenceMm3 > 0 ? "Material overlap" : "No overlap"),
      kpiCard("Pull Travel", travelText, m.travel ? "Free along pull" : "No pull direction"),
    );

    // Metal heatmap render card with Seated / Apart pose toggle
    renderImgEl = h("img", {
      class: "bc-render-img",
      alt: `Fit clearance map for ${currentName}`,
    });
    renderSpinnerEl = h(
      "div",
      { class: "bc-render-busy" },
      h("div", { class: "bc-spinner" }),
      h("span", null, "Rendering clearance map…"),
    );

    const poseSeg = h(
      "div",
      { class: "bc-seg bc-seg--inline", role: "group", "aria-label": "Fit pose" },
      h(
        "button",
        {
          class: `bc-seg-btn ${currentPose === "seated" ? "is-active" : ""}`,
          type: "button",
          "aria-pressed": String(currentPose === "seated"),
          onClick: () => {
            if (currentPose === "seated") return;
            currentPose = "seated";
            notifyFitState();
            renderWorkspace(declaredFits);
            refreshRender();
          },
        },
        "Seated",
      ),
      h(
        "button",
        {
          class: `bc-seg-btn ${currentPose === "apart" ? "is-active" : ""}`,
          type: "button",
          "aria-pressed": String(currentPose === "apart"),
          onClick: () => {
            if (currentPose === "apart") return;
            currentPose = "apart";
            notifyFitState();
            renderWorkspace(declaredFits);
            refreshRender();
          },
        },
        "Apart",
      ),
    );

    const mapBtn = h(
      "button",
      {
        class: `bc-btn bc-btn--sm ${currentMap ? "is-active" : ""}`,
        type: "button",
        "aria-pressed": String(currentMap),
        onClick: () => {
          currentMap = !currentMap;
          notifyFitState();
          renderWorkspace(declaredFits);
          refreshRender();
        },
      },
      "Heatmap",
    );

    const renderCard = h(
      "div",
      { class: "bc-card bc-render-card" },
      h(
        "div",
        { class: "bc-card-toolbar" },
        h("span", { class: "bc-card-title" }, "Clearance View"),
        h("div", { class: "bc-ws-actions" }, poseSeg, mapBtn),
      ),
      h("div", { class: "bc-render-stage" }, renderImgEl, renderSpinnerEl),
      h(
        "div",
        { class: "bc-fit-legend" },
        legendSwatch("#E5484D", "Cuts"),
        legendSwatch("#F5A524", "Tight"),
        legendSwatch("#30A46C", "Fits"),
        legendSwatch("#8DA4EF", "Loose"),
      ),
    );

    content.append(verdict, kpis, renderCard);
    renderNeighboursCard();
  }

  function renderNeighboursCard() {
    const neighbours = Array.isArray(currentChoices?.neighbours) ? currentChoices.neighbours : [];
    const side = Array.isArray(currentChoices?.side) ? currentChoices.side[0] : null;
    if (!neighbours.length || !side) return;
    content.appendChild(
      h(
        "div",
        { class: "bc-card" },
        h(
          "div",
          { class: "bc-card-toolbar" },
          h("span", { class: "bc-card-title" }, `Nearby Solids (${neighbours.length})`),
        ),
        h(
          "div",
          { class: "bc-neighbour-list" },
          ...neighbours.slice(0, 12).map((n) =>
            h(
              "button",
              {
                class: "bc-neighbour-row",
                type: "button",
                onClick: () =>
                  ctx.navigate(
                    { view: "fit", name: `${side}+${n.name}`, pose: currentPose },
                    { keepSelectedPart: true },
                  ),
              },
              h("span", { class: "bc-mono" }, n.name),
              h("span", { class: "bc-num bc-soft" }, formatMm(n.mm, 2)),
            ),
          ),
        ),
      ),
    );
  }

  function legendSwatch(color, label) {
    return h(
      "span",
      { class: "bc-legend-item" },
      h("span", { class: "bc-legend-dot", style: { background: color } }),
      label,
    );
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

  function fitStateTone(state) {
    switch (String(state || "").toLowerCase()) {
      case "pass":
      case "fits":
        return "good";
      case "tight":
      case "measuring":
        return "warn";
      case "fail":
      case "cuts":
        return "bad";
      case "loose":
        return "info";
      default:
        return "muted";
    }
  }

  async function load(
    project,
    view = {},
    { checksData = null, partsData = null, force = false, assessment = null, selectedPart = null } = {},
  ) {
    const seq = ++loadSeq;
    currentProject = project;
    currentPose = view.pose === "apart" ? "apart" : "seated";
    currentMap = view.map === undefined ? true : Boolean(view.map);
    currentMeasure = null;
    currentChoices = null;
    currentSelectedPart = selectedPart || assessment?.part || null;

    const declaredFits = declaredFitsFromChecks(checksData);
    const targetName = view.name || assessment?.targetName || null;
    currentName = targetName;

    if (!project || assessment?.status === "no-selection" || !targetName) {
      populateFitSelector(declaredFits);
      renderAbsentState({
        title: "No part or fit selected",
        body: declaredFits.length
          ? "Choose a part from Parts or inspect one of the declared fits below."
          : "Declare a [[fit]] in bomcad.toml or select a part with neighbouring solids.",
        declaredFits,
      });
      return;
    }

    if (assessment?.status === "invalid-selection") {
      populateFitSelector(declaredFits);
      renderAbsentState({
        title: "Selection not found",
        body: assessment.reason || `"${targetName}" is not a part or declared fit in this project.`,
        declaredFits,
        tone: "error",
      });
      return;
    }

    headerSub.textContent = currentSelectedPart?.title || targetName;
    clear(content);
    content.appendChild(
      h(
        "div",
        { class: "bc-loading-row" },
        h("div", { class: "bc-spinner" }),
        `Measuring fit for ${currentSelectedPart?.title || targetName}…`,
      ),
    );

    try {
      const measureParams =
        view.moving && view.fixed
          ? cleanParams({ project, model: targetName, a: view.moving, b: view.fixed })
          : targetName.includes("+")
            ? (() => {
                const [a, b] = targetName.split("+");
                return cleanParams({ project, a, b });
              })()
            : cleanParams({ project, fit: targetName });

      const [choicesRes, measureRes] = await Promise.all([
        ctx.tunnel.call("fit.choices", cleanParams({ project, name: targetName })).catch(() => null),
        ctx.tunnel.call("fit.measure", measureParams).catch((err) => ({ _error: err })),
      ]);
      if (seq !== loadSeq) return;

      currentChoices = choicesRes;
      if (Array.isArray(choicesRes?.fits) && choicesRes.fits.length) {
        for (const f of choicesRes.fits) {
          if (!declaredFits.some((d) => d.id === f.id)) declaredFits.push(f);
        }
      }

      if (measureRes?._error) {
        currentMeasure = null;
        populateFitSelector(declaredFits);
        renderWorkspace(declaredFits);
        return;
      }

      currentMeasure = normalizeFitMeasure(measureRes);
      notifyFitState();
      populateFitSelector(declaredFits);
      renderWorkspace(declaredFits);
      refreshRender({ force });
    } catch (err) {
      if (seq !== loadSeq) return;
      populateFitSelector(declaredFits);
      renderAbsentState({
        title: `Could not measure fit for ${currentSelectedPart?.title || targetName}`,
        body: String(err?.message || err),
        declaredFits,
        tone: "error",
        show3D: Boolean(currentSelectedPart?.views?.includes("3d")),
        retry: () =>
          load(project, view, { checksData, partsData, force: true, assessment, selectedPart: currentSelectedPart }),
      });
    }
  }

  return { el: root, load, getView };
}
