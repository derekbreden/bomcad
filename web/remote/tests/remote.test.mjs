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

import {
  AREA_LABELS,
  DESTINATIONS,
  SELECTION_MODES,
  assessSelectionForMode,
  destinationForView,
  isSelectionModeView,
  partSupportsMode,
  supportedAreas,
  switchSelectionMode,
} from "../src/navigation.js";
import { mount } from "../src/app.js";

const here = path.dirname(fileURLToPath(import.meta.url));
const distDir = path.resolve(here, "../dist");
const srcDir = path.resolve(here, "../src");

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
    assert.equal(sanitizeBasename("/Users/example/proj/changes/001/front-before.png"), "front-before.png");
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

describe("Product hierarchy, capabilities & selection modes (navigation.js)", () => {
  it("defines exact 5 destinations in order and positions 3D, Print, Fit as selection modes under Parts", () => {
    assert.deepEqual(
      DESTINATIONS.map((d) => d.label),
      ["Parts", "Materials", "Checks", "Changes", "Guides"],
    );
    assert.deepEqual(
      DESTINATIONS.map((d) => d.id),
      ["parts", "build", "check", "change", "guide"],
    );
    assert.deepEqual(
      SELECTION_MODES.map((m) => m.label),
      ["3D", "Print", "Fit"],
    );

    assert.equal(AREA_LABELS.engineering, "Engineering");
    assert.equal(destinationForView("parts"), "parts");
    assert.equal(destinationForView("3d"), "parts");
    assert.equal(destinationForView("print"), "parts");
    assert.equal(destinationForView("fit"), "parts");
    assert.equal(destinationForView("build"), "build");
    assert.equal(destinationForView("bom"), "build");
    assert.equal(destinationForView("cost"), "build");
    assert.equal(destinationForView("check"), "check");
    assert.equal(destinationForView("change"), "change");
    assert.equal(destinationForView("guide"), "guide");

    assert.equal(isSelectionModeView("3d"), true);
    assert.equal(isSelectionModeView("print"), true);
    assert.equal(isSelectionModeView("fit"), true);
    assert.equal(isSelectionModeView("parts"), false);
    assert.equal(isSelectionModeView("build"), false);
  });

  it("exposes Engineering only unless connection explicitly advertises Operations or Books", () => {
    assert.deepEqual(supportedAreas(), ["engineering"]);
    assert.deepEqual(supportedAreas({ hostName: "Derek's Mac" }, { projects: [] }), ["engineering"]);
    assert.deepEqual(supportedAreas({ capabilities: { areas: ["engineering"] } }), ["engineering"]);
    assert.deepEqual(
      supportedAreas({ capabilities: { areas: ["operations", "books", "unknown"] } }),
      ["engineering", "operations", "books"],
    );
  });

  it("keeps selected part stable across 3D, Print, and Fit mode switches", () => {
    const partsData = normalizeParts({
      sections: [
        {
          title: "Parts",
          items: [
            { name: "PM-0001", title: "Pump Mount", kind: "assembly", views: ["3d", "print", "fit"], marks: { print: true, assembly: true } },
            { name: "BRK-01", title: "Side Bracket", kind: "made", views: ["3d"], marks: { print: false } },
          ],
        },
      ],
    });

    const toPrint = switchSelectionMode({
      mode: "print",
      selectedPartName: "BRK-01",
      currentView: { view: "3d", name: "BRK-01" },
      partsData,
    });
    assert.deepEqual(toPrint, { view: "print", name: "BRK-01" });

    const toFit = switchSelectionMode({
      mode: "fit",
      selectedPartName: "BRK-01",
      currentView: toPrint,
      partsData,
    });
    assert.deepEqual(toFit, { view: "fit", name: "BRK-01" });

    // Switching back from a declared fit ID preserves the selected part
    const backTo3d = switchSelectionMode({
      mode: "3d",
      selectedPartName: "BRK-01",
      currentView: { view: "fit", name: "pump-cover" },
      partsData,
    });
    assert.deepEqual(backTo3d, { view: "3d", name: "BRK-01" });
  });

  it("honestly classifies absent print, absent 3D model, assembly print probe, valid fits, and invalid selections", () => {
    const partsData = normalizeParts({
      sections: [
        {
          title: "Parts",
          items: [
            { name: "ASM-01", title: "Main Assembly", kind: "assembly", views: ["3d"], marks: { print: false, assembly: true } },
            { name: "COV-01", title: "Cover", kind: "made", views: ["3d", "print"], marks: { print: true } },
            { name: "BRK-01", title: "Side Bracket", kind: "made", views: ["3d"], marks: { print: false } },
            { name: "SCR-M3", title: "M3 Screw", kind: "bought", views: [], marks: { print: false } },
          ],
        },
      ],
    });
    const checksData = normalizeChecks({
      checks: [{ id: "fit:pump-cover", kind: "fit", title: "Pump to Cover", state: "pass" }],
    });

    assert.equal(partSupportsMode(partsData.all[1], "print"), true);
    assert.equal(partSupportsMode(partsData.all[2], "print"), false);

    // Non-printable made part -> honest absent-print without replacing selection
    const absentPrint = assessSelectionForMode({
      mode: "print",
      view: { view: "print", name: "BRK-01" },
      selectedPartName: "BRK-01",
      partsData,
      checksData,
    });
    assert.equal(absentPrint.status, "absent-print");
    assert.equal(absentPrint.targetName, "BRK-01");
    assert.deepEqual(absentPrint.printableParts.map((p) => p.name), ["COV-01"]);

    // Assembly without direct print mark probes printable sub-components
    const asmPrint = assessSelectionForMode({
      mode: "print",
      view: { view: "print", name: "ASM-01" },
      selectedPartName: "ASM-01",
      partsData,
      checksData,
    });
    assert.equal(asmPrint.status, "ready");
    assert.equal(asmPrint.isAssemblyProbe, true);

    // Catalog-only bought part in 3D -> honest absent-model
    const absentModel = assessSelectionForMode({
      mode: "3d",
      view: { view: "3d", name: "SCR-M3" },
      selectedPartName: "SCR-M3",
      partsData,
      checksData,
    });
    assert.equal(absentModel.status, "absent-model");

    // Deleted / invalid selection across modes -> honest invalid-selection
    for (const mode of ["3d", "print", "fit"]) {
      const invalid = assessSelectionForMode({
        mode,
        view: { view: mode, name: "GHOST-99" },
        selectedPartName: null,
        partsData,
        checksData,
      });
      assert.equal(invalid.status, "invalid-selection", `${mode} should flag invalid-selection`);
    }

    // Declared fit ID and solid pair remain valid in Fit mode
    const declaredFit = assessSelectionForMode({
      mode: "fit",
      view: { view: "fit", name: "pump-cover" },
      selectedPartName: "BRK-01",
      partsData,
      checksData,
    });
    assert.equal(declaredFit.status, "ready");
    assert.equal(declaredFit.isDeclaredFit, true);
    assert.equal(declaredFit.part.name, "BRK-01");

    const pairFit = assessSelectionForMode({
      mode: "fit",
      view: { view: "fit", name: "pump+cover" },
      selectedPartName: "BRK-01",
      partsData,
      checksData,
    });
    assert.equal(pairFit.status, "ready");

    // Missing selection
    const empty = assessSelectionForMode({ mode: "print", view: { view: "print" }, partsData, checksData });
    assert.equal(empty.status, "no-selection");
  });
});

describe("Paired PWA mounted shell behavior (app.js)", () => {
  function createMockDom() {
    class MockNode {
      constructor(nodeType, tagName = "") {
        this.nodeType = nodeType;
        this.tagName = tagName.toUpperCase();
        this.children = [];
        this.parentNode = null;
        this.attrs = new Map();
        this.dataset = {};
        this.style = {};
        this.listeners = new Map();
        this._text = "";
        this._value = "";
        this.disabled = false;
        this.selected = false;
        this.classList = {
          _set: new Set(),
          add: (...cls) => {
            for (const c of cls) if (c) this.classList._set.add(c);
          },
          remove: (...cls) => {
            for (const c of cls) this.classList._set.delete(c);
          },
          toggle: (c, force) => {
            const next = force === undefined ? !this.classList._set.has(c) : Boolean(force);
            if (next) this.classList._set.add(c);
            else this.classList._set.delete(c);
            return next;
          },
          contains: (c) => this.classList._set.has(c),
        };
      }
      get className() {
        return [...this.classList._set].join(" ");
      }
      set className(val) {
        this.classList._set = new Set(String(val || "").split(/\s+/).filter(Boolean));
      }
      get firstChild() {
        return this.children[0] || null;
      }
      get isConnected() {
        return true;
      }
      get options() {
        return this.children.filter((c) => c.tagName === "OPTION");
      }
      get value() {
        if (this.tagName === "SELECT" && !this._value) {
          const sel = this.options.find((o) => o.selected) || this.options[0];
          return sel ? sel.value : "";
        }
        return this._value;
      }
      set value(v) {
        this._value = String(v ?? "");
      }
      get textContent() {
        if (this.nodeType === 3) return this._text;
        return this.children.map((c) => c.textContent).join("");
      }
      set textContent(v) {
        if (this.nodeType === 3) {
          this._text = String(v ?? "");
          return;
        }
        this.children = [];
        if (v !== "" && v !== null && v !== undefined) {
          const t = new MockNode(3);
          t._text = String(v);
          this.appendChild(t);
        }
      }
      appendChild(child) {
        child.parentNode = this;
        this.children.push(child);
        return child;
      }
      append(...nodes) {
        for (const n of nodes) {
          if (n === null || n === undefined || n === false) continue;
          if (n instanceof MockNode) this.appendChild(n);
          else {
            const t = new MockNode(3);
            t._text = String(n);
            this.appendChild(t);
          }
        }
      }
      removeChild(child) {
        const idx = this.children.indexOf(child);
        if (idx >= 0) this.children.splice(idx, 1);
        child.parentNode = null;
        return child;
      }
      remove() {
        this.parentNode?.removeChild(this);
      }
      setAttribute(k, v) {
        if (k === "class") this.className = v;
        else if (k === "value") this._value = String(v);
        else this.attrs.set(k, String(v));
      }
      getAttribute(k) {
        if (k === "class") return this.className;
        return this.attrs.has(k) ? this.attrs.get(k) : null;
      }
      removeAttribute(k) {
        this.attrs.delete(k);
      }
      addEventListener(type, fn) {
        if (!this.listeners.has(type)) this.listeners.set(type, new Set());
        this.listeners.get(type).add(fn);
      }
      removeEventListener(type, fn) {
        this.listeners.get(type)?.delete(fn);
      }
      dispatch(type, ev = {}) {
        const event = { target: this, preventDefault() {}, stopPropagation() {}, ...ev };
        for (const fn of this.listeners.get(type) || []) fn(event);
      }
      click() {
        if (!this.disabled) this.dispatch("click");
      }
      // Minimal <bomcad-viewer> hooks
      clear() {}
      frame() {}
      only() {}
      xray() {}
      highlight() {}
      select() {}
      find() {}
      async loadBytes() {
        this.solids = [{ index: 0, name: "body", data: { indices: new Uint16Array(9) } }];
        this.state = { hidden: new Set(), xray: new Set(), lit: new Set() };
      }
    }

    function walk(node, pred, out = []) {
      if (pred(node)) out.push(node);
      for (const ch of node.children) walk(ch, pred, out);
      return out;
    }

    const docListeners = new Map();
    const docEl = new MockNode(1, "html");
    const mockDocument = {
      documentElement: docEl,
      createElement: (tag) => new MockNode(1, tag),
      createElementNS: (_ns, tag) => new MockNode(1, tag),
      createTextNode: (text) => {
        const n = new MockNode(3);
        n._text = String(text);
        return n;
      },
      querySelector: () => null,
      addEventListener: (t, fn) => {
        if (!docListeners.has(t)) docListeners.set(t, new Set());
        docListeners.get(t).add(fn);
      },
      removeEventListener: (t, fn) => docListeners.get(t)?.delete(fn),
    };

    const mockWindow = {
      innerWidth: 1280,
      matchMedia: () => ({ matches: false, addEventListener() {}, removeEventListener() {} }),
      addEventListener() {},
      removeEventListener() {},
    };

    return { MockNode, mockDocument, mockWindow, walk };
  }

  it("renders Engineering -> Project picker -> 5 Destinations, preserves selection across 3D/Print/Fit, handles absent print & invalid selection honestly, and keeps pairing/Mac controls", async () => {
    const { MockNode, mockDocument, mockWindow, walk } = createMockDom();
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const prevNode = globalThis.Node;
    const prevRaf = globalThis.requestAnimationFrame;
    globalThis.document = mockDocument;
    globalThis.window = mockWindow;
    globalThis.Node = MockNode;
    globalThis.requestAnimationFrame = (fn) => fn();

    let currentParts = [
      { name: "PM-0001", title: "Pump Mount", kind: "assembly", views: ["3d", "print", "fit"], marks: { print: true, failing: true, assembly: true } },
      { name: "BRK-01", title: "Side Bracket", kind: "made", views: ["3d"], marks: { print: false, failing: false, assembly: false } },
      { name: "SCR-M3", title: "M3 Screw", kind: "bought", views: [], marks: { print: false, failing: false, assembly: false } },
    ];
    const rpcCalls = [];
    let unpaired = false;
    let eventHandler = null;

    const fakeTunnel = {
      async call(method, params) {
        rpcCalls.push({ method, params });
        if (method === "projects.list") {
          return {
            host_name: "Derek's MacBook",
            projects: [
              { project: "p1", name: "Pump Mount", counts: { parts: 3, fits: 1, changes: 1, guides: 1 }, standing: { checks: 1, fail: 1 } },
              { project: "p2", name: "Test Jig", counts: { parts: 1 }, standing: { checks: 0, fail: 0 } },
            ],
          };
        }
        if (method === "parts.list") {
          return { sections: [{ title: "All", items: currentParts }] };
        }
        if (method === "checks.list") {
          return { checks: [{ id: "fit:pump-cover", kind: "fit", title: "Pump to Cover", state: "fail" }] };
        }
        if (method === "fit.choices") {
          return { fits: [{ id: "pump-cover", name: "Pump to Cover", state: "fail" }], neighbours: [] };
        }
        if (method === "fit.measure") {
          throw new Error("No declared fit for this part");
        }
        if (method === "view.details" || method === "part.details") {
          return { title: params?.view?.name || "Details", sections: [] };
        }
        if (method === "versions.list") {
          return { versions: [] };
        }
        if (method === "mac.open") {
          return { ok: true };
        }
        return {};
      },
      async getAsset() {
        return { bytes: new Uint8Array([1, 2, 3, 4]), contentType: "application/octet-stream" };
      },
      onEvent(fn) {
        eventHandler = fn;
        return () => {
          eventHandler = null;
        };
      },
      onStatus() {
        return () => {};
      },
      reconnect() {},
      unpair() {
        unpaired = true;
      },
    };

    const root = new MockNode(1, "div");
    let unmount;
    try {
      unmount = mount(root, fakeTunnel, { hostName: "Derek's MacBook", label: "iPad Pro" });
      await unmount.ready;

      // 1. Upper-left Engineering area header, NO fake Operations or Books
      const areaTitle = walk(root, (n) => n.classList?.contains("bc-area-title"))[0];
      assert.equal(areaTitle?.textContent, "Engineering");
      const allText = root.textContent;
      assert.ok(!allText.includes("Operations"), "Must not show Operations without capability");
      assert.ok(!allText.includes("Books"), "Must not show Books without capability");

      // 2. Project picker sits inside sidebar directly beneath Engineering
      const sidebar = walk(root, (n) => n.classList?.contains("bc-sidebar"))[0];
      assert.ok(sidebar.children[0].classList.contains("bc-area-header"), "Area header is first in sidebar");
      assert.ok(sidebar.children[1].classList.contains("bc-sidebar-project"), "Project picker is directly beneath Engineering");
      assert.ok(sidebar.children[2].classList.contains("bc-nav-places"), "Destinations sit directly beneath Project picker");

      const sidebarSelect = walk(sidebar, (n) => n.dataset?.role === "project-select-sidebar")[0];
      assert.deepEqual(
        sidebarSelect.options.map((o) => o.textContent),
        ["Pump Mount", "Test Jig"],
      );

      // 3. Exact 5 destinations in sidebar and mobile bottom bar
      const sidebarDestLabels = walk(sidebar.children[2], (n) => n.classList?.contains("bc-nav-label")).map(
        (n) => n.textContent,
      );
      assert.deepEqual(sidebarDestLabels, ["Parts", "Materials", "Checks", "Changes", "Guides"]);

      const mobileBar = walk(root, (n) => n.classList?.contains("bc-mobile-bar"))[0];
      const mobileDestLabels = walk(mobileBar, (n) => n.classList?.contains("bc-mob-label")).map(
        (n) => n.textContent,
      );
      assert.deepEqual(mobileDestLabels, ["Parts", "Materials", "Checks", "Changes", "Guides"]);

      // 4. Select BRK-01 (3D-only, no print) -> verify Selection Mode Bar [3D | Print | Fit] & stable selection
      const brkCard = walk(root, (n) => n.classList?.contains("bc-part-card") && n.textContent.includes("Side Bracket"))[0];
      assert.ok(brkCard, "Side Bracket card should exist in Parts");
      brkCard.click();
      await new Promise((r) => setTimeout(r, 10));

      const selBar = walk(root, (n) => n.classList?.contains("bc-selection-bar"))[0];
      assert.equal(selBar.classList.contains("hidden"), false, "Selection mode bar visible in 3D mode");
      const modeBtns = walk(selBar, (n) => n.getAttribute?.("role") === "tab");
      assert.deepEqual(
        modeBtns.map((b) => b.textContent),
        ["3D", "Print", "Fit"],
      );
      assert.equal(modeBtns[0].getAttribute("aria-selected"), "true");

      // Parts destination stays active while inspecting in 3D/Print/Fit
      const partsNavBtn = walk(sidebar, (n) => n.dataset?.destination === "parts")[0];
      assert.equal(partsNavBtn.getAttribute("aria-current"), "page");

      // Switch to Print for BRK-01 -> stays on BRK-01, does NOT call print.summary, shows honest absent-print
      rpcCalls.length = 0;
      modeBtns[1].click();
      await new Promise((r) => setTimeout(r, 10));

      assert.equal(
        rpcCalls.some((c) => c.method === "print.summary"),
        false,
        "Must not fire doomed print.summary for non-printable non-assembly part",
      );
      const printSection = walk(root, (n) => n.classList?.contains("bc-print"))[0];
      assert.match(printSection.textContent, /No sliced print for Side Bracket/);
      assert.match(printSection.textContent, /Printable parts in this project/);
      const selSelect = walk(selBar, (n) => n.classList?.contains("bc-selection-select"))[0];
      assert.equal(selSelect.value, "BRK-01", "Selection must remain BRK-01 on absent print");

      // Switch to Fit then back to 3D -> BRK-01 selection remains completely stable
      const modeBtnsAfterPrint = walk(selBar, (n) => n.getAttribute?.("role") === "tab");
      modeBtnsAfterPrint[2].click();
      await new Promise((r) => setTimeout(r, 10));
      const fitSection = walk(root, (n) => n.classList?.contains("bc-fit"))[0];
      assert.match(fitSection.textContent, /No clearance fit for Side Bracket/);
      assert.equal(selSelect.value, "BRK-01", "Selection must remain BRK-01 in Fit");

      const modeBtnsAfterFit = walk(selBar, (n) => n.getAttribute?.("role") === "tab");
      modeBtnsAfterFit[0].click();
      await new Promise((r) => setTimeout(r, 10));
      assert.equal(selSelect.value, "BRK-01", "Selection must remain BRK-01 returning to 3D");

      // 5. Open on Mac works with current selection
      const openMacBtn = walk(root, (n) => n.textContent === "Open on Mac")[0];
      openMacBtn.click();
      await new Promise((r) => setTimeout(r, 5));
      assert.ok(
        rpcCalls.some((c) => c.method === "mac.open" && c.params?.project === "p1" && c.params?.view?.name === "BRK-01"),
        "Open on Mac should send active view to Mac",
      );

      // 6. Removing BRK-01 on Mac triggers honest invalid-selection state
      currentParts = currentParts.filter((p) => p.name !== "BRK-01");
      eventHandler?.({ event: "project.changed", project: "p1" });
      await new Promise((r) => setTimeout(r, 20));
      const stage3dEl = walk(root, (n) => n.classList?.contains("bc-stage3d"))[0];
      assert.match(stage3dEl.textContent, /Selection not found/);

      // 7. Follow Mac reacts to mac.view
      const followBtn = walk(root, (n) => n.classList?.contains("bc-pill-toggle"))[0];
      followBtn.click();
      assert.equal(followBtn.getAttribute("aria-pressed"), "true");
      eventHandler?.({ event: "mac.view", project: "p1", view: { view: "check" }, title: "Checks" });
      await new Promise((r) => setTimeout(r, 10));
      const checksNavBtn = walk(sidebar, (n) => n.dataset?.destination === "check")[0];
      assert.equal(checksNavBtn.getAttribute("aria-current"), "page");

      // 8. Theme toggle flips cleanly between light and dark
      const shellEl = walk(root, (n) => n.classList?.contains("bc-shell"))[0];
      const themeBtn = walk(root, (n) => n.getAttribute?.("aria-label")?.includes("Light") || n.getAttribute?.("aria-label")?.includes("Dark"))[0];
      const beforeTheme = shellEl.dataset.theme;
      themeBtn.click();
      assert.notEqual(shellEl.dataset.theme, beforeTheme);

      // 9. Pairing / Forget this Mac confirmation triggers tunnel.unpair()
      const connBtn = walk(root, (n) => n.classList?.contains("bc-conn-pill"))[0];
      connBtn.click();
      const forgetBtn = walk(root, (n) => n.textContent === "Forget this Mac")[0];
      assert.ok(forgetBtn, "Device popover exposes Forget this Mac");
      forgetBtn.click();
      const confirmForget = walk(root, (n) => n.classList?.contains("bc-btn--danger") && n.textContent === "Forget this Mac")[0];
      assert.ok(confirmForget, "Confirm Forget button appears");
      confirmForget.click();
      assert.equal(unpaired, true, "Confirming Forget calls tunnel.unpair()");
    } finally {
      unmount?.();
      globalThis.document = prevDoc;
      globalThis.window = prevWin;
      globalThis.Node = prevNode;
      globalThis.requestAnimationFrame = prevRaf;
    }
  });

  it("hides project chevrons for <=1 project, omits agent/pick/revision relics, and allows standalone Operations & Books switching without an open CAD project", async () => {
    const { MockNode, mockDocument, mockWindow, walk } = createMockDom();
    const prevDoc = globalThis.document;
    const prevWin = globalThis.window;
    const prevNode = globalThis.Node;
    const prevRaf = globalThis.requestAnimationFrame;
    const prevHtml = globalThis.PAIRED_WORKSPACE_HTML;
    const prevWebAppHtml = globalThis.PAIRED_WEB_APP_HTML;
    const prevChannel = globalThis.MessageChannel;

    const iframes = [];
    const origCreateElement = mockDocument.createElement;
    mockDocument.createElement = (tag) => {
      const node = origCreateElement(tag);
      if (String(tag).toLowerCase() === "iframe") {
        node.contentWindow = {
          postMessage(payload, _origin, [port]) {
            node.payload = payload;
            node.port = port;
          },
        };
        node._isFrame = true;
      }
      return node;
    };
    const origAppendChild = MockNode.prototype.appendChild;
    MockNode.prototype.appendChild = function (child) {
      origAppendChild.call(this, child);
      if (child?._isFrame) {
        iframes.push(child);
        child.dispatch("load");
      }
      return child;
    };

    globalThis.document = mockDocument;
    globalThis.window = mockWindow;
    globalThis.Node = MockNode;
    globalThis.requestAnimationFrame = (fn) => fn();
    globalThis.PAIRED_WORKSPACE_HTML = "<!doctype html>";
    globalThis.PAIRED_WEB_APP_HTML = "<!doctype html><title>Unified</title>";
    globalThis.MessageChannel = class {
      constructor() {
        this.port2 = {
          replies: [],
          postMessage: (data) => this.port1.onmessage?.({ data }),
        };
        this.port1 = {
          close: () => { this.port2.closed = true; },
          postMessage: (data) => this.port2.replies.push(data),
        };
      }
    };

    let currentProjects = [
      { project: "p1", name: "Pump Mount", counts: { parts: 3, fits: 1 }, standing: { checks: 1, fail: 0 } },
    ];
    let currentAccess = {
      v2: true,
      operations: "engineer",
      books: "accountant",
      vault: "works",
      companies: [],
      plants: [],
      tenants: [
        { slug: "acme", name: "Acme Mfg", areas: ["engineering", "operations", "books"] },
        { slug: "consulting", name: "Consulting LLC", areas: ["books"] },
      ],
    };
    let eventHandler = null;
    const parts = [
      { name: "PM-0001", title: "Pump Mount", kind: "assembly", views: ["3d", "print", "fit"], marks: { print: true, assembly: true } },
      { name: "PM-0003", title: "Pump Bracket", kind: "made", views: ["3d", "print", "fit"], marks: { print: true } },
      { name: "SCR-M3", title: "M3 Screw", kind: "bought", views: [], marks: { print: false } },
    ];

    const fakeTunnel = {
      async call(method, params) {
        if (method === "projects.list") {
          return {
            host_name: "Studio Host",
            projects: currentProjects,
          };
        }
        if (method === "app.access") return currentAccess;
        if (method === "parts.list") return { sections: [{ title: "All", items: parts }] };
        if (method === "checks.list") return { checks: [{ id: "fit:pump-cover", kind: "fit", title: "Pump to Cover", state: "pass" }] };
        if (method === "fit.choices") return { fits: [{ id: "pump-cover", name: "Pump to Cover", state: "pass" }], neighbours: [] };
        if (method === "fit.measure") return { state: "fits", least: { mm: 0.2 }, interference_mm3: 0 };
        if (method === "print.summary") return { plate: 1, layers: 42, seconds: 600, grams: 14, slice: { state: "current" } };
        if (method === "view.details" || method === "part.details") return { title: params?.view?.name || "Details", sections: [] };
        if (method === "versions.list") return { versions: [] };
        return {};
      },
      async getAsset() {
        return { bytes: new Uint8Array([1, 2, 3, 4]), contentType: "application/octet-stream" };
      },
      onEvent(fn) {
        eventHandler = fn;
        return () => { eventHandler = null; };
      },
      onStatus() { return () => {}; },
    };

    const root = new MockNode(1, "div");
    let unmount;
    try {
      unmount = mount(root, fakeTunnel, { hostName: "Studio Host" });
      await unmount.ready;
      await new Promise((r) => setTimeout(r, 10));

      // 1. Single project: chevrons hidden, selects disabled, wraps marked .is-static
      const sidebarWrap = walk(root, (n) => n.classList?.contains("bc-project-select-wrap"))[0];
      const mobilePicker = walk(root, (n) => n.classList?.contains("bc-mobile-project-picker"))[0];
      const sidebarCaret = walk(sidebarWrap, (n) => n.classList?.contains("bc-select-caret"))[0];
      const mobileCaret = walk(mobilePicker, (n) => n.classList?.contains("bc-select-caret"))[0];
      const sidebarSelect = walk(sidebarWrap, (n) => n.dataset?.role === "project-select-sidebar")[0];
      const mobileSelect = walk(mobilePicker, (n) => n.dataset?.role === "project-select-mobile")[0];

      assert.equal(sidebarWrap.classList.contains("is-static"), true);
      assert.equal(mobilePicker.classList.contains("is-static"), true);
      assert.equal(sidebarCaret.classList.contains("hidden"), true);
      assert.equal(mobileCaret.classList.contains("hidden"), true);
      assert.equal(sidebarSelect.disabled, true);
      assert.equal(mobileSelect.disabled, true);

      // Adding a second open project re-enables switching and shows both chevrons
      eventHandler?.({
        event: "projects.changed",
        projects: [
          { project: "p1", name: "Pump Mount", counts: { parts: 3 }, standing: { checks: 1, fail: 0 } },
          { project: "p2", name: "Test Jig", counts: { parts: 1 }, standing: { checks: 0, fail: 0 } },
        ],
      });
      assert.equal(sidebarWrap.classList.contains("is-static"), false);
      assert.equal(mobilePicker.classList.contains("is-static"), false);
      assert.equal(sidebarCaret.classList.contains("hidden"), false);
      assert.equal(mobileCaret.classList.contains("hidden"), false);
      assert.equal(sidebarSelect.disabled, false);
      assert.equal(mobileSelect.disabled, false);

      // 2. Selecting a part shows ZERO agent / Copy Pick / Revision Requests UI relics
      const bracketCard = walk(root, (n) => n.classList?.contains("bc-part-card") && n.textContent.includes("Pump Bracket"))[0];
      bracketCard.click();
      await new Promise((r) => setTimeout(r, 10));
      assert.equal(walk(root, (n) => n.dataset?.action === "open-revisions").length, 0);
      assert.ok(!root.textContent.includes("Revision Requests"));
      assert.ok(!root.textContent.includes("Copy Pick"));
      assert.ok(!root.textContent.toLowerCase().includes("ask your agent"));

      // 3. Closing ALL CAD projects STILL exposes direct Engineering | Operations | Books switching & tenant picker!
      currentProjects = [];
      eventHandler?.({ event: "projects.changed", projects: [] });
      await new Promise((r) => setTimeout(r, 15));

      const areaSwitchBtns = walk(root, (n) => Boolean(n.dataset?.areaSwitch));
      assert.deepEqual(
        areaSwitchBtns.map((b) => b.dataset.areaSwitch),
        ["engineering", "operations", "books"],
      );

      // Empty Engineering screen exposes direct Open Operations & Open Books buttons with zero CAD projects open
      const emptyBooksBtn = walk(root, (n) => n.dataset?.emptyArea === "books")[0];
      const emptyOpsBtn = walk(root, (n) => n.dataset?.emptyArea === "operations")[0];
      assert.ok(emptyOpsBtn, "Open Operations button is directly available with zero CAD projects");
      assert.ok(emptyBooksBtn, "Open Books button is directly available with zero CAD projects");

      // Switch tenant to Consulting LLC and open Books directly without any open CAD project
      const tenantSelect = walk(root, (n) => n.dataset?.role === "empty-tenant-select")[0];
      assert.ok(tenantSelect, "Tenant switcher appears when host advertises multiple tenants");
      tenantSelect.value = "consulting";
      tenantSelect.dispatch("change");

      emptyBooksBtn.click();
      assert.equal(iframes.length, 1);
      assert.equal(iframes[0].payload.area, "books");
      assert.equal(iframes[0].payload.tenant, "consulting");
      assert.equal(iframes[0].srcdoc, "<!doctype html><title>Unified</title>");
      await iframes[0].port.postMessage({ back: true });
      assert.equal(iframes[0].port.closed, true);

      // Direct Operations switch from sidebar pill also works with zero CAD projects
      const opsPill = walk(root, (n) => n.dataset?.areaSwitch === "operations")[0];
      opsPill.click();
      assert.equal(iframes.length, 2);
      assert.equal(iframes[1].payload.area, "operations");
      await iframes[1].port.postMessage({ back: true });
    } finally {
      unmount?.();
      MockNode.prototype.appendChild = origAppendChild;
      globalThis.document = prevDoc;
      globalThis.window = prevWin;
      globalThis.Node = prevNode;
      globalThis.requestAnimationFrame = prevRaf;
      if (prevHtml === undefined) delete globalThis.PAIRED_WORKSPACE_HTML;
      else globalThis.PAIRED_WORKSPACE_HTML = prevHtml;
      if (prevWebAppHtml === undefined) delete globalThis.PAIRED_WEB_APP_HTML;
      else globalThis.PAIRED_WEB_APP_HTML = prevWebAppHtml;
      if (prevChannel === undefined) delete globalThis.MessageChannel;
      else globalThis.MessageChannel = prevChannel;
    }
  });
});

describe("Production bundle artifacts (dist/) & CSS coherence", () => {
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
    assert.match(jsText, /export\s*\{[^}]*\bcreateE2eeFetch\b[^}]*\}/, "dist/remote.js exports createE2eeFetch()");
    assert.ok(jsText.includes('title="Frame everything (F)">Frame</button>'), "dist/remote.js embeds viewer Frame button");
    assert.ok(!jsText.includes('title="Frame everything (F)">Fit</button>'), "dist/remote.js no longer embeds stale viewer Fit button");
    assert.ok(!jsText.includes("Revision Requests"), "dist/remote.js contains zero Revision Requests UI relics");
    assert.ok(!jsText.includes("Copy Pick"), "dist/remote.js contains zero Copy Pick UI relics");
    assert.ok(!jsText.toLowerCase().includes("ask your agent"), "dist/remote.js contains zero Ask your agent UI relics");
    assert.equal(typeof boot.webApp?.bundled, "boolean", "boot.json declares unified webApp bundling state");
  });

  it("defines balanced CSS with light/dark color-scheme, touch targets, tablet & phone rules, and reduced motion", () => {
    const css = fs.readFileSync(path.join(srcDir, "styles.css"), "utf8");
    const opens = (css.match(/\{/g) || []).length;
    const closes = (css.match(/\}/g) || []).length;
    assert.equal(opens, closes, "styles.css braces must be balanced");
    assert.match(css, /color-scheme:\s*light/);
    assert.match(css, /color-scheme:\s*dark/);
    assert.match(css, /prefers-reduced-motion:\s*reduce/);
    assert.match(css, /pointer:\s*coarse/);
    assert.match(css, /\.bc-selection-bar/);
    assert.match(css, /\.bc-area-header/);
    assert.match(css, /\.bc-project-select-wrap\.is-static/);
    assert.match(css, /\.bc-mobile-project-picker\.is-static/);
  });
});
