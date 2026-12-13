import test from "node:test";
import assert from "node:assert/strict";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { booksLocation, destination, PROJECT_SECTIONS, projectHash, projectLocation, workArea } from "./lib/navigation.js";
import { buildPaletteCatalog, createCommandPalette, searchPaletteItems } from "./lib/palette.js";
import { fitPair, gapReading, layerDrawing, renderEngineering, selectPart } from "./views/engineering.js";

const __dirname = path.dirname(fileURLToPath(import.meta.url));

test("Area decisions precede the view and cannot select a company", () => {
  const routes = { overview: {}, ledger: {}, books: {}, engineering: {} };
  assert.equal(workArea(destination("#ledger", routes).route), "operations");
  assert.equal(workArea(destination("#engineering/guides", routes).route), "engineering");
  assert.deepEqual(destination("#books/banking?vault=private", routes), { route: "books", section: "banking" });
  assert.equal(destination("#__proto__", routes).route, "overview");
  assert.equal(destination("#constructor", routes).route, "overview");
  assert.equal(booksLocation({ slug: "a", id: "banking" }, { slug: "b", id: "review" }).push, false);
  assert.equal(booksLocation({ slug: "a", id: "banking" }, { slug: "a", id: "review" }).push, true);
});

test("Mode, camera target names, layer and part survive an area round trip", () => {
  const view = { section: "parts", part: "PM-0004 + Test/#", mode: "fit", a: "P+1", b: "brace & cover", layer: 8 };
  assert.deepEqual(projectLocation(projectHash(view)), view);
  assert.equal(projectLocation("#engineering/x?mode=constructor&layer=-99").layer, 1);
  assert.equal(projectLocation("#engineering/x?mode=constructor").mode, "3d");
});

test("Select a catalog root with geometry, never silently substitute a missing requested part", () => {
  const p = { id: "main", model_url: "model" };
  const data = { parts: [{ id: "fastener" }, p], roots: ["main"] };
  assert.equal(selectPart(data, ""), p);
  assert.equal(selectPart(data, "removed"), undefined);
});

test("A project fit wins if the requested pair is missing or repeated", () => {
  const part = { solids: ["pump"], scene_solids: ["base", "pump", "cover"], fits: [{a:"pump", b:"cover"}] };
  assert.deepEqual(fitPair(part, {a:"pump", b:"pump"}), ["pump","cover"]);
  assert.deepEqual(fitPair(part, {a:"base", b:"pump"}), ["base","pump"]);
  assert.deepEqual(fitPair({...part, fits:[]}, {}), ["pump","base"]);
});

test("Surface-only distance is distinct from known clearance, contact and overlap", () => {
  assert.equal(gapReading({gap_mm:1.5})[1], "1.50 mm");
  assert.equal(gapReading({gap_mm:0,intersection_volume_mm3:0})[0], "Contact");
  assert.equal(gapReading({gap_mm:0,intersection_volume_mm3:2})[0], "Intersection");
  assert.equal(gapReading({gap_mm:null,surface_only:true,surface_distance_mm:0})[0], "Surface distance");
});

test("Toolpath bounds grow to include each actual extrusion and never shrink mid-print", () => {
  const { bounds, image } = layerDrawing([[10,5,1,2],[-4,2,1,9]]);
  assert.deepEqual(bounds, [-4,2,10,9]);
  assert.deepEqual(layerDrawing([[1,3,2,5]], bounds).bounds, bounds);
  assert.match(image, /M10 5L1 2/);
  assert.throws(() => layerDrawing([[0,0,NaN,0]]));
});

test("Search in Engineering puts part tools first and excludes demo roles, company filters and ERP material requests", () => {
  const items = buildPaletteCatalog({ area:"engineering", companies:["US01"], parts:[{id:"special"}] });
  assert.equal(searchPaletteItems(items)[0].targetArea, "engineering");
  assert.ok(!items.some(item => ["persona","entity","part360"].includes(item.kind)));
  assert.equal(searchPaletteItems(items,"fit")[0].route, "engineering/parts?mode=fit");
  assert.ok(items.filter(item => item.targetArea === "operations").every(i => i.leavesArea));
});

test("Fit mode places .eng-gap above Measure fit, uses Declared fit, preserves iOS selectors, and exposes Revision requests symmetrically across 3D/Print/Fit", async () => {
  const savedLocation = Object.getOwnPropertyDescriptor(globalThis, "location");
  const savedFetch = globalThis.fetch;
  const savedCustomElements = Object.getOwnPropertyDescriptor(globalThis, "customElements");
  const listeners = new Map();
  let fitPanelHtml = "";
  let modelPanelHtml = "";
  let printPanelHtml = "";
  let hostHtml = "";
  let railHtml = "";

  const makeEl = (id) => {
    const el = {
      id,
      _html: "",
      textContent: "",
      hidden: false,
      value: "",
      disabled: false,
      dataset: {},
      attributes: new Map(),
      get innerHTML() { return this._html; },
      set innerHTML(v) {
        this._html = String(v);
        if (id === ".eng-panel") {
          if (this._html.includes("Measure fit")) fitPanelHtml = this._html;
          if (this._html.includes("View materials")) modelPanelHtml = this._html;
          if (this._html.includes("Sliced print")) printPanelHtml = this._html;
        }
        if (id === ".eng-host") hostHtml = this._html;
      },
      setAttribute(k, v) { this.attributes.set(k, String(v)); },
      getAttribute(k) { return this.attributes.get(k) ?? null; },
      addEventListener(ev, fn) {
        const key = `${id}:${ev}`;
        if (!listeners.has(key)) listeners.set(key, []);
        listeners.get(key).push(fn);
      },
      querySelector(sel) {
        if (!nodes.has(sel)) nodes.set(sel, makeEl(sel));
        return nodes.get(sel);
      },
      querySelectorAll(sel) {
        if (sel === "[data-view]") {
          return ["3d", "print", "fit"].map(mode => {
            const k = `[data-view="${mode}"]`;
            if (!nodes.has(k)) {
              const btn = makeEl(k);
              btn.dataset.view = mode;
              nodes.set(k, btn);
            }
            return nodes.get(k);
          });
        }
        return [];
      },
    };
    return el;
  };
  const nodes = new Map();
  const stage = makeEl("stage");
  const rail = {
    get innerHTML() { return railHtml; },
    set innerHTML(v) { railHtml = String(v); },
    querySelector() { return { textContent: "" }; },
    querySelectorAll() { return []; },
  };
  let hash = "#engineering/parts?part=PM-0001&mode=fit";
  Object.defineProperty(globalThis, "location", {
    configurable: true,
    value: {
      get hash() { return hash; },
      set hash(v) { hash = v; },
    },
  });
  Object.defineProperty(globalThis, "customElements", {
    configurable: true,
    value: { get: () => undefined },
  });
  globalThis.fetch = async () => ({ ok: true, arrayBuffer: async () => new ArrayBuffer(8) });

  const openedDrawers = [];
  const revHost = makeEl(".eng-revisions-host");
  const drawerBody = {
    querySelector(sel) { return sel === ".eng-revisions-host" ? revHost : null; },
  };
  const revisionCalls = [];
  const api = {
    buildUrl: (p) => p,
    headers: (h = {}) => h,
    async get(endpoint, query) {
      if (endpoint === "/api/engineering") {
        return {
          project: "Pump Mount",
          roots: ["PM-0001"],
          parts: [
            {
              id: "PM-0001",
              name: "Pump mount assembly",
              kind: "assembly",
              description: "Test assembly",
              model_url: "/api/engineering/model?part=PM-0001",
              print: true,
              solids: ["pump", "bracket"],
              scene_solids: ["pump", "bracket"],
              fits: [{ name: "Pump to bracket", a: "pump", b: "bracket" }],
              bom: [{ part: "PM-0003", quantity: 1, unit: "each", solids: ["bracket"] }],
            },
            {
              id: "PM-0003",
              name: "Pump bracket",
              kind: "printed",
              model_url: "/api/engineering/model?part=PM-0003",
              print: true,
              solids: ["bracket"],
              scene_solids: ["pump", "bracket"],
              fits: [{ name: "Pump to bracket", a: "pump", b: "bracket" }],
              bom: [],
            },
          ],
        };
      }
      if (endpoint === "/api/engineering/fit") {
        return { gap_mm: 0.2, surface_distance_mm: 0.2, intersection_volume_mm3: 0, point_a: [0, 0, 0], point_b: [0.2, 0, 0] };
      }
      if (endpoint === "/api/engineering/print") {
        return { layer: 1, layers: 20, z_mm: 0.28, seconds: 12.5, segments: [[0, 0, 10, 0]] };
      }
      if (endpoint === "/api/engineering/revisions") {
        revisionCalls.push(query);
        return { project: "Pump Mount", applies_changes: false, requests: [] };
      }
      return {};
    },
  };

  try {
    // Seed select values for fit measurement
    nodes.set('[data-body="a"]', Object.assign(makeEl('[data-body="a"]'), { value: "pump" }));
    nodes.set('[data-body="b"]', Object.assign(makeEl('[data-body="b"]'), { value: "bracket" }));
    nodes.set(".eng-preset", makeEl(".eng-preset"));

    const cleanup = await renderEngineering(stage, {
      api,
      theme: "light",
      engineeringRail: rail,
      setProject() {},
      openDrawer(opts) {
        openedDrawers.push(opts);
        return drawerBody;
      },
    }, () => false);

    await new Promise(r => setTimeout(r, 15));

    // Still strictly 5 Engineering destinations (no 6th destination)
    assert.deepEqual(PROJECT_SECTIONS, ["parts", "materials", "checks", "changes", "guides"]);
    assert.equal((railHtml.match(/data-section="/g) || []).length, 5);

    // iOS WebChromeInjection selectors preserved
    assert.match(stage.innerHTML, /class="view-header eng-header"/);
    for (const marker of ['class="eng-info"', 'class="eng-inspect"', 'class="eng-viewport"', 'class="eng-model"', 'class="eng-panel"', "<bomcad-viewer"]) {
      assert.ok(hostHtml.includes(marker), `Missing required engineering selector/element ${marker}`);
    }

    // WEB-P1-1: Preset dropdown labeled Declared fit; viewer button labeled Frame
    assert.match(fitPanelHtml, /<label>Declared fit<select class="eng-preset">/);
    assert.doesNotMatch(fitPanelHtml, /<label>Fit<select class="eng-preset">/);
    const viewerSrc = fs.readFileSync(path.resolve(__dirname, "../viewer/bomcad-viewer.js"), "utf8");
    assert.match(viewerSrc, /<button data-act="fit" title="Frame everything \(F\)">Frame<\/button>/);

    // WEB-P1-2: .eng-gap sits ABOVE Measure fit block and renders 0.20 mm clearance
    assert.ok(fitPanelHtml.indexOf("eng-gap") < fitPanelHtml.indexOf("Measure fit"), ".eng-gap must precede Measure fit");
    assert.match(nodes.get(".eng-gap").innerHTML, /Clearance/);
    assert.match(nodes.get(".eng-gap").innerHTML, /0\.20 mm/);

    // Revision requests entry point present in Fit, 3D, and Print modes symmetrically
    assert.match(fitPanelHtml, /data-revisions[^>]*>Revision requests</);

    const modeClick = listeners.get(".eng-modes:click")?.[0];
    assert.ok(modeClick, "Expected mode switcher click listener");
    modeClick({ target: { closest: () => ({ dataset: { view: "3d" } }) } });
    assert.match(modelPanelHtml, /data-revisions[^>]*>Revision requests</);

    modeClick({ target: { closest: () => ({ dataset: { view: "print" } }) } });
    await new Promise(r => setTimeout(r, 15));
    assert.match(printPanelHtml, /data-revisions[^>]*>Revision requests</);

    // Clicking Revision requests opens drawer for the selected part and invokes renderRevisions
    const hostClick = listeners.get(".eng-host:click")?.[0];
    assert.ok(hostClick, "Expected host click listener");
    hostClick({ target: { closest: (sel) => (sel === "[data-revisions]" ? {} : null) } });
    await new Promise(r => setTimeout(r, 25));
    assert.equal(openedDrawers.length, 1);
    assert.match(openedDrawers[0].title, /Revision requests · Pump mount assembly/);
    assert.equal(openedDrawers[0].rawText, "");
    assert.equal(revisionCalls.length, 1);
    assert.equal(revisionCalls[0]?.part, "PM-0001");

    cleanup?.();
  } finally {
    if (savedLocation) Object.defineProperty(globalThis, "location", savedLocation);
    else delete globalThis.location;
    if (savedCustomElements) Object.defineProperty(globalThis, "customElements", savedCustomElements);
    else delete globalThis.customElements;
    globalThis.fetch = savedFetch;
  }
});

test("Paired palette count reflects allowed commands rather than unfiltered catalog length", () => {
  const savedDoc = Object.getOwnPropertyDescriptor(globalThis, "document");
  const elements = new Map();
  const mk = (id) => ({
    id,
    hidden: true,
    value: "",
    innerHTML: "",
    textContent: "",
    placeholder: "",
    attributes: new Map(),
    addEventListener() {},
    setAttribute(k, v) { this.attributes.set(k, String(v)); },
    focus() {},
    select() {},
    querySelectorAll() { return []; },
  });
  for (const id of ["command-palette-backdrop", "command-palette", "palette-input", "palette-results", "palette-count", "palette-close"]) {
    elements.set(id, mk(id));
  }
  Object.defineProperty(globalThis, "document", {
    configurable: true,
    value: { getElementById: (id) => elements.get(id) || null },
  });
  try {
    const fullCatalog = buildPaletteCatalog({ area: "books" });
    const filteredExpected = fullCatalog.filter(
      item => item.kind !== "persona" && (!item.targetArea || item.targetArea === "engineering" || item.targetArea === "books"),
    ).length;
    assert.ok(filteredExpected < fullCatalog.length, "Books-only access must exclude Operations commands");

    const pal = createCommandPalette({
      getArea: () => "books",
      access: { books: "admin", operations: null },
    });
    pal.open("");
    assert.equal(elements.get("palette-count").textContent, `Books · 5 sections · ${filteredExpected} commands`);
  } finally {
    if (savedDoc) Object.defineProperty(globalThis, "document", savedDoc);
    else delete globalThis.document;
  }
});
