// Fit Workspace: declared fits & neighbour chooser, color-coded clearance verdict,
// KPI cards, Seated/Apart Metal clearance heatmap PNG, and Open in 3D / Mac actions.

import {
  buildRenderUrl,
  cleanParams,
  formatMm,
  formatMm3,
  normalizeFitMeasure,
} from "../api.js";
import { h, clear, icon } from "../dom.js";

export function createFitView(ctx) {
  const root = h("section", { class: "bc-workspace bc-fit", "aria-label": "Fit analysis" });

  let currentProject = null;
  let currentName = null;
  let currentPose = "seated";
  let currentMap = true;
  let currentMeasure = null;
  let currentChoices = null;
  let renderSeq = 0;

  const fitSelect = h("select", {
    class: "bc-select",
    "aria-label": "Choose declared fit",
    onChange: () => {
      const val = fitSelect.value;
      if (val) ctx.navigate({ view: "fit", name: val, pose: currentPose });
    },
  });

  const btnOpen3D = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      onClick: () => {
        if (!currentMeasure?.view) return;
        const target = currentName?.includes("+")
          ? currentName.split("+")[0]
          : currentMeasure.a.split(",")[0]?.trim() || currentName;
        if (target) ctx.navigate({ view: "3d", name: target });
      },
    },
    icon("cube", 14),
    "Open in 3D",
  );

  const btnOpenMac = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      onClick: () => ctx.openOnMac(buildFitViewObj()),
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
      h("h1", { class: "bc-ws-title" }, "Fit"),
      h("div", { class: "bc-ws-actions" }, fitSelect, btnOpen3D, btnOpenMac),
    ),
  );

  const content = h("div", { class: "bc-ws-scroll bc-fit-body" });
  root.append(header, content);

  let renderImgEl = null;
  let renderSpinnerEl = null;

  function buildFitViewObj() {
    const view = {
      view: "fit",
      name: currentName,
      pose: currentPose,
      map: currentMap,
    };
    return view;
  }

  async function refreshRender({ force = false } = {}) {
    if (!currentProject || !currentName || !renderImgEl) return;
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
      fitSelect.appendChild(h("option", { value: currentName, selected: true }, currentName));
    }
    for (const f of list) {
      const suffix = f.state && f.state !== "unmeasured" ? ` · ${f.state}` : "";
      fitSelect.appendChild(
        h("option", { value: f.id, selected: f.id === currentName }, `${f.name || f.id}${suffix}`),
      );
    }
    fitSelect.classList.toggle("hidden", fitSelect.options.length === 0);
  }

  function renderWorkspace(declaredFits) {
    clear(content);

    // Declared fits quick strip when multiple exist
    if (declaredFits.length > 1) {
      const strip = h("div", { class: "bc-pill-strip" });
      for (const f of declaredFits) {
        const tone = fitStateTone(f.state);
        strip.appendChild(
          h(
            "button",
            {
              class: `bc-pill-tab ${f.id === currentName ? "is-active" : ""}`,
              type: "button",
              onClick: () => ctx.navigate({ view: "fit", name: f.id, pose: currentPose }),
            },
            h("span", { class: `bc-dot bc-dot--${tone}` }),
            f.name || f.id,
          ),
        );
      }
      content.appendChild(strip);
    }

    const m = currentMeasure;
    if (!m) {
      content.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("fit", 28, "bc-empty-icon"),
          h("h2", null, "No fit selected"),
          h(
            "p",
            null,
            declaredFits.length
              ? "Choose a declared fit above to inspect clearances and travel."
              : "Declare a [[fit]] in bomcad.toml or choose a part with neighbouring solids.",
          ),
        ),
      );
      renderNeighboursCard();
      return;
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
        h("div", { class: "bc-card-toolbar" }, h("span", { class: "bc-card-title" }, `Nearby Solids (${neighbours.length})`)),
        h(
          "div",
          { class: "bc-neighbour-list" },
          ...neighbours.slice(0, 12).map((n) =>
            h(
              "button",
              {
                class: "bc-neighbour-row",
                type: "button",
                onClick: () => ctx.navigate({ view: "fit", name: `${side}+${n.name}`, pose: currentPose }),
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

  async function load(project, view = {}, { checksData = null, partsData = null, force = false } = {}) {
    currentProject = project;
    currentPose = view.pose === "apart" ? "apart" : "seated";
    currentMap = view.map === undefined ? true : Boolean(view.map);
    currentMeasure = null;
    currentChoices = null;

    // Collect declared fits from checks list (fit:<id>)
    const declaredFits = (checksData?.checks || [])
      .filter((c) => c.kind === "fit" && c.id.startsWith("fit:"))
      .map((c) => ({ id: c.id.slice(4), name: c.title, state: c.state }));

    let targetName = view.name || null;
    if (!targetName && declaredFits.length > 0) {
      targetName = declaredFits[0].id;
    }
    if (!targetName && partsData?.all?.length) {
      const fitPart = partsData.all.find((p) => p.views.includes("fit"));
      if (fitPart) targetName = fitPart.name;
    }
    currentName = targetName;

    if (!project || !targetName) {
      populateFitSelector(declaredFits);
      renderWorkspace(declaredFits);
      return;
    }

    clear(content);
    content.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), `Measuring fit ${targetName}…`),
    );

    try {
      // Load fit.choices in parallel with fit.measure
      const measureParams = view.moving && view.fixed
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

      currentChoices = choicesRes;
      if (Array.isArray(choicesRes?.fits) && choicesRes.fits.length) {
        for (const f of choicesRes.fits) {
          if (!declaredFits.some((d) => d.id === f.id)) declaredFits.push(f);
        }
      }

      if (measureRes?._error) {
        // If user opened a part with no declared fit yet, show its neighbours so they can pick a counterpart
        if (choicesRes?.neighbours?.length) {
          currentMeasure = null;
          populateFitSelector(declaredFits);
          renderWorkspace(declaredFits);
          return;
        }
        throw measureRes._error;
      }

      currentMeasure = normalizeFitMeasure(measureRes);
      populateFitSelector(declaredFits);
      renderWorkspace(declaredFits);
      refreshRender({ force });
    } catch (err) {
      populateFitSelector(declaredFits);
      clear(content);
      content.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          icon("fit", 28, "bc-empty-icon"),
          h("h2", null, "Could not measure fit"),
          h("p", null, String(err?.message || err)),
        ),
      );
      renderNeighboursCard();
    }
  }

  return { el: root, load };
}
