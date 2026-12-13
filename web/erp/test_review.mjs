// Focused verification for Engineering review views (Checks, Changes, Guides) and review.css.

import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

import { renderProjectReview } from "./views/review.js";

const ERP_ROOT = path.dirname(fileURLToPath(import.meta.url));
let passed = 0;
let failed = 0;

async function test(name, fn) {
  try {
    await fn();
    passed += 1;
    console.log(`  PASS  ${name}`);
  } catch (err) {
    failed += 1;
    console.error(`  FAIL  ${name}\n        ${err?.stack || err}`);
  }
}

function makeFakeElement(tag = "div", attrs = {}) {
  const listeners = new Map();
  const attributes = new Map(Object.entries(attrs));
  const dataset = {};
  for (const [k, v] of Object.entries(attrs)) {
    if (k.startsWith("data-")) {
      const camel = k.slice(5).replace(/-([a-z])/g, (_, c) => c.toUpperCase());
      dataset[camel] = v;
    }
  }
  const el = {
    tagName: tag.toUpperCase(),
    innerHTML: "",
    textContent: "",
    disabled: false,
    dataset,
    children: [],
    addEventListener(type, fn) {
      if (!listeners.has(type)) listeners.set(type, []);
      listeners.get(type).push(fn);
    },
    async trigger(type, ev = {}) {
      for (const fn of listeners.get(type) || []) {
        await fn(ev);
      }
    },
    getAttribute(k) {
      return attributes.get(k) ?? null;
    },
    setAttribute(k, v) {
      attributes.set(k, String(v));
    },
    querySelector(sel) {
      return el._subMap?.get(sel) || null;
    },
    querySelectorAll(sel) {
      return el._listMap?.get(sel) || [];
    },
    remove() {},
    click() {
      el.clicked = true;
    },
  };
  return el;
}

function makeHost() {
  let html = "";
  const subMap = new Map();
  const listMap = new Map();

  function parseInteractive() {
    subMap.clear();
    listMap.clear();

    // Index `#id` elements present in html
    for (const m of html.matchAll(/\bid="([^"]+)"/g)) {
      const id = m[1];
      if (!subMap.has(`#${id}`)) {
        subMap.set(`#${id}`, makeFakeElement("div", { id }));
      }
    }

    // Index `[data-check-filter]`
    const checkFilters = [];
    for (const m of html.matchAll(/data-check-filter="([^"]+)"/g)) {
      checkFilters.push(makeFakeElement("button", { "data-check-filter": m[1] }));
    }
    listMap.set("[data-check-filter]", checkFilters);

    // Index `[data-pair-toggle]` and `[data-pair-grid]`
    const pairToggles = [];
    for (const m of html.matchAll(/data-pair-toggle="([^"]+)"\s+data-mode="([^"]+)"/g)) {
      const btn = makeFakeElement("button", { "data-pair-toggle": m[1], "data-mode": m[2] });
      pairToggles.push(btn);
      const key = `[data-pair-toggle="${m[1]}"]`;
      if (!listMap.has(key)) listMap.set(key, []);
      listMap.get(key).push(btn);
    }
    listMap.set("[data-pair-toggle]", pairToggles);

    for (const m of html.matchAll(/data-pair-grid="([^"]+)"/g)) {
      subMap.set(`[data-pair-grid="${m[1]}"]`, makeFakeElement("div", { "data-pair-grid": m[1] }));
    }

    // Index `[data-image-slot]`
    const imageSlots = [];
    for (const m of html.matchAll(/data-image-slot="([^"]+)"\s+data-image-url="([^"]+)"\s+data-image-alt="([^"]*)"/g)) {
      imageSlots.push(
        makeFakeElement("div", {
          "data-image-slot": m[1],
          "data-image-url": m[2].replaceAll("&amp;", "&"),
          "data-image-alt": m[3],
        }),
      );
    }
    listMap.set("[data-image-slot]", imageSlots);

    // Index `[data-guide-id]`
    const guideBtns = [];
    for (const m of html.matchAll(/data-guide-id="([^"]+)"/g)) {
      guideBtns.push(makeFakeElement("button", { "data-guide-id": m[1] }));
    }
    listMap.set("[data-guide-id]", guideBtns);

    // Nested stage host for guides
    const stageHost = subMap.get("#review-guide-stage-host");
    if (stageHost) {
      stageHost._subMap = new Map();
      const origDesc = Object.getOwnPropertyDescriptor(stageHost, "innerHTML");
      let stageHtml = "";
      Object.defineProperty(stageHost, "innerHTML", {
        get() { return stageHtml; },
        set(val) {
          stageHtml = String(val);
          stageHost._subMap.clear();
          for (const m of stageHtml.matchAll(/\bid="([^"]+)"/g)) {
            stageHost._subMap.set(`#${m[1]}`, makeFakeElement("div", { id: m[1] }));
          }
        },
        configurable: true,
      });
      if (origDesc) {
        stageHost.innerHTML = html;
      }
    }
  }

  return {
    get innerHTML() { return html; },
    set innerHTML(v) {
      html = String(v);
      parseInteractive();
    },
    querySelector(sel) {
      return subMap.get(sel) || null;
    },
    querySelectorAll(sel) {
      return listMap.get(sel) || [];
    },
  };
}

function flushMicrotasks() {
  return new Promise((resolve) => setTimeout(resolve, 10));
}

console.log("BOMCAD web/erp/ Engineering Review Verification\n");

await test("review.css has balanced braces, container queries, and 44px phone touch targets", () => {
  const css = fs.readFileSync(path.join(ERP_ROOT, "review.css"), "utf8");
  let depth = 0;
  for (const ch of css) {
    if (ch === "{") depth += 1;
    else if (ch === "}") depth -= 1;
    assert.ok(depth >= 0, "Unexpected closing brace in review.css");
  }
  assert.equal(depth, 0, "Unbalanced braces in review.css");
  assert.ok(css.includes("container: review / inline-size;"), "Missing review container query");
  assert.ok(css.includes("@container review (max-width: 560px)"), "Missing phone container breakpoint");
  assert.ok(css.includes("min-height: 44px;"), "Missing 44px touch target rule");
});

await test("Checks view renders real grouped results, limits, evidence, part links, filters, and no duplicate nav/h1", async () => {
  const calls = [];
  const host = makeHost();
  const ctx = {
    api: {
      async get(pathArg, query) {
        calls.push([pathArg, query]);
        return {
          project: "Pump mount",
          section: "checks",
          counts: { total: 4, pass: 2, fail: 1, unmeasured: 1 },
          limits: ["STEP models require a pre-built .step.mesh companion to evaluate in browser review."],
          problems: [{ file: "bomcad.rules.toml", line: 9, key: "rule", message: "Example warning" }],
          checks: [
            {
              id: "rule:pump-clears-cover",
              kind: "rule",
              title: "pump clears the cover by 1 mm",
              state: "pass",
              measured: "2.000 mm (min 1)",
              meant: "at least 1 mm",
              evidence: { value: 2.0, unit: "mm", pairs_checked: 1, pairs_failing: 0, scene_digest: "abcdef1234567890" },
            },
            {
              id: "fit:pump-on-bracket",
              kind: "fit",
              title: "Pump bolted to the bracket",
              state: "fail",
              measured: "Tight. Least clearance 0.020 mm (meant 0.05 to 0.30).",
              meant: "0.05 to 0.30 mm clearance (fixed)",
              parts: [{ id: "PM-0004", name: "Pump" }, { id: "PM-0003", name: "Bracket" }],
              link: { section: "parts", part: "PM-0003", mode: "fit", a: "pump", b: "bracket" },
              evidence: { a: "pump", b: "bracket", least_mm: 0.02, note: "Shimmed to 0.2 mm", reasons: ["0.020 mm is below the least meant."] },
            },
            {
              id: "print:PM-0003",
              kind: "print",
              title: "Bracket print",
              state: "unmeasured",
              measured: null,
              meant: "Slice matches the current model",
              reason: "STEP models require a pre-built .step.mesh companion.",
              link: { section: "parts", part: "PM-0003", mode: "print" },
            },
            {
              id: "catalog",
              kind: "catalog",
              title: "Catalog integrity",
              state: "pass",
              measured: "No problems across 8 parts",
              meant: "All catalog parts and linked files exist",
              evidence: { parts_checked: 8, issues: [] },
            },
          ],
        };
      },
    },
  };

  const cleanup = await renderProjectReview(host, ctx, () => false, "checks");
  assert.deepEqual(calls, [["/api/engineering/review", { section: "checks" }]]);
  const html = host.innerHTML;
  assert.ok(!html.includes("<h1"), "Must not render duplicate <h1> inside .eng-host");
  assert.ok(!html.includes('href="#engineering/guides"'), "Must not duplicate Engineering section navigation");
  assert.ok(html.includes("pump clears the cover by 1 mm"));
  assert.ok(html.includes("2.000 mm (min 1)"));
  assert.ok(html.includes("Evaluation limits"));
  assert.ok(html.includes("Project configuration issues"));
  assert.ok(html.includes("Shimmed to 0.2 mm"));
  assert.ok(html.includes("#engineering/parts?part=PM-0003&amp;mode=fit&amp;a=pump&amp;b=bracket"), "Fit inspect link");
  assert.ok(html.includes("#engineering/parts?part=PM-0003&amp;mode=print"), "Print inspect link");

  // Filter to failed checks only
  const failBtn = host.querySelectorAll("[data-check-filter]").find((b) => b.dataset.checkFilter === "fail");
  await failBtn.trigger("click");
  const listHost = host.querySelector("#review-checks-host");
  assert.ok(listHost.innerHTML.includes("Pump bolted to the bracket"));
  assert.ok(!listHost.innerHTML.includes("Catalog integrity"));
  cleanup();
});

await test("Changes view escapes prose, switches before/after layout, loads images via authenticated fetch, and revokes blob URLs", async () => {
  const createdUrls = [];
  const revokedUrls = [];
  const fetchCalls = [];
  const origFetch = globalThis.fetch;
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;

  globalThis.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts });
    return {
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "image/png" }),
      async arrayBuffer() {
        return new Uint8Array([0x89, 0x50, 0x4e, 0x47]).buffer;
      },
    };
  };
  URL.createObjectURL = () => {
    const u = `blob:review-img-${createdUrls.length + 1}`;
    createdUrls.push(u);
    return u;
  };
  URL.revokeObjectURL = (u) => revokedUrls.push(u);

  try {
    const host = makeHost();
    const ctx = {
      api: {
        buildUrl: (p) => p,
        headers: (extra = {}) => ({ "X-Bomcad-Role": "engineer", "X-Bomcad-Actor": "test", ...extra }),
        async get() {
          return {
            project: "Pump mount",
            section: "changes",
            changes: [
              {
                id: "2026-12-10-0930-thicker-foot",
                title: "Bracket foot thickened to 4 mm",
                date: "2026-12-10T09:30:00Z",
                parts: [{ id: "PM-0003", name: "Bracket" }],
                body: "Thickened to 4 mm <script>alert(1)</script>.",
                more: {},
                pairs: [
                  {
                    label: "1",
                    caption: "The bracket foot, 3 mm before and 4 mm after",
                    before_url: "/api/engineering/review?section=change-image&id=2026-12-10-0930-thicker-foot%2F1-before.png",
                    after_url: "/api/engineering/review?section=change-image&id=2026-12-10-0930-thicker-foot%2F1-after.png",
                  },
                ],
              },
            ],
            problems: [],
          };
        },
      },
    };

    const cleanup = await renderProjectReview(host, ctx, () => false, "changes");
    await flushMicrotasks();

    assert.ok(!host.innerHTML.includes("<script>alert(1)</script>"), "Prose must escape HTML");
    assert.ok(host.innerHTML.includes("&lt;script&gt;alert(1)&lt;/script&gt;"));
    assert.ok(host.innerHTML.includes("#engineering/parts?part=PM-0003"));
    assert.equal(fetchCalls.length, 2, "Should fetch both before and after images");
    assert.equal(fetchCalls[0].opts.headers["X-Bomcad-Role"], "engineer");
    assert.equal(fetchCalls[0].opts.redirect, "error");
    assert.equal(fetchCalls[0].opts.mode, "same-origin");
    assert.equal(createdUrls.length, 2);

    // Toggle layout mode to 'after'
    const afterBtn = host.querySelectorAll("[data-pair-toggle]").find((b) => b.dataset.mode === "after");
    await afterBtn.trigger("click");
    assert.equal(host.querySelector('[data-pair-grid="pair-0-0"]').dataset.pairMode, "after");

    cleanup();
    assert.deepEqual(revokedUrls, createdUrls, "Cleanup must revoke every image blob URL");
  } finally {
    globalThis.fetch = origFetch;
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
  }
});

await test("Guides view fetches PDF by known ID via authenticated fetch into sandboxed iframe without allow-scripts and supports download + cleanup", async () => {
  const createdUrls = [];
  const revokedUrls = [];
  const fetchCalls = [];
  let downloadedHref = "";
  let downloadedFilename = "";

  const origFetch = globalThis.fetch;
  const origCreate = URL.createObjectURL;
  const origRevoke = URL.revokeObjectURL;
  const origDoc = globalThis.document;

  globalThis.fetch = async (url, opts) => {
    fetchCalls.push({ url, opts });
    return {
      ok: true,
      status: 200,
      headers: new Headers({ "content-type": "application/pdf" }),
      async arrayBuffer() {
        return new TextEncoder().encode("%PDF-1.4\n1 0 obj\n<< /Type /Page >>\nendobj\n").buffer;
      },
    };
  };
  URL.createObjectURL = () => {
    const u = `blob:review-pdf-${createdUrls.length + 1}`;
    createdUrls.push(u);
    return u;
  };
  URL.revokeObjectURL = (u) => revokedUrls.push(u);
  globalThis.document = {
    body: { appendChild() {} },
    createElement() {
      return {
        set href(v) { downloadedHref = v; },
        set download(v) { downloadedFilename = v; },
        click() {},
        remove() {},
      };
    },
  };

  try {
    const host = makeHost();
    const ctx = {
      api: {
        buildUrl: (p) => p,
        headers: (extra = {}) => ({ "X-Bomcad-Role": "engineer", "X-Bomcad-Actor": "test", ...extra }),
        async get() {
          return {
            project: "Pump mount",
            section: "guides",
            guides: [
              {
                id: "docs-assembly",
                title: "Assembling the pump mount",
                summary: "Six steps, from the base plate to the cover.",
                section: "docs",
                filename: "assembly.pdf",
                pages: 2,
                size_bytes: 79416,
                parts: [{ id: "PM-0001", name: "Pump mount" }],
                pdf_url: "/api/engineering/review?section=guide-pdf&id=docs-assembly",
              },
            ],
            problems: [],
          };
        },
      },
    };

    const cleanup = await renderProjectReview(host, ctx, () => false, "guides");
    await flushMicrotasks();

    assert.equal(fetchCalls.length, 1);
    assert.equal(fetchCalls[0].url, "/api/engineering/review?section=guide-pdf&id=docs-assembly");
    assert.equal(fetchCalls[0].opts.headers["X-Bomcad-Role"], "engineer");
    assert.equal(fetchCalls[0].opts.headers.Accept, "application/pdf");
    assert.equal(fetchCalls[0].opts.redirect, "error");

    const stageHost = host.querySelector("#review-guide-stage-host");
    const pdfHost = stageHost.querySelector("#review-pdf-host");
    assert.ok(pdfHost.innerHTML.includes("<iframe"), "Should render PDF iframe");
    assert.ok(pdfHost.innerHTML.includes('sandbox="allow-same-origin"'), "Iframe must be sandboxed");
    assert.ok(!pdfHost.innerHTML.includes("allow-scripts"), "Sandboxed PDF iframe must NOT allow scripts");
    assert.ok(pdfHost.innerHTML.includes("blob:review-pdf-1"), "Iframe must use authenticated Blob URL");

    // Trigger authenticated download
    await stageHost.querySelector("#review-guide-download").trigger("click");
    assert.equal(downloadedHref, "blob:review-pdf-1");
    assert.equal(downloadedFilename, "assembly.pdf");

    cleanup();
    assert.deepEqual(revokedUrls, ["blob:review-pdf-1"], "Cleanup must revoke PDF blob URL");
  } finally {
    globalThis.fetch = origFetch;
    URL.createObjectURL = origCreate;
    URL.revokeObjectURL = origRevoke;
    globalThis.document = origDoc;
  }
});

await test("Empty states, non-PDF refusal, stale guard, and error handling work cleanly", async () => {
  // Empty checks/changes/guides
  for (const sec of ["checks", "changes", "guides"]) {
    const host = makeHost();
    const ctx = {
      api: {
        async get() {
          return { project: "Empty", section: sec, checks: [], changes: [], guides: [], problems: [] };
        },
      },
    };
    const cleanup = await renderProjectReview(host, ctx, () => false, sec);
    assert.ok(host.innerHTML.includes("empty-state"), `${sec} should render clean empty state`);
    cleanup?.();
  }

  // Non-PDF response in Guides must error instead of embedding HTML
  const origFetch = globalThis.fetch;
  globalThis.fetch = async () => ({
    ok: true,
    status: 200,
    headers: new Headers({ "content-type": "text/html" }),
    async arrayBuffer() { return new TextEncoder().encode("<h1>bad</h1>").buffer; },
  });
  try {
    const host = makeHost();
    const ctx = {
      api: {
        buildUrl: (p) => p,
        headers: () => ({}),
        async get() {
          return {
            project: "Test",
            section: "guides",
            guides: [{ id: "g1", title: "Bad", filename: "bad.pdf", pdf_url: "/api/engineering/review?section=guide-pdf&id=g1" }],
          };
        },
      },
    };
    const cleanup = await renderProjectReview(host, ctx, () => false, "guides");
    await flushMicrotasks();
    const pdfHost = host.querySelector("#review-guide-stage-host").querySelector("#review-pdf-host");
    assert.ok(!pdfHost.innerHTML.includes("<iframe"), "Must NOT embed non-PDF content");
    assert.ok(pdfHost.innerHTML.includes("Could not load guide PDF"));
    cleanup?.();
  } finally {
    globalThis.fetch = origFetch;
  }

  // Stale guard suppresses writes
  const staleHost = makeHost();
  staleHost.innerHTML = "keep";
  await renderProjectReview(staleHost, { api: { async get() { return {}; } } }, () => true, "checks");
  assert.equal(staleHost.innerHTML, "keep");

  // Unknown section renders clean error banner
  const errHost = makeHost();
  await renderProjectReview(errHost, { api: { async get() { return {}; } } }, () => false, "unknown");
  assert.ok(errHost.innerHTML.includes("Unknown review section"));
});

console.log(`\nSummary: ${passed} passed, ${failed} failed.`);
if (failed > 0) process.exit(1);
