import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { describe, it } from "node:test";
import { fileURLToPath } from "node:url";

import {
  AssetUrlCache,
  buildChangePicUrl,
  buildGuideUrl,
  buildRenderUrl,
  buildSceneUrl,
  buildThumbUrl,
  cleanParams,
  defaultViewForPart,
  formatBytes,
  formatCurrency,
  formatDuration,
  formatGrams,
  formatMinutes,
  formatMm,
  formatMm3,
  formatQty,
  normalizeBuildPlan,
  normalizeChanges,
  normalizeChecks,
  normalizeFitMeasure,
  normalizeGuides,
  normalizeParts,
  normalizePrintColor,
  normalizePrintSummary,
  normalizeProjects,
  sanitizeBasename,
  sanitizeProjectHandle,
  sniffSceneFilename,
  summarizePick,
} from "../src/api.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.resolve(here, "../dist");

describe("URL builders & asset sanitization", () => {
  it("validates project handles and rejects unsafe paths", () => {
    assert.equal(sanitizeProjectHandle("p1"), "p1");
    assert.equal(sanitizeProjectHandle("proj_2026-alpha.1"), "proj_2026-alpha.1");
    assert.throws(() => sanitizeProjectHandle(""));
    assert.throws(() => sanitizeProjectHandle("../etc"));
    assert.throws(() => sanitizeProjectHandle("p1/secret"));
    assert.throws(() => sanitizeProjectHandle("p1?foo=bar"));
  });

  it("extracts and sanitizes basenames for change pictures", () => {
    assert.equal(sanitizeBasename("/Users/derek/proj/changes/001/front-before.png"), "front-before.png");
    assert.equal(sanitizeBasename("C:\\proj\\001\\side-after.webp"), "side-after.webp");
    assert.throws(() => sanitizeBasename(".."));
    assert.throws(() => sanitizeBasename("a/.."));
    assert.throws(() => sanitizeBasename("foo..bar.png"));
    assert.throws(() => sanitizeBasename(""));
  });

  it("builds valid scene, render, thumb, guide, and change-pic URLs", () => {
    const sceneUrl = buildSceneUrl("p1", { view: "3d", name: "PM-0001", unused: null, empty: "" });
    const parsedScene = new URL(sceneUrl, "https://local.test");
    assert.equal(parsedScene.pathname, "/api/scene");
    assert.equal(parsedScene.searchParams.get("project"), "p1");
    assert.deepEqual(JSON.parse(parsedScene.searchParams.get("view")), { view: "3d", name: "PM-0001" });

    const renderUrl = buildRenderUrl("p1", { view: "print", name: "cover", layer: 42, color: "speed" }, 5000, 50);
    const parsedRender = new URL(renderUrl, "https://local.test");
    assert.equal(parsedRender.pathname, "/api/render");
    assert.equal(parsedRender.searchParams.get("w"), "2400"); // clamped max
    assert.equal(parsedRender.searchParams.get("h"), "120"); // clamped min
    assert.deepEqual(JSON.parse(parsedRender.searchParams.get("view")), {
      view: "print",
      name: "cover",
      layer: 42,
      color: "speed",
    });

    assert.equal(buildThumbUrl("p1", "pump mount", 320), "/api/thumb?project=p1&name=pump%20mount&px=320");
    assert.equal(buildGuideUrl("p1", "docs/assembly.pdf"), "/api/guide?project=p1&name=docs%2Fassembly.pdf");
    assert.throws(() => buildGuideUrl("p1", "../secret.pdf"));

    assert.equal(
      buildChangePicUrl("p1", "001-ribs", "/abs/path/001-ribs/iso-before.webp"),
      "/api/change-pic?project=p1&change=001-ribs&file=iso-before.webp",
    );
    assert.throws(() => buildChangePicUrl("p1", "../evil", "a.png"));
  });

  it("strips empty/null/undefined optional RPC params", () => {
    assert.deepEqual(
      cleanParams({ project: "p1", name: "cover", query: "", component: null, plate: undefined, quantity: 5 }),
      { project: "p1", name: "cover", quantity: 5 },
    );
  });

  it("sniffs binary scene headers so flat .mesh and .glb do not mis-dispatch as .stl", () => {
    // GLB magic "glTF"
    const glb = new Uint8Array([0x67, 0x6c, 0x54, 0x46, 0, 0, 0, 0]);
    assert.equal(sniffSceneFilename(glb, "bracket.stl"), "bracket.glb");

    // Flat .mesh: u32 LE header length + '{"v":3}'
    const header = new TextEncoder().encode('{"v":3}');
    const flat = new Uint8Array(4 + header.length);
    new DataView(flat.buffer).setUint32(0, header.length, true);
    flat.set(header, 4);
    assert.equal(sniffSceneFilename(flat, "bracket.stl"), "bracket.mesh");

    // Raw ASCII STL keeps .stl
    const stl = new TextEncoder().encode("solid bracket\nendsolid bracket\n");
    assert.equal(sniffSceneFilename(stl, "bracket.stl"), "bracket.stl");
  });
});

describe("Formatters & Pick summarization", () => {
  it("formats durations, minutes, currency, dimensions, grams, quantities, and bytes", () => {
    assert.equal(formatDuration(45), "45s");
    assert.equal(formatDuration(755), "13m");
    assert.equal(formatDuration(5040), "1h 24m");
    assert.equal(formatDuration(7200), "2h");

    assert.equal(formatMinutes(0.5), "30s");
    assert.equal(formatMinutes(45), "45m");
    assert.equal(formatMinutes(90), "1h 30m");

    assert.equal(formatCurrency(12.5), "$12.50");
    assert.equal(formatCurrency(null), "—");
    assert.equal(formatCurrency(undefined), "—");
    assert.equal(formatCurrency(""), "—");
    assert.equal(formatDuration(null), "—");
    assert.equal(formatMinutes(null), "—");
    assert.equal(formatMm(null), "—");
    assert.equal(formatMm3(null), "—");
    assert.equal(formatGrams(null), "—");
    assert.equal(formatQty(null), "—");
    assert.equal(formatBytes(null), "—");

    assert.equal(formatMm(0.25), "0.25 mm");
    assert.equal(formatMm(-0.0001), "0 mm");
    assert.equal(formatMm(12.1234, 2), "12.12 mm");

    assert.equal(formatMm3(0), "0 mm³");
    assert.equal(formatMm3(0.0042), "0.0042 mm³");
    assert.equal(formatMm3(42.56), "42.6 mm³");

    assert.equal(formatGrams(18.46), "18.5 g");
    assert.equal(formatGrams(18.0), "18 g");
    assert.equal(formatGrams(1250), "1.25 kg");

    assert.equal(formatQty(4, "ea"), "4");
    assert.equal(formatQty(2.5, "m"), "2.5 m");

    assert.equal(formatBytes(512), "512 B");
    assert.equal(formatBytes(14500), "15 KB");
    assert.equal(formatBytes(2_400_000), "2.4 MB");
  });

  it("summarizes viewer pick payloads cleanly", () => {
    assert.equal(
      summarizePick({ solid: "cover", pick: { kind: "circle", d: 20.109 } }),
      "cover · circle Ø20.109 mm",
    );
    assert.equal(
      summarizePick({ solid: "housing", pick: { kind: "straight", length: 14.5 } }),
      "housing · edge 14.500 mm",
    );
    assert.equal(summarizePick({ solid: "motor", pick: { kind: "plane" } }), "motor · plane");
  });
});

describe("API Data Normalizers", () => {
  it("normalizes projects.list and parts.list", () => {
    const projs = normalizeProjects({
      host_name: "Derek's MacBook Air",
      projects: [{ project: "p1", name: "Pump Mount", counts: { parts: 6, fits: 2 }, standing: { fail: 1, checks: 4 } }],
      active: { project: "p1", view: { view: "3d", name: "PM-0001" }, title: "Pump Mount" },
    });
    assert.equal(projs.hostName, "Derek's MacBook Air");
    assert.equal(projs.projects.length, 1);
    assert.equal(projs.projects[0].handle, "p1");
    assert.equal(projs.projects[0].standing.fail, 1);

    const parts = normalizeParts({
      sections: [
        {
          title: "Products",
          items: [
            { name: "PM-0001", title: "Pump Mount", kind: "assembly", views: ["3d", "print", "fit"], marks: { print: true, failing: true } },
            { name: "SCR-M3", title: "M3x12 Screw", kind: "bought", views: [], marks: { print: false, failing: false } },
          ],
        },
      ],
    });
    assert.equal(parts.total, 2);
    assert.deepEqual(defaultViewForPart(parts.all[0]), { view: "3d", name: "PM-0001" });
    assert.deepEqual(defaultViewForPart(parts.all[1]), { view: "parts", name: "SCR-M3" });
  });

  it("normalizes print.summary and maps color mode aliases cleanly", () => {
    assert.equal(normalizePrintColor("feature"), "type");
    assert.equal(normalizePrintColor("layer"), "height");
    assert.equal(normalizePrintColor("speed"), "speed");
    assert.equal(normalizePrintColor("filament"), "filament");

    const stale = normalizePrintSummary({
      plate: 1,
      plates: 2,
      layers: 180,
      seconds: 5040,
      seconds_source: "plate",
      grams: 42.3,
      printer: "Bambu Lab X1C",
      nozzle: 0.4,
      filament: [{ material: "PETG" }],
      stale: true,
      slice: { state: "stale", verdict: "Older than the model: slice again", why: "Model volume changed" },
    });
    assert.equal(stale.freshness, "stale");
    assert.equal(stale.layers, 180);
    assert.deepEqual(stale.materials, ["PETG"]);

    const rec = normalizePrintSummary({
      plate: 1,
      layers: 90,
      seconds: 88,
      seconds_source: "recording",
      grams: 12,
      stale: false,
      slice: { state: "current" },
    });
    assert.equal(rec.isRecording, true);
    assert.equal(rec.seconds, null);
    assert.equal(rec.grams, null);
    assert.equal(rec.freshness, "current");
  });

  it("normalizes fit.measure states and meant ranges", () => {
    const tight = normalizeFitMeasure({
      state: "tight",
      least: { mm: 0.08 },
      meant: [0.15, 0.35],
      interference_mm3: 0,
      travel: { free_mm: 24, meant_mm: 25 },
      a: "pump",
      b: "cover",
      summary: "Too tight at rib.",
    });
    assert.equal(tight.label, "Tight");
    assert.equal(tight.tone, "warn");
    assert.equal(tight.meantText, "0.15 mm to 0.35 mm");
    assert.equal(tight.leastMm, 0.08);
    assert.equal(tight.travel.freeMm, 24);

    const cuts = normalizeFitMeasure({ state: "cuts", meant: [0.2, null], interference_mm3: 1.4 });
    assert.equal(cuts.tone, "bad");
    assert.equal(cuts.meantText, "≥ 0.2 mm");
  });

  it("normalizes build.plan with stock shortages and bom fallback", () => {
    const plan = normalizeBuildPlan({
      id: "PM-0001",
      name: "Pump Mount",
      quantity: 5,
      usd: 75,
      minutes: 60,
      hourlyRate: 40,
      rows: [
        { id: "COV", name: "Cover", kind: "made", assembly: false, quantity: 5, unit: "ea", usd: 25, minutes: 30 },
        { id: "M3", name: "M3 Screw", kind: "bought", assembly: false, quantity: 20, unit: "ea", usd: 50, minutes: 30 },
      ],
      stock: [
        { id: "m3", name: "M3 Screw", unit: "ea", available: 12, incoming: 100, needed: 20, shortage: 8, estimated: false },
      ],
    });
    assert.equal(plan.unitUsd, 15);
    assert.equal(plan.totalUsd, 75);
    assert.equal(plan.shortageCount, 1);
    assert.equal(plan.buildableFromStock, 3); // 12 available / (20/5 = 4 per unit) = 3

    const fallback = normalizeBuildPlan(
      {
        of: [{ id: "PM-0001", name: "Pump Mount", quantity: 2 }],
        make: [{ id: "COV", name: "Cover", kind: "made", quantity: 2, unit: "ea", used_in: [] }],
        buy: [{ id: "M3", name: "M3 Screw", kind: "bought", quantity: 8, unit: "ea", used_in: [] }],
        tools: [],
        other: [],
      },
      true,
    );
    assert.equal(fallback.quantity, 2);
    assert.equal(fallback.rows.length, 2);
    assert.equal(fallback.toBuyCount, 1);
  });

  it("sorts checks failures first and tallies counts accurately", () => {
    const res = normalizeChecks({
      checks: [
        { id: "c1", title: "Print fresh", kind: "print", state: "pass" },
        { id: "c2", title: "Pump fit", kind: "fit", state: "fail", evidence_view: { view: "fit", name: "pump" } },
        { id: "c3", title: "Wall gap", kind: "rule", state: "measuring" },
      ],
    });
    assert.deepEqual(
      res.checks.map((c) => c.id),
      ["c2", "c3", "c1"],
    );
    assert.deepEqual(res.counts, { total: 3, pass: 1, fail: 1, measuring: 1, unmeasured: 0 });
  });

  it("normalizes changes basenames and groups guides into shelves", () => {
    const ch = normalizeChanges({
      changes: [
        {
          id: "001",
          title: "Rib thickening",
          pairs: [{ label: "Front", before: "/abs/001/front-before.png", after: "/abs/001/front-after.png" }],
          pictures: ["/abs/001/front-before.png"],
        },
      ],
      on_disk: [{ file: "cad/cover.stl", name: "COV", previous: true }],
    });
    assert.equal(ch.changes[0].pairs[0].before, "front-before.png");
    assert.equal(ch.changes[0].pairs[0].after, "front-after.png");
    assert.equal(ch.onDisk[0].previous, true);

    const g = normalizeGuides({
      guides: [
        { name: "docs/a.pdf", title: "A", section: "docs", pages: 4 },
        { name: "docs/b.pdf", title: "B", section: "docs", pages: 2 },
        { name: "spec.pdf", title: "Spec", section: "Root", pages: 1 },
      ],
    });
    assert.equal(g.shelves.length, 2);
    assert.equal(g.shelves[0].items.length, 2);
  });
});

describe("AssetUrlCache LRU & lifecycle", () => {
  it("caches, deduplicates inflight fetches, evicts LRU, and revokes Object URLs", async () => {
    const revoked = [];
    let seq = 0;
    const origCreate = URL.createObjectURL;
    const origRevoke = URL.revokeObjectURL;
    URL.createObjectURL = () => `blob:test-${++seq}`;
    URL.revokeObjectURL = (u) => revoked.push(u);

    try {
      let calls = 0;
      const tunnel = {
        async getAsset(p) {
          calls++;
          return { bytes: new Uint8Array([1, 2, 3]), contentType: "image/png", etag: p };
        },
      };
      const cache = new AssetUrlCache(tunnel, 2);
      const [a1, a2] = await Promise.all([cache.getUrl("/api/thumb?a=1"), cache.getUrl("/api/thumb?a=1")]);
      assert.equal(calls, 1);
      assert.equal(a1.url, a2.url);

      const b = await cache.getUrl("/api/thumb?b=2");
      const c = await cache.getUrl("/api/thumb?c=3");
      assert.equal(calls, 3);
      assert.equal(revoked.length, 1);
      assert.equal(revoked[0], a1.url);

      cache.clear();
      assert.ok(revoked.includes(b.url));
      assert.ok(revoked.includes(c.url));
    } finally {
      URL.createObjectURL = origCreate;
      URL.revokeObjectURL = origRevoke;
    }
  });
});

describe("Production bundle artifacts (dist/)", () => {
  it("contains valid boot.json, remote.js exporting mount, remote.css, and edges-worker.js", () => {
    const bootPath = path.join(distDir, "boot.json");
    assert.ok(fs.existsSync(bootPath), "dist/boot.json exists");
    const boot = JSON.parse(fs.readFileSync(bootPath, "utf8"));
    assert.match(boot.version, /^[0-9a-f]{12}$/);
    assert.deepEqual(boot.files, {
      css: "/app/remote.css",
      js: "/app/remote.js",
      worker: "/app/edges-worker.js",
    });

    for (const f of ["remote.js", "remote.css", "edges-worker.js"]) {
      const p = path.join(distDir, f);
      assert.ok(fs.existsSync(p), `dist/${f} exists`);
      assert.ok(fs.statSync(p).size > 0, `dist/${f} is non-empty`);
    }

    const jsText = fs.readFileSync(path.join(distDir, "remote.js"), "utf8");
    assert.match(jsText, /export\s*\{[^}]*\bmount\b[^}]*\}/, "dist/remote.js exports mount()");
  });
});
