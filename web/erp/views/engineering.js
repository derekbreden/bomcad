import { esc } from "../lib/format.js";
import { emptyState, errorBanner, loadingState } from "../lib/ui.js";
import { PART_MODES, PROJECT_SECTIONS, projectHash, projectLocation } from "../lib/navigation.js";

const ICONS = {
  parts: "m12 2 9 5v10l-9 5-9-5V7z M3 7l9 5 9-5 M12 12v10",
  materials: "M3 4h18v16H3z M7 9h1 M11 9h6 M7 15h1 M11 15h6",
  checks: "M22 12a10 10 0 1 1-10-10 10 10 0 0 1 10 10 M7 12l3 3 7-7",
  changes: "M3 5v6h6 M3 11a9 9 0 1 1 2 7 M12 7v5l4 2",
  guides: "M12 6Q8 3 2 4v15q6-1 10 2 4-3 10-2V4q-6-1-10 2z M12 6v15",
};
const MODES = { "3d": "3D", print: "Print", fit: "Fit" };
const title = key => key[0].toUpperCase() + key.slice(1);
const icon = key => `<svg aria-hidden="true" width="16" height="16" viewBox="0 0 24 24" fill="none" stroke="currentColor" stroke-width="1.7" stroke-linecap="round" stroke-linejoin="round"><path d="${ICONS[key]}"/></svg>`;
const option = (id, text, selected) => `<option value="${esc(id)}" ${id === selected ? "selected" : ""}>${esc(text)}</option>`;
const partButton = part => `<button type="button" class="eng-part" data-part="${esc(part.id)}">${esc(part.name || part.id)}<small>${esc(part.id)}</small></button>`;
const point = xyz => xyz?.map(x => x.toFixed(2)).join(", ") || "—";

export function selectPart(data, id) {
  const parts = new Map(data.parts.map(p => [p.id, p]));
  if (id) return parts.get(id);
  return data.roots.map(root => parts.get(root)).find(p => p?.model_url)
    || data.parts.find(p => p.model_url) || parts.get(data.roots[0]) || data.parts[0];
}

export function fitPair(part, view) {
  const names = part.scene_solids;
  const fits = (part.fits || []).filter(f => names.includes(f.a) && names.includes(f.b) && f.a !== f.b);
  const configured = fits.find(f => part.solids.includes(f.a) || part.solids.includes(f.b));
  if (names.includes(view.a) && names.includes(view.b) && view.a !== view.b) return [view.a, view.b];
  if (configured) return [configured.a, configured.b];
  const a = part.solids[0] || names[0];
  return [a, names.find(n => n !== a)];
}

export function gapReading(result) {
  const { gap_mm: gap, surface_distance_mm: distance, intersection_volume_mm3: volume } = result;
  if (result.surface_only || gap == null) return ["Surface distance", distance.toFixed(2) + " mm", "Surface measurement only. A solid clearance could not be established."];
  if (volume > 0) return ["Intersection", volume.toLocaleString("en-US", { maximumSignificantDigits: 5 }) + " mm³", "These bodies overlap."];
  return [gap === 0 ? "Contact" : "Clearance", gap.toFixed(2) + " mm", ""];
}

// Keep the same scale and plate coordinates while stepping through a print.
export function layerDrawing(segments, bounds) {
  if (!segments.length) return { bounds, image: emptyState("No extrusion on this layer") };
  const box = bounds ? [...bounds] : [Infinity, Infinity, -Infinity, -Infinity];
  let path = "";
  for (const [x1, y1, x2, y2] of segments) {
    if (![x1, y1, x2, y2].every(Number.isFinite)) throw new Error("Invalid toolpath coordinates.");
    box[0] = Math.min(box[0], x1, x2);
    box[1] = Math.min(box[1], y1, y2);
    box[2] = Math.max(box[2], x1, x2);
    box[3] = Math.max(box[3], y1, y2);
    path += `M${x1} ${y1}L${x2} ${y2}`;
  }
  const [left, bottom, right, top] = box;
  const margin = Math.max(right-left, top-bottom) * .09 + 0.1;
  const rect = [left-margin, -top-margin, right-left+margin*2, top-bottom+margin*2].join(" ");
  return { bounds: box, image: `<svg role="img" aria-label="Extrusion paths from the sliced print" viewBox="${rect}">
    <path transform="scale(1,-1)" d="${path}" stroke="currentColor" stroke-width=".28" fill="none" stroke-linecap="round"/></svg>` };
}

function projectRail(rail, data, view) {
  rail.innerHTML = `<div class="source-block">
    <span class="source-label">Project folder</span>
    <strong class="source-name">${esc(data.project)}</strong>
    <span class="source-detail">${data.parts.length.toLocaleString()} ${data.parts.length === 1 ? "part" : "parts"}</span>
    </div><div class="nav-group">${PROJECT_SECTIONS.map(key => {
      const current = key === view.section;
      return `<a class="nav-item${current ? " active" : ""}" ${current ? 'aria-current="page"' : ""}
        data-section="${key}" href="${esc(projectHash({ ...view, section: key }))}">${icon(key)}<span class="nav-label">${title(key)}</span></a>`;
    }).join("")}</div>`;
}

function header(section, data, part) {
  const chooser = section === "parts" || section === "materials";
  const options = section === "materials" ? data.parts.filter(p => p.bom.length || p === part) : data.parts;
  return `<header class="view-header eng-header"><h1 class="view-title">${title(section)}</h1>
    ${chooser && data.parts.length ? `<label>Part<select aria-label="Selected part" class="eng-choice">
    ${!part ? '<option disabled selected>Choose a part</option>' : ""}
    ${options.map(p => option(p.id, `${p.name || p.id} · ${p.id}`, part?.id)).join("")}</select></label>` : ""}
  </header>`;
}

export async function renderEngineering(stage, ctx, isStale) {
  if (isStale()) return;
  const rail = ctx.engineeringRail;
  const view = projectLocation(location.hash);
  const { section } = view;
  rail.innerHTML = '<div class="source-block"><span class="source-label">Project folder</span><strong class="source-name">Opening project…</strong></div>';
  let data;
  try {
    data = await ctx.api.get("/api/engineering");
  } catch (error) {
    if (!isStale()) {
      rail.querySelector("strong").textContent = ctx.health?.workspace_name || "Unavailable";
      stage.innerHTML = errorBanner(error, { context: "Could not open this project" });
    }
    return;
  }
  if (isStale()) return;
  const part = selectPart(data, view.part);
  if (part) view.part = part.id;
  const show = (push = false) => {
    const label = section === "parts" && part ? `${part.name} · ${MODES[view.mode]}` : title(section);
    ctx.setProject(data.project, label, view, push);
    for (const link of rail.querySelectorAll("a[data-section]")) {
      link.href = projectHash({ ...view, section: link.dataset.section });
    }
  };
  projectRail(rail, data, view);
  show();
  stage.innerHTML = header(section, data, part) + '<div class="eng-host"></div>';
  const host = stage.querySelector(".eng-host");
  const go = (id, target = "parts", mode = "3d") => {
    location.hash = projectHash({ section: target, part: id, mode });
  };
  stage.querySelector(".eng-choice")?.addEventListener("change", event => go(event.target.value, section, view.mode));
  if (!["parts", "materials"].includes(section)) {
    const { renderProjectReview } = await import("./review.js");
    if (!isStale()) return renderProjectReview(host, ctx, isStale, section);
    return;
  }
  if (!part) {
    host.innerHTML = view.part ? emptyState("Part unavailable", "Choose a part from this project.") :
      emptyState("No parts in this project", "Open a project with a parts catalog to inspect models and print layers.");
    return;
  }
  if (section === "materials") {
    if (!part.bom.length) {
      const parents = data.parts.filter(p => p.bom.some(row => row.part === part.id));
      host.innerHTML = emptyState("No bill of materials", "Choose an assembly or a made part with components.") +
        parents.map(partButton).join("");
      host.onclick = event => {
        const parent = event.target.closest("button[data-part]");
        if (parent) go(parent.dataset.part, "materials");
      };
      return;
    }
    const { renderMaterials } = await import("./materials.js");
    if (!isStale()) return renderMaterials(host, ctx, isStale, part, id => go(id));
    return;
  }
  return partView(host, ctx, isStale, data, part, view, show, go);
}

function partView(host, ctx, isStale, data, part, view, show, go) {
  const index = new Map(data.parts.map(p => [p.id, p]));
  const related = data.parts.filter(p => p.bom.some(row => row.part === part.id));
  const model = !!part.model_url;
  const hasPair = part.scene_solids.length > 1;
  const fullModel = part.solids.length === part.scene_solids.length;
  const children = part.bom.filter(row => index.has(row.part));
  const links = parts => parts.map(partButton).join("");
  const rowFor = solid => children.find(row => row.solids.includes(solid));
  const named = solid => {
    const child = index.get(rowFor(solid)?.part);
    return child && child.name.toLowerCase() !== solid.toLowerCase() ? `${child.name} · ${solid}` : solid;
  };
  host.innerHTML = `<div class="eng-info">
    <div><h2>${esc(part.name || part.id)}</h2><p>${esc([part.id, title(part.kind), part.description].filter(Boolean).join(" · "))}</p></div>
    <div class="eng-modes" role="group" aria-label="Part view">
    ${PART_MODES.map(mode => `<button type="button" data-view="${mode}" aria-pressed="${view.mode === mode}">${MODES[mode]}</button>`).join("")}</div>
  </div>
  <div class="eng-inspect">
    <div class="eng-viewport">
      <div class="eng-model">${model ? `<bomcad-viewer theme="${ctx.theme}" aria-label="${esc(part.name)}"></bomcad-viewer>` : ""}</div>
      <div class="eng-layer" hidden></div>
    </div>
    <div class="eng-panel"></div>
  </div>
  ${related.length ? `<section class="eng-related"><h3>Used in</h3>${links(related)}</section>` : ""}`;

  const $ = selector => host.querySelector(selector);
  const viewer = $("bomcad-viewer");
  const panel = $(".eng-panel");
  const layer = $(".eng-layer");
  const modelBox = $(".eng-model");
  const modelRequest = new AbortController();
  let modeRequest, layerTimer, layerBounds;
  let ready = false, pending = false, focus = part.solids, selected = null;
  const focusModel = (names, frame = false) => {
    focus = names;
    if (!ready) return;
    viewer.clear();
    if (names.length && names.length < part.scene_solids.length) viewer.only(names);
    if (frame) viewer.frame(names);
  };
  const loadModel = async () => {
    if (!model || ready || pending) return;
    pending = true;
    try {
      const url = ctx.api.buildUrl("/api/engineering/model", { part: part.id });
      const response = await fetch(url, {
        signal: modelRequest.signal, headers: ctx.api.headers({ Accept: "application/octet-stream" }),
        redirect: "error", cache: "no-store", mode: "same-origin",
      });
      if (!response.ok) throw new Error("The linked model is unavailable for this project or role.");
      const bytes = await response.arrayBuffer();
      if (isStale()) return;
      if (!customElements.get("bomcad-viewer")) throw new Error("The 3D viewer could not start.");
      await viewer.loadBytes(bytes, { file: part.id + ".mesh", name: part.name });
      if (isStale()) return;
      ready = true;
      focusModel(focus, !fullModel && view.mode === "3d");
    } catch (err) {
      if (!isStale()) modelBox.innerHTML = errorBanner(err, { context: "Could not display the model" });
    }
  };
  const updateSolid = solid => {
    selected = solid;
    const target = $(".eng-selection");
    if (!target) return;
    const child = index.get(rowFor(solid)?.part);
    target.innerHTML = child ? partButton(child) : esc(solid || "Select a body in the model.");
  };
  const revisionsSection = `<div class="eng-section eng-revisions-section">
    <h3>Revisions</h3>
    <p>Request local agent design revisions and review verified Fit, Slice, and Cost proposals for this part.</p>
    <button type="button" class="btn btn-subtle" data-revisions>Revision requests</button>
  </div>`;
  let revisionsTicket = 0;
  let revisionsCleanup = null;
  const disposeRevisions = () => {
    revisionsTicket++;
    if (typeof revisionsCleanup === "function") {
      try { revisionsCleanup(); } catch { /* noop */ }
      revisionsCleanup = null;
    }
  };
  const openRevisions = async () => {
    disposeRevisions();
    const ticket = revisionsTicket;
    const target = { id: part.id, name: part.name || part.id, kind: part.kind };
    const subtitle = [part.id, data.project].filter(Boolean).join(" · ");
    let closed = false;
    const stale = () => closed || isStale() || ticket !== revisionsTicket;
    const drawerBody = ctx.openDrawer?.({
      title: `Revision requests · ${target.name}`,
      subtitle,
      html: `<div class="eng-revisions-host">${loadingState("Loading revision requests…")}</div>`,
      rawText: "",
      onClose: () => {
        closed = true;
        if (ticket === revisionsTicket && typeof revisionsCleanup === "function") {
          try { revisionsCleanup(); } catch { /* noop */ }
          revisionsCleanup = null;
        }
      },
    });
    const revHost = drawerBody?.querySelector?.(".eng-revisions-host") || drawerBody;
    if (!revHost) return;
    try {
      const { renderRevisions } = await import("./revisions.js");
      if (stale()) return;
      const cleanup = await renderRevisions(revHost, ctx, stale, target);
      if (stale()) {
        if (typeof cleanup === "function") cleanup();
        return;
      }
      if (typeof cleanup === "function") revisionsCleanup = cleanup;
    } catch (err) {
      if (!stale()) {
        revHost.innerHTML = errorBanner(err, { context: "Could not load revision requests" });
      }
    }
  };
  viewer?.addEventListener("select", e => {
    if (view.mode === "3d") updateSolid(e.detail.solid);
  });
  host.addEventListener("click", e => {
    if (e.target.closest("[data-revisions]")) {
      void openRevisions();
      return;
    }
    const button = e.target.closest("[data-part]");
    if (button) go(button.dataset.part, "parts", button.dataset.mode);
  });

  function modelDetails() {
    if (!model) modelBox.innerHTML = emptyState("No model linked", "The catalog has no viewable geometry for this part.");
    panel.innerHTML = `${model ? `<div class="eng-section"><h3>Model</h3>
      <div class="eng-controls">
        <button class="btn btn-subtle" data-frame>Frame part</button>
        ${!fullModel ? '<button class="btn btn-subtle" data-whole>Show assembly</button>' : ""}
      </div><div class="eng-selection" aria-live="polite"></div></div>` : ""}
      <div class="eng-section">
      <h3>${children.length ? "Components" : "Part details"}</h3>
      ${children.length ? `<div class="eng-bom">${children.map(row =>
        `<div>${partButton(index.get(row.part))}<span>${esc(row.quantity)} ${esc(row.unit || "")}</span></div>`).join("")}</div>`
        : `<p>${esc(part.kind)} · ${esc(part.unit || "each")}</p>`}
      <button class="btn btn-subtle" data-plan>View materials</button></div>
      ${revisionsSection}`;
    updateSolid(selected);
    $("[data-frame]")?.addEventListener("click", () => focusModel(part.solids, true));
    $("[data-whole]")?.addEventListener("click", () => focusModel(part.scene_solids, true));
    $("[data-plan]").addEventListener("click", () => go(part.id, "materials", view.mode));
    focusModel(part.solids);
  }

  function fitDetails() {
    if (!hasPair) {
      panel.innerHTML = `<div class="eng-section">${emptyState("Fit needs two bodies", "Select an assembly or a component with shared geometry.")}</div>${revisionsSection}`;
      if (!model) modelBox.innerHTML = emptyState("No model linked");
      return;
    }
    const names = part.scene_solids;
    const presets = (part.fits || []).filter(f => names.includes(f.a) && names.includes(f.b) && f.a !== f.b);
    [view.a, view.b] = fitPair(part, view);
    panel.innerHTML = `<div class="eng-section eng-gap" role="status"></div>
      <div class="eng-section"><h3>Measure fit</h3>
      ${presets.length ? `<label>Declared fit<select class="eng-preset"><option value="">Custom pair</option>
        ${presets.map((f, i) => option(i, f.name)).join("")}</select></label>` : ""}
      ${["a", "b"].map(k => `<label>Body ${k.toUpperCase()}<select data-body="${k}">
        ${names.map(solid => option(solid, named(solid), view[k])).join("")}</select></label>`).join("")}
      <button class="btn btn-subtle" data-pair>Frame pair</button>
      </div>${revisionsSection}`;
    const a = $('[data-body="a"]'), b = $('[data-body="b"]'), preset = $(".eng-preset");
    const result = $(".eng-gap");
    const measure = async () => {
      modeRequest?.abort();
      modeRequest = new AbortController();
      const { signal } = modeRequest;
      view.a = a.value;
      view.b = b.value;
      if (preset) {
        const i = presets.findIndex(f => f.a === view.a && f.b === view.b);
        preset.value = i < 0 ? "" : String(i);
      }
      show();
      focusModel([view.a, view.b]);
      if (a.value === b.value) {
        result.textContent = "Choose two different bodies.";
        return;
      }
      result.textContent = "Measuring…";
      try {
        const gap = await ctx.api.get("/api/engineering/fit", { part: part.id, a: view.a, b: view.b }, { signal });
        if (isStale() || signal.aborted) return;
        const [label, reading, note] = gapReading(gap);
        result.innerHTML = `<h3>${label}</h3><strong>${esc(reading)}</strong>
          ${note ? `<p>${esc(note)}</p>` : ""}
          ${gap.point_a && gap.point_b ? `<details><summary>Closest points in mm</summary>
            <p>A · ${point(gap.point_a)}</p><p>B · ${point(gap.point_b)}</p></details>` : ""}`;
      } catch (err) {
        if (!signal.aborted && !isStale()) result.innerHTML = errorBanner(err, { context: "Could not measure fit" });
      }
    };
    a.onchange = b.onchange = measure;
    if (preset) preset.onchange = () => {
      const fit = presets[preset.value];
      if (!fit) return;
      a.value = fit.a;
      b.value = fit.b;
      measure();
    };
    $("[data-pair]").onclick = () => focusModel([a.value, b.value], true);
    measure();
  }

  function printDetails() {
    if (!part.print) {
      const prints = data.parts.filter(p => p.print);
      layer.innerHTML = emptyState("No sliced print for this part", prints.length ? "Choose a printed part to inspect its toolpath." : "This project has no linked print files.");
      panel.innerHTML = `<div class="eng-section"><h3>Printed parts</h3>
        ${prints.map(p => `<button class="eng-part" data-part="${esc(p.id)}" data-mode="print">${esc(p.name)}<small>${esc(p.id)}</small></button>`).join("") || "<p>None linked</p>"}</div>${revisionsSection}`;
      return;
    }
    panel.innerHTML = `<div class="eng-section"><h3>Sliced print</h3>
      <div class="eng-step"><button class="btn btn-subtle" data-prev aria-label="Previous layer" disabled>−</button>
      <label>Layer <input type="number" min="1" step="1" value="${view.layer}" disabled></label>
      <button class="btn btn-subtle" data-next aria-label="Next layer" disabled>+</button></div>
      <input type="range" min="1" max="1" value="1" aria-label="Print layer" disabled>
      <div class="eng-print-stats" role="status"></div></div>${revisionsSection}`;
    const slider = $('input[type="range"]'), number = $('input[type="number"]');
    const prev = $("[data-prev]"), next = $("[data-next]"), stats = $(".eng-print-stats");
    const read = async (n, delayed = false) => {
      modeRequest?.abort();
      clearTimeout(layerTimer);
      if (delayed) {
        layerTimer = setTimeout(() => read(n), 75);
        return;
      }
      modeRequest = new AbortController();
      const { signal } = modeRequest;
      layer.innerHTML = loadingState("Reading toolpath…");
      stats.textContent = "";
      try {
        const info = await ctx.api.get("/api/engineering/print", { part: part.id, layer: n }, { signal });
        if (signal.aborted || isStale()) return;
        const drawing = layerDrawing(info.segments, layerBounds);
        layerBounds = drawing.bounds;
        layer.innerHTML = drawing.image;
        slider.disabled = number.disabled = false;
        slider.max = number.max = info.layers;
        prev.disabled = info.layer <= 1;
        next.disabled = info.layer >= info.layers;
        slider.value = number.value = view.layer = info.layer;
        stats.innerHTML = `<h3>Layer ${info.layer} of ${info.layers}</h3>
          <strong>${info.z_mm.toFixed(2)} mm</strong><p>Print height</p>
          <p>${info.seconds.toFixed(1)} s · ${info.segments.length.toLocaleString()} extrusion segments</p>`;
        show();
      } catch (err) {
        if (signal.aborted || isStale()) return;
        layer.innerHTML = errorBanner(err, { context: "Could not read this layer" });
        if (n !== 1) {
          stats.innerHTML = '<button class="btn btn-subtle">Show first layer</button>';
          stats.querySelector("button").onclick = () => read(1);
        }
      }
    };
    slider.oninput = () => { number.value = slider.value; read(Number(slider.value), true); };
    number.onchange = () => read(Math.min(+number.max, Math.max(1, Math.floor(+number.value))));
    prev.onclick = () => read(Math.max(1, +slider.value - 1));
    next.onclick = () => read(Math.min(+slider.max, +slider.value + 1));
    read(view.layer);
  }

  function display(mode, push) {
    modeRequest?.abort();
    clearTimeout(layerTimer);
    view.mode = mode;
    show(push);
    for (const btn of host.querySelectorAll("[data-view]")) btn.setAttribute("aria-pressed", String(btn.dataset.view === mode));
    layer.hidden = mode !== "print";
    modelBox.hidden = mode === "print";
    if (mode === "print") printDetails();
    else {
      if (mode === "fit") fitDetails();
      else modelDetails();
      loadModel();
    }
  }
  $(".eng-modes").addEventListener("click", e => {
    const mode = e.target.closest("[data-view]")?.dataset.view;
    if (mode && mode !== view.mode) display(mode, true);
  });
  display(view.mode, false);
  return () => {
    disposeRevisions();
    modelRequest.abort();
    modeRequest?.abort();
    clearTimeout(layerTimer);
  };
}
