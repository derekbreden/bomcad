// Changes Workspace: recorded design changes with interactive Before / After wipe slider,
// side-by-side & flip comparison modes, plus Modified on Disk models with compare.summary & Metal diff render.

import {
  buildChangePicUrl,
  buildRenderUrl,
  cleanParams,
  formatMm,
  formatMm3,
  formatTimestamp,
  normalizeChanges,
} from "../api.js";
import { h, clear, icon } from "../dom.js";

export function createChangesView(ctx) {
  const root = h("section", { class: "bc-workspace bc-changes", "aria-label": "Changes" });

  let currentProject = null;
  let changesList = [];
  let onDiskList = [];
  let activeChange = null;
  let compareMode = "wipe"; // "wipe" | "side" | "flip"

  const header = h(
    "div",
    { class: "bc-ws-header" },
    h("div", { class: "bc-ws-title-row" }, h("h1", { class: "bc-ws-title" }, "Changes")),
  );

  const body = h("div", { class: "bc-ws-scroll bc-changes-body" });
  root.append(header, body);

  function renderMain() {
    clear(body);

    if (!changesList.length && !onDiskList.length) {
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("changes", 28, "bc-empty-icon"),
          h("h2", null, "No changes recorded"),
          h("p", null, "Modified models on disk and recorded before/after design changes appear here."),
        ),
      );
      return;
    }

    // 1. Modified on Disk section
    if (onDiskList.length > 0) {
      const diskCards = h("div", { class: "bc-disk-list" });
      for (const item of onDiskList) {
        diskCards.appendChild(renderDiskCard(item));
      }
      body.appendChild(
        h(
          "section",
          { class: "bc-section-block" },
          h(
            "header",
            { class: "bc-section-head" },
            h("h2", null, "Modified on Disk"),
            h("span", { class: "bc-section-count bc-num" }, String(onDiskList.length)),
          ),
          diskCards,
        ),
      );
    }

    // 2. Recorded Design Changes section
    if (changesList.length > 0) {
      const pillRow = h("div", { class: "bc-pill-strip" });
      for (const ch of changesList) {
        pillRow.appendChild(
          h(
            "button",
            {
              class: `bc-pill-tab ${activeChange?.id === ch.id ? "is-active" : ""}`,
              type: "button",
              onClick: () => selectChange(ch.id),
            },
            ch.title,
            ch.date ? h("span", { class: "bc-tab-count bc-num" }, ch.date.slice(0, 10)) : null,
          ),
        );
      }

      const detailHost = h("div", { class: "bc-change-detail" });
      if (activeChange) {
        detailHost.appendChild(renderChangeDetail(activeChange));
      }

      body.appendChild(
        h(
          "section",
          { class: "bc-section-block" },
          h(
            "header",
            { class: "bc-section-head" },
            h("h2", null, "Recorded Changes"),
            h("span", { class: "bc-section-count bc-num" }, String(changesList.length)),
          ),
          pillRow,
          detailHost,
        ),
      );
    }
  }

  function renderDiskCard(item) {
    const diffHost = h("div", { class: "bc-disk-diff hidden" });
    let loaded = false;

    const btnDiff = h(
      "button",
      {
        class: "bc-btn bc-btn--sm",
        type: "button",
        disabled: !item.previous,
        title: item.previous ? "Compute solid-by-solid difference" : "No earlier snapshot kept yet",
        onClick: async () => {
          if (!diffHost.classList.contains("hidden") && loaded) {
            diffHost.classList.add("hidden");
            return;
          }
          diffHost.classList.remove("hidden");
          if (loaded) return;
          clear(diffHost);
          diffHost.appendChild(
            h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Comparing against previous version…"),
          );
          try {
            const target = item.name || item.file;
            const summaryRes = await ctx.tunnel.call(
              "compare.summary",
              cleanParams({ project: currentProject, name: target }),
            );
            loaded = true;
            renderCompareSummaryInto(diffHost, summaryRes, target);
          } catch (err) {
            clear(diffHost);
            diffHost.appendChild(h("p", { class: "bc-text-bad" }, String(err?.message || err)));
          }
        },
      },
      item.previous ? "Compare Diff" : "No Prior Snapshot",
    );

    return h(
      "div",
      { class: "bc-card bc-disk-card" },
      h(
        "div",
        { class: "bc-disk-row" },
        h(
          "div",
          null,
          h("div", { class: "bc-cell-main" }, item.name || item.file),
          h(
            "div",
            { class: "bc-cell-sub bc-mono" },
            item.file,
            item.modified ? ` · ${formatTimestamp(item.modified)}` : "",
          ),
        ),
        h(
          "div",
          { class: "bc-ws-actions" },
          btnDiff,
          h(
            "button",
            {
              class: "bc-btn bc-btn--primary bc-btn--sm",
              type: "button",
              onClick: () => ctx.navigate({ view: "3d", name: item.name || item.file }),
            },
            "Open 3D",
          ),
        ),
      ),
      diffHost,
    );
  }

  function renderCompareSummaryInto(host, res, targetName) {
    clear(host);
    const s = res?.summary || {};
    const stats = h(
      "div",
      { class: "bc-kpi-grid" },
      miniKpi("Changed", String(s.changed || 0)),
      miniKpi("Added", String(s.added || 0)),
      miniKpi("Removed", String(s.removed || 0)),
      miniKpi("Moved", String(s.moved || 0)),
    );

    const details = [];
    if (s.added_mm3 !== null && s.added_mm3 !== undefined) {
      details.push(`Added ${formatMm3(s.added_mm3)}`);
    }
    if (s.removed_mm3 !== null && s.removed_mm3 !== undefined) {
      details.push(`Removed ${formatMm3(s.removed_mm3)}`);
    }
    if (s.moved_mm > 0) {
      details.push(`Max shift ${formatMm(s.moved_mm, 2)}`);
    }

    const renderWrap = h("div", { class: "bc-render-stage bc-render-stage--compact" });
    const img = h("img", { class: "bc-render-img", alt: `Difference render for ${targetName}` });
    const busy = h("div", { class: "bc-render-busy" }, h("div", { class: "bc-spinner" }), "Rendering Metal diff…");
    renderWrap.append(img, busy);

    const diffView = res?.view || { view: "3d", name: targetName, compare: "difference" };
    ctx.assets
      .getUrl(buildRenderUrl(currentProject, diffView, 900, 620), { fallbackType: "image/png" })
      .then((asset) => {
        img.src = asset.url;
        img.classList.add("is-loaded");
        busy.classList.add("hidden");
      })
      .catch(() => {
        busy.textContent = "Diff render unavailable.";
      });

    host.append(
      res?.words ? h("p", { class: "bc-compare-words" }, res.words) : null,
      stats,
      details.length ? h("div", { class: "bc-compare-deltas bc-num" }, details.join(" · ")) : null,
      renderWrap,
      h(
        "div",
        { class: "bc-fit-legend" },
        h("span", { class: "bc-legend-item" }, h("span", { class: "bc-legend-dot", style: { background: "#38BDF8" } }), "Added surface"),
        h("span", { class: "bc-legend-item" }, h("span", { class: "bc-legend-dot", style: { background: "#FB7C45" } }), "Removed surface"),
      ),
    );
  }

  function miniKpi(label, value) {
    return h(
      "div",
      { class: "bc-kpi bc-kpi--compact" },
      h("div", { class: "bc-kpi-label" }, label),
      h("div", { class: "bc-kpi-value bc-num" }, value),
    );
  }

  function renderChangeDetail(change) {
    const modeSeg = h(
      "div",
      { class: "bc-seg bc-seg--inline", role: "group", "aria-label": "Comparison mode" },
      ...[
        { id: "wipe", label: "Wipe" },
        { id: "side", label: "Side by Side" },
        { id: "flip", label: "Flip" },
      ].map((m) =>
        h(
          "button",
          {
            class: `bc-seg-btn ${compareMode === m.id ? "is-active" : ""}`,
            type: "button",
            onClick: () => {
              compareMode = m.id;
              renderMain();
            },
          },
          m.label,
        ),
      ),
    );

    const partChips = change.parts.length
      ? h(
          "div",
          { class: "bc-chip-row" },
          ...change.parts.map((p) =>
            h(
              "button",
              {
                class: "bc-chip-btn bc-mono",
                type: "button",
                onClick: () => ctx.navigate({ view: "3d", name: p }),
              },
              p,
            ),
          ),
        )
      : null;

    const pairsHost = h("div", { class: "bc-pairs-stack" });
    const pairs = change.pairs.length ? change.pairs : inferPairsFromPictures(change.pictures);

    if (!pairs.length) {
      pairsHost.appendChild(h("div", { class: "bc-muted-empty bc-pad" }, "No before/after pictures in this change."));
    } else {
      for (const pair of pairs) {
        pairsHost.appendChild(renderPairComparator(change.id, pair));
      }
    }

    return h(
      "div",
      { class: "bc-card bc-change-card" },
      h(
        "div",
        { class: "bc-card-toolbar" },
        h(
          "div",
          null,
          h("div", { class: "bc-card-title" }, change.title),
          h(
            "div",
            { class: "bc-cell-sub bc-num" },
            [change.date, change.commit ? `commit ${change.commit.slice(0, 8)}` : null].filter(Boolean).join(" · "),
          ),
        ),
        pairs.length ? modeSeg : null,
      ),
      change.body ? h("p", { class: "bc-change-body" }, change.body) : null,
      partChips,
      pairsHost,
    );
  }

  function inferPairsFromPictures(pictures) {
    const map = new Map();
    for (const file of pictures || []) {
      const m = /^(.*)-(before|after)\.[^.]+$/i.exec(file);
      if (!m) continue;
      const stem = m[1];
      const side = m[2].toLowerCase();
      if (!map.has(stem)) map.set(stem, { label: stem, caption: "", before: null, after: null });
      map.get(stem)[side] = file;
    }
    return [...map.values()];
  }

  function renderPairComparator(changeId, pair) {
    const beforeImg = h("img", { class: "bc-ba-img", alt: `${pair.label} before` });
    const afterImg = h("img", { class: "bc-ba-img", alt: `${pair.label} after` });

    const loadPic = (file, imgEl) => {
      if (!file) return;
      ctx.assets
        .getUrl(buildChangePicUrl(currentProject, changeId, file), { fallbackType: "image/png" })
        .then((asset) => {
          imgEl.src = asset.url;
          imgEl.classList.add("is-loaded");
        })
        .catch(() => {});
    };
    loadPic(pair.before, beforeImg);
    loadPic(pair.after, afterImg);

    let stage;
    if (compareMode === "side" || !pair.before || !pair.after) {
      stage = h(
        "div",
        { class: "bc-ba-side" },
        pair.before
          ? h("figure", { class: "bc-ba-fig" }, beforeImg, h("figcaption", null, "Before"))
          : null,
        pair.after
          ? h("figure", { class: "bc-ba-fig" }, afterImg, h("figcaption", null, "After"))
          : null,
      );
    } else if (compareMode === "flip") {
      let showingBefore = false;
      const badge = h("span", { class: "bc-glass bc-ba-badge" }, "After (tap or hold to flip)");
      const wrap = h(
        "div",
        { class: "bc-ba-flip" },
        afterImg,
        beforeImg,
        badge,
      );
      beforeImg.style.opacity = "0";
      const setFlip = (showBefore) => {
        showingBefore = showBefore;
        beforeImg.style.opacity = showBefore ? "1" : "0";
        badge.textContent = showBefore ? "Before" : "After (tap or hold to flip)";
      };
      wrap.addEventListener("pointerdown", () => setFlip(true));
      wrap.addEventListener("pointerup", () => setFlip(false));
      wrap.addEventListener("pointerleave", () => {
        if (showingBefore) setFlip(false);
      });
      stage = wrap;
    } else {
      // Interactive draggable Wipe slider (Before on left, After on right)
      let pct = 50;
      const beforeClip = h("div", { class: "bc-ba-clip" }, beforeImg);
      const handle = h("div", { class: "bc-ba-handle", "aria-hidden": "true" }, h("span", { class: "bc-ba-knob" }, "↔"));
      const slider = h("input", {
        class: "bc-ba-range",
        type: "range",
        min: "0",
        max: "100",
        value: "50",
        "aria-label": `Wipe comparison for ${pair.label}`,
      });
      const applyPct = (val) => {
        pct = Math.max(0, Math.min(100, Number(val)));
        beforeClip.style.clipPath = `inset(0 ${100 - pct}% 0 0)`;
        handle.style.left = `${pct}%`;
      };
      slider.addEventListener("input", () => applyPct(slider.value));
      applyPct(50);

      stage = h(
        "div",
        { class: "bc-ba-wipe" },
        afterImg,
        beforeClip,
        handle,
        h("span", { class: "bc-glass bc-ba-tag bc-ba-tag--left" }, "Before"),
        h("span", { class: "bc-glass bc-ba-tag bc-ba-tag--right" }, "After"),
        slider,
      );
    }

    return h(
      "div",
      { class: "bc-pair-block" },
      h(
        "div",
        { class: "bc-pair-head" },
        h("strong", null, pair.label),
        pair.caption ? h("span", { class: "bc-soft" }, pair.caption) : null,
      ),
      stage,
    );
  }

  async function selectChange(id) {
    if (!currentProject || !id) return;
    const existing = changesList.find((c) => c.id === id);
    if (existing) activeChange = existing;
    renderMain();
    try {
      const full = await ctx.tunnel.call("change.get", cleanParams({ project: currentProject, id }));
      const normalized = normalizeChanges({ changes: [full], on_disk: [] }).changes[0];
      if (normalized) {
        activeChange = normalized;
        renderMain();
      }
    } catch {
      // Keep summary data if full fetch fails
    }
  }

  async function load(project, view = {}) {
    currentProject = project;
    if (!project) {
      changesList = [];
      onDiskList = [];
      activeChange = null;
      renderMain();
      return;
    }
    clear(body);
    body.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Loading changes…"),
    );
    try {
      const res = await ctx.tunnel.call("changes.list", cleanParams({ project }));
      const norm = normalizeChanges(res);
      changesList = norm.changes;
      onDiskList = norm.onDisk;
      const targetId = view.name || activeChange?.id || changesList[0]?.id || null;
      activeChange = changesList.find((c) => c.id === targetId) || changesList[0] || null;
      renderMain();
      if (activeChange) {
        selectChange(activeChange.id);
      }
    } catch (err) {
      clear(body);
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          h("h2", null, "Could not load changes"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  return { el: root, load };
}
