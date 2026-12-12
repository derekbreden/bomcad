// Guides & Drawings Workspace: shelved PDF document cards with page counts,
// linked part chips, and streaming inline PDF viewer modal + Open/Download actions.

import {
  buildGuideUrl,
  cleanParams,
  formatBytes,
  normalizeGuides,
} from "../api.js";
import { h, clear, icon } from "../dom.js";

export function createGuidesView(ctx) {
  const root = h("section", { class: "bc-workspace bc-guides", "aria-label": "Guides and Drawings" });

  let currentProject = null;
  let data = { guides: [], shelves: [], total: 0 };

  const countEl = h("span", { class: "bc-ws-count bc-num" });
  const header = h(
    "div",
    { class: "bc-ws-header" },
    h("div", { class: "bc-ws-title-row" }, h("h1", { class: "bc-ws-title" }, "Guides"), countEl),
  );

  const body = h("div", { class: "bc-ws-scroll bc-guides-body" });

  // Fullscreen PDF viewer modal
  const pdfModal = h("div", { class: "bc-modal hidden", role: "dialog", "aria-modal": "true", "aria-label": "PDF viewer" });
  root.append(header, body, pdfModal);

  function closeModal() {
    pdfModal.classList.add("hidden");
    clear(pdfModal);
  }

  async function openGuide(guide) {
    if (!currentProject || !guide?.name) return;
    clear(pdfModal);
    const frameHost = h(
      "div",
      { class: "bc-pdf-stage" },
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), `Streaming ${guide.title}…`),
    );

    const openLink = h(
      "a",
      { class: "bc-btn bc-btn--sm hidden", target: "_blank", rel: "noopener noreferrer" },
      icon("external", 14),
      "Open PDF",
    );
    const downloadLink = h(
      "a",
      { class: "bc-btn bc-btn--primary bc-btn--sm hidden", download: guide.name.split("/").pop() || "guide.pdf" },
      icon("download", 14),
      "Download",
    );

    const dialog = h(
      "div",
      { class: "bc-modal-sheet bc-pdf-modal" },
      h(
        "header",
        { class: "bc-modal-head" },
        h(
          "div",
          { class: "bc-modal-title-wrap" },
          h("h2", { class: "bc-modal-title" }, guide.title),
          h(
            "span",
            { class: "bc-cell-sub bc-mono" },
            guide.name,
            guide.pages ? ` · ${guide.pages} page${guide.pages === 1 ? "" : "s"}` : "",
          ),
        ),
        h(
          "div",
          { class: "bc-ws-actions" },
          openLink,
          downloadLink,
          h(
            "button",
            {
              class: "bc-btn bc-btn--sm",
              type: "button",
              onClick: () => ctx.openOnMac({ view: "guide", name: guide.name }),
            },
            icon("mac", 14),
            "Mac",
          ),
          h(
            "button",
            {
              class: "bc-icon-btn",
              type: "button",
              "aria-label": "Close PDF viewer",
              onClick: closeModal,
            },
            icon("close", 18),
          ),
        ),
      ),
      frameHost,
    );

    pdfModal.appendChild(dialog);
    pdfModal.classList.remove("hidden");

    try {
      const urlPath = buildGuideUrl(currentProject, guide.name);
      const asset = await ctx.assets.getUrl(urlPath, { fallbackType: "application/pdf" });
      openLink.href = asset.url;
      openLink.classList.remove("hidden");
      downloadLink.href = asset.url;
      downloadLink.classList.remove("hidden");

      clear(frameHost);
      const iframe = h("iframe", {
        class: "bc-pdf-frame",
        src: asset.url,
        title: guide.title,
      });
      const iosNote = ctx.session?.isIOS
        ? h(
            "div",
            { class: "bc-pdf-ios-bar" },
            h("span", null, `PDF ready (${formatBytes(asset.size)}). For multi-page pinch-zoom on iOS, tap Open PDF.`),
          )
        : null;
      frameHost.append(iosNote, iframe);
    } catch (err) {
      clear(frameHost);
      frameHost.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          h("h2", null, "Could not load PDF"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  function renderShelves() {
    clear(body);
    countEl.textContent = `${data.total} document${data.total === 1 ? "" : "s"}`;

    if (!data.shelves.length) {
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state" },
          icon("guide", 28, "bc-empty-icon"),
          h("h2", null, "No guides or drawings"),
          h("p", null, "PDF datasheets, assembly guides, and technical drawings in this project folder appear here."),
        ),
      );
      return;
    }

    for (const shelf of data.shelves) {
      const grid = h("div", { class: "bc-guides-grid" });
      for (const guide of shelf.items) {
        const card = h(
          "article",
          { class: "bc-guide-card" },
          h(
            "button",
            {
              class: "bc-guide-hit",
              type: "button",
              onClick: () => openGuide(guide),
            },
            h(
              "div",
              { class: "bc-guide-cover" },
              icon("guide", 26),
              guide.pages !== null
                ? h("span", { class: "bc-guide-pages bc-num" }, `${guide.pages}p`)
                : null,
            ),
            h(
              "div",
              { class: "bc-guide-info" },
              h("h3", { class: "bc-guide-title" }, guide.title),
              guide.summary ? h("p", { class: "bc-guide-summary" }, guide.summary) : null,
              h("div", { class: "bc-cell-sub bc-mono" }, guide.name),
            ),
          ),
          guide.parts.length
            ? h(
                "div",
                { class: "bc-guide-parts" },
                ...guide.parts.slice(0, 4).map((p) =>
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
            : null,
        );
        grid.appendChild(card);
      }

      body.appendChild(
        h(
          "section",
          { class: "bc-section-block" },
          h(
            "header",
            { class: "bc-section-head" },
            h("h2", null, shelf.title),
            h("span", { class: "bc-section-count bc-num" }, String(shelf.items.length)),
          ),
          grid,
        ),
      );
    }
  }

  async function load(project, view = {}) {
    currentProject = project;
    closeModal();
    if (!project) {
      data = { guides: [], shelves: [], total: 0 };
      renderShelves();
      return;
    }
    clear(body);
    body.appendChild(
      h("div", { class: "bc-loading-row" }, h("div", { class: "bc-spinner" }), "Loading guides…"),
    );
    try {
      const res = await ctx.tunnel.call("guides.list", cleanParams({ project }));
      data = normalizeGuides(res);
      renderShelves();
      if (view.name) {
        const match = data.guides.find((g) => g.name === view.name);
        if (match) openGuide(match);
      }
    } catch (err) {
      clear(body);
      body.appendChild(
        h(
          "div",
          { class: "bc-empty-state is-error" },
          h("h2", null, "Could not load guides"),
          h("p", null, String(err?.message || err)),
        ),
      );
    }
  }

  return { el: root, load, closeModal };
}
