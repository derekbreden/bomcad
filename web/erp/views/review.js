// Engineering review destinations: Checks, Changes, and Guides.
// Wired by engineering.js inside `.eng-host` (which already renders the page title and sidebar rail).

import { esc, fmtBytes, fmtDate, fmtNum } from "../lib/format.js";
import { projectHash } from "../lib/navigation.js";
import { badge, emptyState, errorBanner, loadingState } from "../lib/ui.js";

const SECTIONS = new Set(["checks", "changes", "guides"]);

const CHECK_STATE_META = {
  pass: { label: "Pass", tone: "pass" },
  fail: { label: "Fail", tone: "danger" },
  unmeasured: { label: "Unmeasured", tone: "warn" },
};

const CHECK_KIND_GROUPS = [
  { kind: "rule", heading: "Rules", badge: "Rule" },
  { kind: "fit", heading: "Fits", badge: "Fit" },
  { kind: "print", heading: "Prints", badge: "Print" },
  { kind: "solids", heading: "Parts list", badge: "Parts list" },
  { kind: "catalog", heading: "Catalog", badge: "Catalog" },
];

function pluralize(count, singular, plural = `${singular}s`) {
  return Number(count) === 1 ? singular : plural;
}

function renderPartChips(parts) {
  if (!Array.isArray(parts) || !parts.length) return "";
  return `
    <div class="review-part-list" aria-label="Linked parts">
      ${parts
        .map((p) => {
          const id = typeof p === "string" ? p : p?.id || "";
          const name = typeof p === "string" ? p : p?.name || id;
          if (!id) return "";
          const href = projectHash({ section: "parts", part: id });
          const label = name && name !== id ? `${esc(name)} <span class="mono">${esc(id)}</span>` : `<span class="mono">${esc(id)}</span>`;
          return `<a class="review-part-chip" href="${esc(href)}">${label}</a>`;
        })
        .filter(Boolean)
        .join("")}
    </div>
  `;
}

function renderNotice(title, items) {
  if (!Array.isArray(items) || !items.length) return "";
  return `
    <section class="review-notice" role="status">
      <div class="review-notice-title">${esc(title)}</div>
      <ul class="review-notice-list">
        ${items.map((item) => `<li>${esc(item)}</li>`).join("")}
      </ul>
    </section>
  `;
}

function formatProblems(problems) {
  if (!Array.isArray(problems)) return [];
  return problems
    .map((p) => {
      if (!p) return "";
      const loc = [p.file, p.line != null ? `line ${p.line}` : "", p.key].filter(Boolean).join(" · ");
      return loc ? `${loc}: ${p.message || "Unreadable entry"}` : String(p.message || "");
    })
    .filter(Boolean);
}

function checkLinkButton(link) {
  if (!link || typeof link !== "object" || !link.part) return "";
  const href = projectHash({
    section: link.section || "parts",
    part: link.part,
    mode: link.mode || "3d",
    layer: link.layer || 1,
    a: link.a || "",
    b: link.b || "",
  });
  const label =
    link.mode === "fit"
      ? "Inspect fit"
      : link.mode === "print"
        ? "Inspect print"
        : "Open part";
  return `<a class="btn btn-subtle btn-xs" href="${esc(href)}">${esc(label)}</a>`;
}

function renderCheckEvidence(check) {
  const ev = check?.evidence;
  if (!ev || typeof ev !== "object") return "";
  const kvs = [];
  const listItems = [];

  if (check.kind === "catalog") {
    if (ev.parts_checked != null) kvs.push(["Parts checked", fmtNum(ev.parts_checked, 0)]);
    if (Array.isArray(ev.issues)) {
      for (const issue of ev.issues) listItems.push(String(issue));
    }
  } else if (check.kind === "rule") {
    if (ev.value != null) {
      const unit = ev.unit === "mm3" ? "mm³" : ev.unit || "";
      kvs.push(["Measured", `${fmtNum(ev.value, 3)}${unit ? ` ${unit}` : ""}`]);
    }
    if (ev.pairs_checked != null) kvs.push(["Pairs checked", fmtNum(ev.pairs_checked, 0)]);
    if (ev.pairs_failing != null) kvs.push(["Pairs failing", fmtNum(ev.pairs_failing, 0)]);
    if (ev.positions != null && ev.positions > 1) kvs.push(["Steps tested", fmtNum(ev.positions, 0)]);
    if (ev.worst?.a?.name && ev.worst?.b?.name) {
      kvs.push(["Closest pair", `${ev.worst.a.name} / ${ev.worst.b.name}`]);
    }
    if (ev.scene_digest) {
      kvs.push(["Scene digest", String(ev.scene_digest).slice(0, 12)]);
    }
    if (Array.isArray(ev.worst_pairs)) {
      for (const p of ev.worst_pairs) {
        if (p?.a?.name && p?.b?.name) {
          listItems.push(`${p.a.name} / ${p.b.name}: ${fmtNum(p.volume_mm3, 3)} mm³`);
        }
      }
    }
    if (Array.isArray(ev.unknown)) {
      for (const u of ev.unknown) {
        const pair = u?.pair?.a?.name && u?.pair?.b?.name ? `${u.pair.a.name} / ${u.pair.b.name}: ` : "";
        if (u?.error) listItems.push(`${pair}${u.error}`);
      }
    }
  } else if (check.kind === "fit") {
    if (ev.a && ev.b) kvs.push(["Sides", `${ev.a} against ${ev.b}`]);
    if (ev.fit_kind) kvs.push(["Fit kind", String(ev.fit_kind)]);
    if (ev.least_mm != null) kvs.push(["Least clearance", `${fmtNum(ev.least_mm, 3)} mm`]);
    if (ev.interference_mm3 != null) kvs.push(["Interference", `${fmtNum(ev.interference_mm3, 3)} mm³`]);
    if (ev.travel_free_mm != null) kvs.push(["Free travel", `${fmtNum(ev.travel_free_mm, 2)} mm`]);
    if (Array.isArray(ev.pull) && ev.pull.length === 3) {
      kvs.push(["Pull direction", `[${ev.pull.map((n) => fmtNum(n, 2)).join(", ")}]`]);
    }
    if (ev.note) kvs.push(["Note", String(ev.note)]);
    if (Array.isArray(ev.reasons)) {
      for (const reason of ev.reasons) listItems.push(String(reason));
    }
  } else if (check.kind === "print") {
    if (ev.said) kvs.push(["Finding", String(ev.said)]);
    if (ev.model) kvs.push(["Model", String(ev.model)]);
    if (ev.slice) kvs.push(["Slice", String(ev.slice)]);
    if (ev.layers != null) kvs.push(["Layers", fmtNum(ev.layers, 0)]);
    if (ev.grams != null) kvs.push(["Filament", `${fmtNum(ev.grams, 2)} g`]);
    if (ev.next) listItems.push(`Next step: ${ev.next}`);
  } else if (check.kind === "solids") {
    if (ev.assigned_solids != null && ev.total_solids != null) {
      kvs.push(["Coverage", `${fmtNum(ev.assigned_solids, 0)} of ${fmtNum(ev.total_solids, 0)} solids`]);
    }
    if (Array.isArray(ev.unassigned) && ev.unassigned.length) {
      listItems.push(`Unassigned solids: ${ev.unassigned.join(", ")}`);
    }
  }

  if (!kvs.length && !listItems.length) return "";
  return `
    <details class="review-evidence">
      <summary>Evidence</summary>
      <div class="review-evidence-body">
        ${kvs.length ? `
          <dl class="review-kv-grid">
            ${kvs.map(([k, v]) => `<div><dt>${esc(k)}</dt><dd>${esc(v)}</dd></div>`).join("")}
          </dl>
        ` : ""}
        ${listItems.length ? `
          <ul class="review-evidence-list">
            ${listItems.map((line) => `<li>${esc(line)}</li>`).join("")}
          </ul>
        ` : ""}
      </div>
    </details>
  `;
}

function renderChecksView(host, data) {
  const checks = Array.isArray(data?.checks) ? data.checks : [];
  const counts = data?.counts || {
    total: checks.length,
    pass: checks.filter((c) => c.state === "pass").length,
    fail: checks.filter((c) => c.state === "fail").length,
    unmeasured: checks.filter((c) => c.state === "unmeasured").length,
  };
  const limits = Array.isArray(data?.limits) ? data.limits.filter(Boolean) : [];
  const problems = formatProblems(data?.problems);

  let activeFilter = "all";

  const nonZeroStates = ["fail", "unmeasured", "pass"].filter((state) => (counts[state] || 0) > 0);
  const showFilters = checks.length > 0 && nonZeroStates.length > 1;

  const renderGroupedChecks = () => {
    const visible = activeFilter === "all"
      ? checks
      : checks.filter((c) => c.state === activeFilter);
    if (!visible.length) {
      return emptyState("No checks match this filter", "Select All to view every project check.");
    }

    const sections = [];
    const seenKinds = new Set();
    for (const group of CHECK_KIND_GROUPS) {
      const items = visible.filter((c) => c.kind === group.kind);
      if (!items.length) continue;
      seenKinds.add(group.kind);
      sections.push({ heading: group.heading, badgeLabel: group.badge, items });
    }
    const other = visible.filter((c) => !seenKinds.has(c.kind));
    if (other.length) {
      sections.push({ heading: "Other checks", badgeLabel: "Check", items: other });
    }

    return sections
      .map(
        (sec) => `
          <section class="review-check-group">
            <h2 class="review-group-heading">${esc(sec.heading)}</h2>
            <div class="review-check-list">
              ${sec.items
                .map((chk) => {
                  const meta = CHECK_STATE_META[chk.state] || CHECK_STATE_META.unmeasured;
                  const stateClass = chk.state === "fail" ? "state-fail" : chk.state === "unmeasured" ? "state-unmeasured" : "state-pass";
                  return `
                    <article class="review-check-row ${stateClass}">
                      <div class="review-check-head">
                        <div class="review-check-title-wrap">
                          ${badge(meta.label, meta.tone)}
                          ${badge(sec.badgeLabel, "neutral")}
                          <h3 class="review-check-title">${esc(chk.title || chk.id || "Check")}</h3>
                        </div>
                        <div class="review-check-actions">
                          ${checkLinkButton(chk.link)}
                        </div>
                      </div>
                      ${chk.measured ? `<div class="review-check-reading">${esc(chk.measured)}</div>` : ""}
                      ${chk.state === "unmeasured" && chk.reason ? `<div class="review-check-reason">${esc(chk.reason)}</div>` : ""}
                      ${chk.meant ? `<div class="review-check-meant">Target: ${esc(chk.meant)}</div>` : ""}
                      ${renderPartChips(chk.parts)}
                      ${renderCheckEvidence(chk)}
                    </article>
                  `;
                })
                .join("")}
            </div>
          </section>
        `,
      )
      .join("");
  };

  if (!checks.length) {
    host.innerHTML = `
      <div class="review-shell" data-review-section="checks">
        ${renderNotice("Evaluation limits", limits)}
        ${renderNotice("Project configuration issues", problems)}
        ${emptyState(
          "No checks defined in this project",
          "Add geometry rules in bomcad.rules.toml, declared fits in bomcad.toml, or a parts catalog to review project checks here.",
        )}
      </div>
    `;
    return () => {};
  }

  host.innerHTML = `
    <div class="review-shell" data-review-section="checks">
      <dl class="review-summary" aria-label="Check summary">
        <div class="review-stat ${counts.pass > 0 && counts.fail === 0 ? "tone-pass" : ""}">
          <dt>Passed</dt>
          <dd>${esc(fmtNum(counts.pass, 0))}</dd>
        </div>
        <div class="review-stat ${counts.fail > 0 ? "tone-danger" : ""}">
          <dt>Failed</dt>
          <dd>${esc(fmtNum(counts.fail, 0))}</dd>
        </div>
        <div class="review-stat ${counts.unmeasured > 0 ? "tone-warn" : ""}">
          <dt>Unmeasured</dt>
          <dd>${esc(fmtNum(counts.unmeasured, 0))}</dd>
        </div>
        <div class="review-stat">
          <dt>Total checks</dt>
          <dd>${esc(fmtNum(counts.total, 0))}</dd>
        </div>
      </dl>

      ${renderNotice("Evaluation limits", limits)}
      ${renderNotice("Project configuration issues", problems)}

      ${showFilters ? `
        <div class="review-toolbar">
          <div class="review-filters" role="group" aria-label="Filter checks by status">
            <button type="button" class="review-filter-btn" data-check-filter="all" aria-pressed="true">
              All <span class="review-filter-count">${esc(fmtNum(counts.total, 0))}</span>
            </button>
            ${nonZeroStates
              .map((state) => {
                const label = CHECK_STATE_META[state]?.label || state;
                return `
                  <button type="button" class="review-filter-btn" data-check-filter="${esc(state)}" aria-pressed="false">
                    ${esc(label)} <span class="review-filter-count">${esc(fmtNum(counts[state] || 0, 0))}</span>
                  </button>
                `;
              })
              .join("")}
          </div>
        </div>
      ` : ""}

      <div id="review-checks-host" class="stack">
        ${renderGroupedChecks()}
      </div>
    </div>
  `;

  host.querySelectorAll("[data-check-filter]").forEach((btn) => {
    btn.addEventListener("click", () => {
      activeFilter = btn.dataset.checkFilter || "all";
      host.querySelectorAll("[data-check-filter]").forEach((other) => {
        other.setAttribute("aria-pressed", other.dataset.checkFilter === activeFilter ? "true" : "false");
      });
      const listHost = host.querySelector("#review-checks-host");
      if (listHost) listHost.innerHTML = renderGroupedChecks();
    });
  });

  return () => {};
}

async function fetchAuthenticatedBlob(ctx, url, accept, signal) {
  const fullUrl = typeof ctx.api?.buildUrl === "function" ? ctx.api.buildUrl(url) : url;
  const headers = typeof ctx.api?.headers === "function"
    ? ctx.api.headers({ Accept: accept })
    : { Accept: accept };
  const res = await fetch(fullUrl, {
    method: "GET",
    headers,
    signal,
    redirect: "error",
    cache: "no-store",
    mode: "same-origin",
  });
  const contentType = (res.headers?.get?.("content-type") || "").toLowerCase();
  if (!res.ok) {
    let message = `Request failed (${res.status})`;
    try {
      const text = await res.text();
      if (text.trim().startsWith("{")) {
        const parsed = JSON.parse(text);
        if (parsed?.error) message = String(parsed.error);
      } else if (text.trim()) {
        message = text.trim().slice(0, 240);
      }
    } catch {
      // Keep status message.
    }
    throw new Error(message);
  }
  const bytes = await res.arrayBuffer();
  return { bytes, contentType };
}

function renderProse(body) {
  const trimmed = String(body || "").trim();
  if (!trimmed) return "";
  const paragraphs = trimmed
    .split(/\n{2,}/)
    .map((block) => block.trim())
    .filter(Boolean);
  return `
    <div class="review-prose">
      ${paragraphs.map((p) => `<p>${esc(p).replaceAll("\n", "<br>")}</p>`).join("")}
    </div>
  `;
}

function renderChangesView(host, ctx, isStale, data) {
  const changes = Array.isArray(data?.changes) ? data.changes : [];
  const problems = formatProblems(data?.problems);
  const controller = typeof AbortController !== "undefined" ? new AbortController() : null;
  const objectUrls = new Set();

  const cleanup = () => {
    controller?.abort();
    if (typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
      for (const u of objectUrls) URL.revokeObjectURL(u);
    }
    objectUrls.clear();
  };

  if (!changes.length) {
    host.innerHTML = `
      <div class="review-shell" data-review-section="changes">
        ${renderNotice("Change log issues", problems)}
        ${emptyState(
          "No recorded changes yet",
          "Entries under changes/<id>/entry.md with optional before-and-after views will appear here.",
        )}
      </div>
    `;
    return cleanup;
  }

  host.innerHTML = `
    <div class="review-shell" data-review-section="changes">
      <p class="review-subtitle">${esc(fmtNum(changes.length, 0))} recorded ${pluralize(changes.length, "change")}</p>
      ${renderNotice("Change log issues", problems)}
      ${changes
        .map((change, cIdx) => {
          const pairs = Array.isArray(change.pairs) ? change.pairs : [];
          const moreEntries = change.more && typeof change.more === "object"
            ? Object.entries(change.more)
            : [];
          return `
            <article class="card review-change-card">
              <div class="card-header">
                <div>
                  <h2 class="review-change-title">${esc(change.title || change.id)}</h2>
                  <div class="review-change-meta">
                    ${change.date ? `<span class="mono">${esc(fmtDate(change.date))}</span>` : ""}
                    ${change.commit ? `<span class="badge badge-neutral mono">${esc(String(change.commit).slice(0, 10))}</span>` : ""}
                    ${moreEntries.map(([k, v]) => `<span class="badge badge-neutral">${esc(k)}: ${esc(typeof v === "string" ? v : JSON.stringify(v))}</span>`).join("")}
                  </div>
                </div>
                ${renderPartChips(change.parts)}
              </div>
              <div class="card-body">
                ${renderProse(change.body)}
                ${pairs.length ? `
                  <div class="review-pairs">
                    ${pairs
                      .map((pair, pIdx) => {
                        const pairKey = `pair-${cIdx}-${pIdx}`;
                        const hasBoth = Boolean(pair.before_url && pair.after_url);
                        const caption = pair.caption || `View ${pair.label || pIdx + 1}`;
                        return `
                          <section class="review-pair" data-pair-root="${pairKey}">
                            <div class="review-pair-bar">
                              <div class="review-pair-caption">${esc(caption)}</div>
                              ${hasBoth ? `
                                <div class="review-pair-mode" role="group" aria-label="Comparison layout">
                                  <button type="button" data-pair-toggle="${pairKey}" data-mode="split" aria-pressed="true">Side by side</button>
                                  <button type="button" data-pair-toggle="${pairKey}" data-mode="before" aria-pressed="false">Before</button>
                                  <button type="button" data-pair-toggle="${pairKey}" data-mode="after" aria-pressed="false">After</button>
                                </div>
                              ` : ""}
                            </div>
                            <div class="review-pair-grid${hasBoth ? "" : " is-single"}" data-pair-grid="${pairKey}" data-pair-mode="split">
                              ${pair.before_url ? `
                                <figure class="review-figure" data-side="before">
                                  <figcaption class="review-figure-label">Before</figcaption>
                                  <div class="review-figure-frame" data-image-slot="${pairKey}-before" data-image-url="${esc(pair.before_url)}" data-image-alt="${esc(`${caption} — before`)}">
                                    <span class="review-figure-status">Loading image…</span>
                                  </div>
                                </figure>
                              ` : ""}
                              ${pair.after_url ? `
                                <figure class="review-figure" data-side="after">
                                  <figcaption class="review-figure-label">After</figcaption>
                                  <div class="review-figure-frame" data-image-slot="${pairKey}-after" data-image-url="${esc(pair.after_url)}" data-image-alt="${esc(`${caption} — after`)}">
                                    <span class="review-figure-status">Loading image…</span>
                                  </div>
                                </figure>
                              ` : ""}
                            </div>
                          </section>
                        `;
                      })
                      .join("")}
                  </div>
                ` : ""}
              </div>
            </article>
          `;
        })
        .join("")}
    </div>
  `;

  // Wire before/after view toggles
  host.querySelectorAll("[data-pair-toggle]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const key = btn.dataset.pairToggle;
      const mode = btn.dataset.mode || "split";
      const grid = host.querySelector(`[data-pair-grid="${key}"]`);
      if (grid) grid.dataset.pairMode = mode;
      host.querySelectorAll(`[data-pair-toggle="${key}"]`).forEach((other) => {
        other.setAttribute("aria-pressed", other.dataset.mode === mode ? "true" : "false");
      });
    });
  });

  // Load change comparison images via authenticated fetch + Blob URLs
  const slots = host.querySelectorAll("[data-image-slot]");
  if (typeof fetch === "function" && typeof Blob !== "undefined" && typeof URL !== "undefined" && typeof URL.createObjectURL === "function") {
    slots.forEach((slot) => {
      const url = slot.dataset?.imageUrl || slot.getAttribute?.("data-image-url") || "";
      const alt = slot.dataset?.imageAlt || slot.getAttribute?.("data-image-alt") || "Change comparison";
      if (!url) return;
      fetchAuthenticatedBlob(ctx, url, "image/webp, image/png, image/jpeg", controller?.signal)
        .then(({ bytes, contentType }) => {
          if (isStale()) return;
          if (!contentType.startsWith("image/")) {
            throw new Error("Server did not return an image.");
          }
          const blob = new Blob([bytes], { type: contentType.split(";")[0].trim() });
          const objectUrl = URL.createObjectURL(blob);
          objectUrls.add(objectUrl);
          slot.innerHTML = `<img src="${esc(objectUrl)}" alt="${esc(alt)}" loading="lazy">`;
        })
        .catch((err) => {
          if (isStale() || err?.name === "AbortError") return;
          slot.innerHTML = `<span class="review-figure-status">${esc(err?.message || "Image unavailable")}</span>`;
        });
    });
  }

  return cleanup;
}

function renderGuidesView(host, ctx, isStale, data) {
  const guides = Array.isArray(data?.guides) ? data.guides : [];
  const problems = formatProblems(data?.problems);

  let activeGuideId = guides[0]?.id || "";
  let pdfController = null;
  let activePdfUrl = "";
  let activePdfBlob = null;
  let activePdfGuideId = "";

  const revokeActivePdf = () => {
    pdfController?.abort();
    pdfController = null;
    if (activePdfUrl && typeof URL !== "undefined" && typeof URL.revokeObjectURL === "function") {
      URL.revokeObjectURL(activePdfUrl);
    }
    activePdfUrl = "";
    activePdfBlob = null;
    activePdfGuideId = "";
  };

  if (!guides.length) {
    host.innerHTML = `
      <div class="review-shell" data-review-section="guides">
        ${renderNotice("Guide issues", problems)}
        ${emptyState(
          "No project guides available",
          "PDF guides matched by [guides] in bomcad.toml or linked from parts.json appear here.",
        )}
      </div>
    `;
    return revokeActivePdf;
  }

  // Group guides by shelf folder when multiple guides exist
  const shelves = new Map();
  for (const guide of guides) {
    const key = guide.section || "Guides";
    if (!shelves.has(key)) shelves.set(key, []);
    shelves.get(key).push(guide);
  }
  const single = guides.length === 1;

  const findGuide = (id) => guides.find((g) => g.id === id) || guides[0];

  const guideMetaText = (guide) => {
    const bits = [];
    if (guide.pages != null) bits.push(`${fmtNum(guide.pages, 0)} ${pluralize(guide.pages, "page")}`);
    if (guide.size_bytes != null) bits.push(fmtBytes(guide.size_bytes));
    if (guide.filename) bits.push(guide.filename);
    return bits.join(" · ");
  };

  const renderStageShell = (guide) => `
    <section class="card review-guide-stage">
      <div class="card-header">
        <div>
          <h2 class="review-change-title">${esc(guide.title || guide.filename || guide.id)}</h2>
          ${guide.summary ? `<p class="review-subtitle" style="margin-top: 4px;">${esc(guide.summary)}</p>` : ""}
          <div class="review-guide-meta">
            ${guideMetaText(guide) ? `<span class="mono">${esc(guideMetaText(guide))}</span>` : ""}
          </div>
          ${guide.parts?.length ? `<div style="margin-top: 8px;">${renderPartChips(guide.parts)}</div>` : ""}
        </div>
        <div class="review-guide-actions">
          <button type="button" class="btn btn-primary btn-sm" id="review-guide-download">Download PDF</button>
          <button type="button" class="btn btn-subtle btn-sm" id="review-guide-open">Open in new tab</button>
        </div>
      </div>
      <div class="card-body-flush review-pdf-body" id="review-pdf-host">
        <div class="review-pdf-state" role="status">
          <div class="spinner"></div>
          <div>Loading guide PDF…</div>
        </div>
      </div>
      <p class="review-pdf-hint">
        Loaded by verified guide ID via authenticated fetch in a sandboxed viewer. On phones or browsers that preview one page inline, use Open in new tab or Download PDF.
      </p>
    </section>
  `;

  host.innerHTML = `
    <div class="review-shell" data-review-section="guides">
      ${renderNotice("Guide issues", problems)}
      <div class="review-guides-layout${single ? " is-single" : ""}">
        ${single ? "" : `
          <aside class="review-guide-list" aria-label="Project guides">
            ${[...shelves.entries()]
              .map(
                ([shelf, items]) => `
                  <div class="review-guide-shelf">
                    <h2 class="review-group-heading">${esc(shelf)}</h2>
                    ${items
                      .map(
                        (g) => `
                          <button type="button" class="review-guide-card" data-guide-id="${esc(g.id)}" aria-current="${g.id === activeGuideId ? "true" : "false"}">
                            <span class="review-guide-card-title">${esc(g.title || g.filename || g.id)}</span>
                            ${g.summary ? `<span class="review-guide-card-summary">${esc(g.summary)}</span>` : ""}
                            <span class="review-guide-card-meta">${esc(guideMetaText(g))}</span>
                          </button>
                        `,
                      )
                      .join("")}
                  </div>
                `,
              )
              .join("")}
          </aside>
        `}
        <div id="review-guide-stage-host">
          ${renderStageShell(findGuide(activeGuideId))}
        </div>
      </div>
    </div>
  `;

  const ensurePdfLoaded = async (guide) => {
    if (activePdfGuideId === guide.id && activePdfBlob && activePdfUrl) {
      return { blob: activePdfBlob, url: activePdfUrl };
    }
    revokeActivePdf();
    pdfController = typeof AbortController !== "undefined" ? new AbortController() : null;
    const pdfEndpoint = guide.pdf_url || `/api/engineering/review?section=guide-pdf&id=${encodeURIComponent(guide.id)}`;
    const { bytes, contentType } = await fetchAuthenticatedBlob(
      ctx,
      pdfEndpoint,
      "application/pdf",
      pdfController?.signal,
    );
    if (isStale()) return null;
    if (!contentType.includes("application/pdf")) {
      throw new Error("Server did not return a PDF document.");
    }
    const blob = new Blob([bytes], { type: "application/pdf" });
    const objectUrl = URL.createObjectURL(blob);
    activePdfBlob = blob;
    activePdfUrl = objectUrl;
    activePdfGuideId = guide.id;
    return { blob, url: objectUrl };
  };

  const wireStageActions = (guide) => {
    const stageHost = host.querySelector("#review-guide-stage-host");
    if (!stageHost) return;
    const downloadBtn = stageHost.querySelector("#review-guide-download");
    const openBtn = stageHost.querySelector("#review-guide-open");

    downloadBtn?.addEventListener("click", async () => {
      downloadBtn.disabled = true;
      try {
        const loaded = await ensurePdfLoaded(guide);
        if (!loaded || isStale()) return;
        const link = document.createElement("a");
        link.href = loaded.url;
        link.download = guide.filename || `${guide.id}.pdf`;
        link.rel = "noopener noreferrer";
        document.body?.appendChild?.(link);
        link.click?.();
        link.remove?.();
      } catch (err) {
        if (!isStale() && err?.name !== "AbortError") {
          ctx.toast?.(err?.message || "Could not download guide PDF", "danger");
        }
      } finally {
        downloadBtn.disabled = false;
      }
    });

    openBtn?.addEventListener("click", async () => {
      openBtn.disabled = true;
      try {
        const loaded = await ensurePdfLoaded(guide);
        if (!loaded || isStale()) return;
        window.open?.(loaded.url, "_blank", "noopener,noreferrer");
      } catch (err) {
        if (!isStale() && err?.name !== "AbortError") {
          ctx.toast?.(err?.message || "Could not open guide PDF", "danger");
        }
      } finally {
        openBtn.disabled = false;
      }
    });
  };

  const loadActiveGuide = async (guide) => {
    const stageHost = host.querySelector("#review-guide-stage-host");
    if (!stageHost) return;
    stageHost.innerHTML = renderStageShell(guide);
    wireStageActions(guide);

    const pdfHost = stageHost.querySelector("#review-pdf-host");
    if (!pdfHost) return;
    if (typeof fetch !== "function" || typeof Blob === "undefined" || typeof URL === "undefined" || typeof URL.createObjectURL !== "function") {
      pdfHost.innerHTML = `<div class="review-pdf-state">PDF preview requires browser Blob support. Use Download PDF to retrieve the file.</div>`;
      return;
    }

    try {
      const loaded = await ensurePdfLoaded(guide);
      if (!loaded || isStale() || activeGuideId !== guide.id) return;
      // Sandboxed iframe: scripts, popups, forms, and top navigation remain blocked.
      pdfHost.innerHTML = `
        <iframe
          class="review-pdf-frame"
          sandbox="allow-same-origin"
          referrerpolicy="no-referrer"
          title="${esc(guide.title || guide.filename || "Project guide PDF")}"
          src="${esc(loaded.url)}#toolbar=1&navpanes=0"
        ></iframe>
      `;
    } catch (err) {
      if (isStale() || err?.name === "AbortError" || activeGuideId !== guide.id) return;
      pdfHost.innerHTML = `
        <div class="card-body">
          ${errorBanner(err, { context: "Could not load guide PDF" })}
        </div>
      `;
    }
  };

  host.querySelectorAll("[data-guide-id]").forEach((btn) => {
    btn.addEventListener("click", () => {
      const nextId = btn.dataset.guideId;
      if (!nextId || nextId === activeGuideId) return;
      activeGuideId = nextId;
      host.querySelectorAll("[data-guide-id]").forEach((other) => {
        other.setAttribute("aria-current", other.dataset.guideId === activeGuideId ? "true" : "false");
      });
      loadActiveGuide(findGuide(activeGuideId));
    });
  });

  loadActiveGuide(findGuide(activeGuideId));
  return revokeActivePdf;
}

export async function renderProjectReview(host, ctx, isStale, section) {
  if (isStale()) return;
  const normalized = String(section || "").trim().toLowerCase();
  if (!SECTIONS.has(normalized)) {
    host.innerHTML = errorBanner(new Error(`Unknown review section: ${section}`), {
      context: "Could not open engineering review",
    });
    return () => {};
  }

  host.innerHTML = loadingState(`Loading project ${normalized}…`);

  let data;
  try {
    data = await ctx.api.get("/api/engineering/review", { section: normalized });
  } catch (err) {
    if (!isStale()) {
      host.innerHTML = errorBanner(err, { context: `Could not load project ${normalized}` });
    }
    return () => {};
  }

  if (isStale()) return () => {};

  if (normalized === "checks") return renderChecksView(host, data);
  if (normalized === "changes") return renderChangesView(host, ctx, isStale, data);
  return renderGuidesView(host, ctx, isStale, data);
}
