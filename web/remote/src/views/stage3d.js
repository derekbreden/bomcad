// Full-bleed interactive 3D Stage powered by <bomcad-viewer no-worker transparent>.
// Includes floating Liquid Glass toolbar, camera presets, solids visibility drawer,
// part mode switcher (3D / Print / Fit), version/compare pill, and Pick Bar.

import {
  buildSceneUrl,
  buildRenderUrl,
  sniffSceneFilename,
  summarizePick,
} from "../api.js";
import { h, clear, icon, copyText } from "../dom.js";

const CAMERA_PRESETS = [
  { id: "iso", label: "Iso", angles: "-45,35.264" },
  { id: "top", label: "Top", angles: "-90,89.9" },
  { id: "front", label: "Front", angles: "-90,0" },
  { id: "right", label: "Right", angles: "0,0" },
  { id: "back", label: "Back", angles: "90,0" },
  { id: "left", label: "Left", angles: "180,0" },
];

export function createStage3D(ctx) {
  const root = h("section", { class: "bc-stage3d", "aria-label": "3D Stage" });
  const viewer = document.createElement("bomcad-viewer");
  viewer.setAttribute("no-worker", "");
  viewer.setAttribute("transparent", "");
  viewer.setAttribute("theme", ctx.getEffectiveTheme());
  viewer.className = "bc-viewer-el";

  // Top floating bar: version/compare pill (left), camera/tool pills (right)
  const topLeft = h("div", { class: "bc-stage-hud-left" });
  const versionBanner = h("div", { class: "bc-glass bc-version-pill hidden" });
  topLeft.append(versionBanner);

  // Floating Liquid Glass toolbar
  const toolbar = h("div", { class: "bc-stage-hud-right" });
  const btnOrbit = h(
    "button",
    {
      class: "bc-seg-btn is-active",
      type: "button",
      title: "Select / Orbit mode",
      "aria-pressed": "true",
      onClick: () => setInteractionMode("select"),
    },
    icon("orbit", 15),
    h("span", null, "Orbit"),
  );
  const btnPick = h(
    "button",
    {
      class: "bc-seg-btn",
      type: "button",
      title: "Pick a face or edge (P)",
      "aria-pressed": "false",
      onClick: () => setInteractionMode("pick"),
    },
    icon("pick", 15),
    h("span", null, "Pick"),
  );
  const modeSeg = h("div", { class: "bc-glass bc-seg", role: "group", "aria-label": "Pointer mode" }, btnOrbit, btnPick);

  const btnFrame = h(
    "button",
    {
      class: "bc-glass bc-tool-btn",
      type: "button",
      title: "Frame model (F)",
      "aria-label": "Frame model",
      onClick: () => viewer.frame(),
    },
    icon("frame", 15),
    h("span", { class: "bc-tool-label" }, "Frame"),
  );

  let allXray = false;
  const btnXray = h(
    "button",
    {
      class: "bc-glass bc-tool-btn",
      type: "button",
      title: "Toggle X-Ray",
      "aria-pressed": "false",
      onClick: () => toggleAllXray(),
    },
    icon("xray", 15),
    h("span", { class: "bc-tool-label" }, "X-Ray"),
  );

  // Camera presets dropdown
  let cameraMenuOpen = false;
  const cameraMenu = h("div", { class: "bc-glass bc-popover bc-cam-menu hidden", role: "menu" });
  for (const preset of CAMERA_PRESETS.slice(0, 4)) {
    cameraMenu.appendChild(
      h(
        "button",
        {
          class: "bc-menu-item",
          type: "button",
          onClick: () => {
            applyCameraPreset(preset.angles);
            closePopovers();
          },
        },
        preset.label,
      ),
    );
  }
  const btnCam = h(
    "button",
    {
      class: "bc-glass bc-tool-btn",
      type: "button",
      title: "Camera presets",
      "aria-expanded": "false",
      onClick: (e) => {
        e.stopPropagation();
        const next = !cameraMenuOpen;
        closePopovers();
        cameraMenuOpen = next;
        cameraMenu.classList.toggle("hidden", !cameraMenuOpen);
        btnCam.setAttribute("aria-expanded", String(cameraMenuOpen));
      },
    },
    icon("cube", 15),
    h("span", { class: "bc-tool-label" }, "View"),
    icon("chevronDown", 13),
  );
  const camWrap = h("div", { class: "bc-popover-anchor" }, btnCam, cameraMenu);

  // Solids popover
  let solidsOpen = false;
  const solidsListEl = h("div", { class: "bc-solids-list" });
  const solidsSearch = h("input", {
    class: "bc-input bc-input--sm",
    type: "search",
    placeholder: "Filter solids…",
    "aria-label": "Filter solids",
    onInput: () => renderSolidsPopover(),
  });
  const solidsPopover = h(
    "div",
    { class: "bc-glass bc-popover bc-solids-popover hidden", onClick: (e) => e.stopPropagation() },
    h(
      "div",
      { class: "bc-popover-head" },
      h("strong", null, "Solids"),
      h(
        "button",
        {
          class: "bc-link-btn",
          type: "button",
          onClick: () => resetSolids(),
        },
        "Show all",
      ),
    ),
    solidsSearch,
    solidsListEl,
  );
  const solidsCountBadge = h("span", { class: "bc-badge-num" }, "0");
  const btnSolids = h(
    "button",
    {
      class: "bc-glass bc-tool-btn",
      type: "button",
      title: "Solids visibility",
      "aria-expanded": "false",
      onClick: (e) => {
        e.stopPropagation();
        const next = !solidsOpen;
        closePopovers();
        solidsOpen = next;
        solidsPopover.classList.toggle("hidden", !solidsOpen);
        btnSolids.setAttribute("aria-expanded", String(solidsOpen));
        if (solidsOpen) renderSolidsPopover();
      },
    },
    icon("layers", 15),
    h("span", { class: "bc-tool-label" }, "Solids"),
    solidsCountBadge,
  );
  const solidsWrap = h("div", { class: "bc-popover-anchor" }, btnSolids, solidsPopover);

  toolbar.append(modeSeg, btnFrame, btnXray, camWrap, solidsWrap);

  const hudTop = h("div", { class: "bc-stage-hud-top" }, topLeft, toolbar);

  // Metal Compare overlay (when view.compare is active, allow viewing the Metal difference render)
  const compareOverlay = h("div", { class: "bc-compare-render hidden" });

  // Loading / Empty overlay
  const overlay = h("div", { class: "bc-stage-overlay hidden" });

  // Stats chip bottom-left
  const statsChip = h("div", { class: "bc-glass bc-stage-stats hidden" });

  // Pick Bar bottom floating capsule
  const pickSummaryEl = h("span", { class: "bc-pick-summary-text" });
  const pickCodeEl = h("pre", { class: "bc-pick-code hidden" });
  let pickExpanded = false;
  const btnTogglePickCode = h(
    "button",
    {
      class: "bc-icon-btn bc-icon-btn--sm",
      type: "button",
      title: "Show full pick text",
      onClick: () => {
        pickExpanded = !pickExpanded;
        pickCodeEl.classList.toggle("hidden", !pickExpanded);
      },
    },
    icon("chevronDown", 14),
  );
  const btnCopyPick = h(
    "button",
    {
      class: "bc-btn bc-btn--primary bc-btn--sm",
      type: "button",
      onClick: async () => {
        if (!currentPick?.text) return;
        const ok = await copyText(currentPick.text);
        ctx.toast(ok ? "Copied pick to clipboard" : "Could not copy pick", ok ? "good" : "warn");
      },
    },
    icon("copy", 14),
    "Copy Pick",
  );
  const btnOpenMac = h(
    "button",
    {
      class: "bc-btn bc-btn--sm",
      type: "button",
      title: "Open this view on your Mac",
      onClick: () => {
        const viewPayload = currentView ? { ...currentView } : null;
        if (viewPayload && currentPick?.text) {
          viewPayload.pick = currentPick.text.split("\n").filter((l) => !l.startsWith("file:"));
        }
        ctx.openOnMac(viewPayload);
      },
    },
    icon("mac", 14),
    "Open on Mac",
  );
  const btnClearPick = h(
    "button",
    {
      class: "bc-icon-btn bc-icon-btn--sm",
      type: "button",
      title: "Clear selection (Esc)",
      onClick: () => {
        viewer.clear();
        clearPickBar();
      },
    },
    icon("close", 14),
  );
  const pickBar = h(
    "div",
    { class: "bc-glass bc-pickbar hidden", role: "region", "aria-label": "Selected geometry" },
    h(
      "div",
      { class: "bc-pickbar-row" },
      h(
        "div",
        { class: "bc-pickbar-label" },
        h("span", { class: "bc-pick-dot", "aria-hidden": "true" }),
        pickSummaryEl,
        btnTogglePickCode,
      ),
      h("div", { class: "bc-pickbar-actions" }, btnCopyPick, btnOpenMac, btnClearPick),
    ),
    pickCodeEl,
  );

  root.append(viewer, compareOverlay, overlay, hudTop, statsChip, pickBar);

  // Close popovers on outside click
  const onDocClick = () => closePopovers();
  document.addEventListener("click", onDocClick);

  let currentProject = null;
  let currentView = null;
  let currentPart = null;
  let currentPick = null;
  let loadedKey = null;
  let loadSeq = 0;

  function closePopovers() {
    if (cameraMenuOpen) {
      cameraMenuOpen = false;
      cameraMenu.classList.add("hidden");
      btnCam.setAttribute("aria-expanded", "false");
    }
    if (solidsOpen) {
      solidsOpen = false;
      solidsPopover.classList.add("hidden");
      btnSolids.setAttribute("aria-expanded", "false");
    }
  }

  function setInteractionMode(mode) {
    const m = mode === "pick" ? "pick" : "select";
    viewer.setAttribute("mode", m);
    btnOrbit.classList.toggle("is-active", m === "select");
    btnOrbit.setAttribute("aria-pressed", String(m === "select"));
    btnPick.classList.toggle("is-active", m === "pick");
    btnPick.setAttribute("aria-pressed", String(m === "pick"));
  }

  function applyCameraPreset(angles) {
    viewer.removeAttribute("view");
    viewer.setAttribute("view", angles);
  }

  function repaintViewer() {
    // Calling highlight([]) invokes #paintAll() inside <bomcad-viewer>
    if (typeof viewer.highlight === "function") {
      viewer.highlight([]);
    }
    notifySolidsChanged();
  }

  function toggleAllXray() {
    if (!viewer.solids?.length) return;
    allXray = !allXray;
    if (allXray) {
      for (const s of viewer.solids) viewer.state.xray.add(s.index);
    } else {
      viewer.state.xray.clear();
    }
    btnXray.classList.toggle("is-active", allXray);
    btnXray.setAttribute("aria-pressed", String(allXray));
    repaintViewer();
  }

  function resetSolids() {
    if (!viewer.solids?.length) return;
    allXray = false;
    btnXray.classList.remove("is-active");
    btnXray.setAttribute("aria-pressed", "false");
    viewer.state.hidden.clear();
    viewer.state.xray.clear();
    viewer.state.lit.clear();
    viewer.selected = -1;
    repaintViewer();
    renderSolidsPopover();
  }

  function getSolidsSnapshot() {
    if (!viewer.solids?.length) return [];
    const { hidden, xray, lit } = viewer.state || { hidden: new Set(), xray: new Set(), lit: new Set() };
    return viewer.solids.map((s) => ({
      index: s.index,
      name: s.name,
      hidden: hidden.has(s.index),
      xray: xray.has(s.index),
      lit: lit.has(s.index) || viewer.selected === s.index,
      triangles: s.data?.indices ? Math.round(s.data.indices.length / 3) : 0,
    }));
  }

  function notifySolidsChanged() {
    const list = getSolidsSnapshot();
    solidsCountBadge.textContent = String(list.length);
    ctx.onSolidsChanged?.(list);
  }

  function toggleSolidHidden(index) {
    if (!viewer.state) return;
    if (viewer.state.hidden.has(index)) viewer.state.hidden.delete(index);
    else viewer.state.hidden.add(index);
    repaintViewer();
    renderSolidsPopover();
  }

  function soloSolid(index) {
    if (!viewer.solids?.length) return;
    const s = viewer.solids[index];
    if (!s) return;
    const alreadySolo =
      !viewer.state.hidden.has(index) &&
      !viewer.state.xray.has(index) &&
      viewer.solids.every((other) => other.index === index || viewer.state.xray.has(other.index));
    if (alreadySolo) {
      viewer.state.xray.clear();
      viewer.state.lit.clear();
      viewer.frame();
    } else {
      viewer.state.hidden.delete(index);
      viewer.only([s.name]);
      viewer.frame([s.name]);
    }
    repaintViewer();
    renderSolidsPopover();
  }

  function highlightSolid(index) {
    if (!viewer.solids?.length) return;
    const s = viewer.solids[index];
    if (!s) return;
    if (viewer.state.lit.has(index)) viewer.state.lit.delete(index);
    else {
      viewer.state.lit.add(index);
      viewer.frame([s.name]);
    }
    repaintViewer();
    renderSolidsPopover();
  }

  function renderSolidsPopover() {
    clear(solidsListEl);
    const query = solidsSearch.value.trim().toLowerCase();
    const list = getSolidsSnapshot().filter((s) => !query || s.name.toLowerCase().includes(query));
    if (!list.length) {
      solidsListEl.appendChild(h("div", { class: "bc-muted-empty" }, "No matching solids."));
      return;
    }
    for (const s of list) {
      const row = h(
        "div",
        { class: `bc-solid-row ${s.hidden ? "is-hidden" : ""} ${s.lit ? "is-lit" : ""}` },
        h(
          "button",
          {
            class: "bc-icon-btn bc-icon-btn--xs",
            type: "button",
            title: s.hidden ? "Show solid" : "Hide solid",
            onClick: () => toggleSolidHidden(s.index),
          },
          icon(s.hidden ? "eyeOff" : "eye", 14),
        ),
        h(
          "button",
          {
            class: "bc-solid-name",
            type: "button",
            title: `Focus ${s.name}`,
            onClick: () => highlightSolid(s.index),
          },
          s.name,
        ),
        h(
          "button",
          {
            class: "bc-chip-btn",
            type: "button",
            title: "Isolate solid",
            onClick: () => soloSolid(s.index),
          },
          "Solo",
        ),
      );
      solidsListEl.appendChild(row);
    }
  }

  function showPickBar(text, summary) {
    currentPick = { text, summary };
    pickSummaryEl.textContent = summary;
    pickCodeEl.textContent = text;
    pickBar.classList.remove("hidden");
  }

  function clearPickBar() {
    currentPick = null;
    pickExpanded = false;
    pickCodeEl.classList.add("hidden");
    pickBar.classList.add("hidden");
  }

  function showOverlay(title, subtitle, { error = false, action = null, secondaryAction = null, loading = false } = {}) {
    clear(overlay);
    const actionsRow =
      action || secondaryAction
        ? h(
            "div",
            { class: "bc-overlay-actions" },
            action
              ? h(
                  "button",
                  { class: "bc-btn bc-btn--primary", type: "button", onClick: action.onClick },
                  action.label,
                )
              : null,
            secondaryAction
              ? h(
                  "button",
                  { class: "bc-btn", type: "button", onClick: secondaryAction.onClick },
                  secondaryAction.label,
                )
              : null,
          )
        : null;
    const card = h(
      "div",
      { class: `bc-glass bc-overlay-card ${error ? "is-error" : ""}`, role: error ? "alert" : "status" },
      loading ? h("div", { class: "bc-spinner", "aria-hidden": "true" }) : null,
      h("div", { class: "bc-overlay-title" }, title),
      subtitle ? h("p", { class: "bc-overlay-body" }, subtitle) : null,
      actionsRow,
    );
    overlay.appendChild(card);
    overlay.classList.remove("hidden");
  }

  function hideOverlay() {
    overlay.classList.add("hidden");
  }

  function renderVersionBanner(view) {
    clear(versionBanner);
    if (!view?.was && !view?.compare) {
      versionBanner.classList.add("hidden");
      compareOverlay.classList.add("hidden");
      return;
    }
    const label = view.compare
      ? `Comparing (${view.compare})`
      : `Earlier version ${String(view.was).slice(0, 8)}`;
    versionBanner.append(
      h("span", { class: "bc-version-dot" }),
      h("span", null, label),
      h(
        "button",
        {
          class: "bc-link-btn",
          type: "button",
          onClick: () => ctx.navigate({ view: "3d", name: view.name }),
        },
        "Current",
      ),
    );
    versionBanner.classList.remove("hidden");
  }

  function applyViewOptions(view) {
    if (!view) return;
    viewer.clear();
    if (Array.isArray(view.only) && view.only.length) viewer.only(view.only);
    if (Array.isArray(view.xray) && view.xray.length) viewer.xray(view.xray);
    if (Array.isArray(view.highlight) && view.highlight.length) viewer.highlight(view.highlight);
    if (Array.isArray(view.select) && view.select.length) viewer.select(view.select[0]);
    if (Array.isArray(view.hide) && view.hide.length && viewer.solids?.length) {
      for (const s of viewer.solids) {
        if (view.hide.includes(s.name)) viewer.state.hidden.add(s.index);
      }
      repaintViewer();
    }
    if (view.camera) {
      const preset = CAMERA_PRESETS.find((p) => p.id === view.camera);
      if (preset) applyCameraPreset(preset.angles);
    }
    if (Array.isArray(view.pick) && view.pick.length) {
      viewer.find(view.pick.join("\n"));
    }
  }

  // Viewer DOM events
  viewer.addEventListener("load", ({ detail }) => {
    const count = detail.solids?.length ?? 0;
    const tris = Number(detail.triangles || 0).toLocaleString("en-US");
    statsChip.textContent = `${count} solid${count === 1 ? "" : "s"} · ${tris} tris`;
    statsChip.classList.remove("hidden");
    notifySolidsChanged();
  });

  viewer.addEventListener("pick", ({ detail }) => {
    if (!detail?.text) return;
    showPickBar(detail.text, summarizePick(detail));
  });

  viewer.addEventListener("select", ({ detail }) => {
    if (!detail?.solid) {
      if (!viewer.pick) clearPickBar();
      notifySolidsChanged();
      return;
    }
    const file = viewer.getAttribute("file") || currentView?.name || "";
    const lines = [];
    if (file) lines.push(`file: ${file}`);
    lines.push(`solid: ${detail.solid}`);
    showPickBar(lines.join("\n"), `solid · ${detail.solid}`);
    notifySolidsChanged();
  });

  async function load(project, view, part = null, { force = false, assessment = null } = {}) {
    currentProject = project;
    currentView = view;
    currentPart = part;
    clearPickBar();
    closePopovers();
    renderVersionBanner(view);

    if (!project || !view?.name || assessment?.status === "no-selection") {
      compareOverlay.classList.add("hidden");
      statsChip.classList.add("hidden");
      showOverlay("No part selected", "Choose a part from Parts to inspect its 3D model.", {
        action: { label: "Browse Parts", onClick: () => ctx.navigate({ view: "parts" }) },
      });
      return;
    }

    if (assessment?.status === "invalid-selection") {
      compareOverlay.classList.add("hidden");
      statsChip.classList.add("hidden");
      loadedKey = null;
      showOverlay(
        "Selection not found",
        assessment.reason || `"${view.name}" is not available in this project.`,
        {
          action: { label: "Browse Parts", onClick: () => ctx.navigate({ view: "parts" }) },
        },
      );
      return;
    }

    if (assessment?.status === "absent-model") {
      compareOverlay.classList.add("hidden");
      statsChip.classList.add("hidden");
      loadedKey = null;
      showOverlay(
        `No 3D model for ${part?.title || view.name}`,
        assessment.reason || "This catalog entry does not include 3D geometry.",
        {
          action: { label: "Open Details", onClick: () => ctx.openInspector?.() },
          secondaryAction: { label: "Browse Parts", onClick: () => ctx.navigate({ view: "parts" }) },
        },
      );
      return;
    }

    // If this is a compare view, render the Metal difference image cleanly alongside an option to inspect 3D
    if (view.compare) {
      const seq = ++loadSeq;
      showOverlay("Rendering comparison…", `${view.name} (${view.compare})`, { loading: true });
      try {
        const w = Math.min(1600, Math.max(800, Math.round((root.clientWidth || 960) * 1.5)));
        const hPx = Math.min(1200, Math.max(600, Math.round((root.clientHeight || 720) * 1.5)));
        const urlPath = buildRenderUrl(project, view, w, hPx);
        const asset = await ctx.assets.getUrl(urlPath, { force, fallbackType: "image/png" });
        if (seq !== loadSeq) return;
        clear(compareOverlay);
        compareOverlay.append(
          h("img", { src: asset.url, alt: `Comparison of ${view.name}`, class: "bc-compare-img" }),
        );
        compareOverlay.classList.remove("hidden");
        hideOverlay();
      } catch (err) {
        if (seq !== loadSeq) return;
        showOverlay("Could not render comparison", String(err?.message || err), { error: true });
      }
      return;
    }

    compareOverlay.classList.add("hidden");

    const baseSceneView = { view: "3d", name: view.name };
    if (view.was) baseSceneView.was = view.was;
    const key = `${project}::${JSON.stringify(baseSceneView)}`;
    if (!force && loadedKey === key && viewer.solids?.length) {
      hideOverlay();
      applyViewOptions(view);
      notifySolidsChanged();
      return;
    }

    const seq = ++loadSeq;
    allXray = false;
    btnXray.classList.remove("is-active");
    btnXray.setAttribute("aria-pressed", "false");
    showOverlay("Loading 3D model…", part?.title || view.name, { loading: true });

    try {
      const assetPath = buildSceneUrl(project, baseSceneView);
      const res = await ctx.tunnel.getAsset(assetPath);
      if (seq !== loadSeq) return;
      const bytes = res.bytes instanceof Uint8Array ? res.bytes : new Uint8Array(res.bytes || []);
      if (!bytes.length) throw new Error("Empty 3D model response from laptop.");

      const sniffed = sniffSceneFilename(bytes, view.name);
      await viewer.loadBytes(bytes, { name: sniffed });
      if (seq !== loadSeq) return;
      // Preserve human-friendly part name/file for pick text after decode succeeds
      viewer.setAttribute("file", view.name);
      loadedKey = key;
      hideOverlay();
      applyViewOptions(view);
      notifySolidsChanged();
    } catch (err) {
      if (seq !== loadSeq) return;
      loadedKey = null;
      statsChip.classList.add("hidden");
      showOverlay("Could not load 3D model", String(err?.message || err), {
        error: true,
        action: { label: "Retry", onClick: () => load(project, view, part, { force: true, assessment }) },
        secondaryAction: { label: "Browse Parts", onClick: () => ctx.navigate({ view: "parts" }) },
      });
    }
  }

  function setTheme(theme) {
    viewer.setAttribute("theme", theme === "dark" ? "dark" : "light");
  }

  function destroy() {
    document.removeEventListener("click", onDocClick);
  }

  return {
    el: root,
    load,
    setTheme,
    clearPick: () => {
      viewer.clear?.();
      clearPickBar();
      closePopovers();
    },
    getSolids: getSolidsSnapshot,
    toggleSolidHidden,
    soloSolid,
    highlightSolid,
    resetSolids,
    invalidateCache: () => {
      loadedKey = null;
    },
    destroy,
  };
}
