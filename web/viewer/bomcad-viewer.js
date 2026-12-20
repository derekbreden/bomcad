// <bomcad-viewer>: shows a bomcad scene and lets a person point at it.
//
//   <script type="module" src="viewer/bomcad-viewer.js"></script>
//   <bomcad-viewer src="part.mesh"></bomcad-viewer>
//
// The world is millimetres with +Z up; every coordinate the element reports is in that frame.
// See README.md for attributes, events and methods.

import * as THREE from "./vendor/three/three.module.js";
import { TrackballControls } from "./vendor/three/addons/TrackballControls.js";
import { RoomEnvironment } from "./vendor/three/addons/RoomEnvironment.js";
import { LineSegments2 } from "./vendor/three/addons/LineSegments2.js";
import { LineSegmentsGeometry } from "./vendor/three/addons/LineSegmentsGeometry.js";
import { LineMaterial } from "./vendor/three/addons/LineMaterial.js";
import { decodeSceneFile, sceneBounds, triangleCount } from "./scene-file.js";
import { sha256Hex } from "./digest.js";
import { classifyEdge, classifyFace, faceAtTriangle, facePick, vec } from "./fit.js";
import { regionIndex, regionAt, regionKind, faceWords, ranges } from "./regions.js";
import { solidEdges } from "./edges.js";
import { buildChunks, raycastSolid, nearestTriangle } from "./surface.js";
import { formatPicks, parsePicks, scoreFace, scoreEdge, fnum, MATCH_TOLERANCE } from "./pick-text.js";

const EDGE_PICK_PX = 8;
const HOVER = new THREE.Color(0x17c4b2);
const PICKED = new THREE.Color(0xffb224);
const DEFAULT_BODY = [0.52, 0.56, 0.6];
const XRAY_OPACITY = 0.1;
const ISO_AZ = -45, ISO_EL = 35.264;

const arr = (p) => [p.x, p.y, p.z];
const v3 = (a) => new THREE.Vector3(a[0], a[1], a[2]);

const STYLE = `
:host { display: block; position: relative; height: 420px; min-height: 120px; overflow: hidden;
  font: 13px/1.35 ui-sans-serif, system-ui, -apple-system, "Segoe UI", sans-serif;
  --cv-bg: #eff3f5; --cv-fg: #152429; --cv-muted: #42565b; --cv-panel: rgba(255,255,255,.92);
  --cv-line: rgba(21,52,58,.15); --cv-accent: #007670; --cv-active-ink: white; --cv-error: #b42318; color: var(--cv-fg); }
:host([data-theme="dark"]) { --cv-bg: #252b31; --cv-fg: #f2f7f7; --cv-muted: #c7d9da;
  --cv-panel: rgba(23,36,40,.94); --cv-line: rgba(209,239,235,.19); --cv-accent: #69dfcb;
  --cv-active-ink: #063b3a; --cv-error: #ff9e95; }
:host([transparent]) { --cv-bg: transparent; }
.stage { position: absolute; inset: 0; background: var(--cv-bg); }
canvas { display: block; width: 100%; height: 100%; touch-action: none; outline: none; }
.move-guide { position: absolute; inset: 0; width: 100%; height: 100%; pointer-events: none; color: var(--cv-accent); }
.move-guide[hidden] { display: none; }
.move-guide path { fill: none; stroke: currentColor; stroke-width: 2.5; stroke-linecap: round; stroke-linejoin: round; }
.move-guide circle { fill: var(--cv-bg); stroke: currentColor; stroke-width: 2; }
.move-guide text { fill: currentColor; font-size: 13px; font-weight: 700; paint-order: stroke;
  stroke: var(--cv-bg); stroke-width: 4; stroke-linejoin: round; }
.bar { position: absolute; top: 10px; right: 10px; display: flex; gap: 8px; }
:host(:not([measure])) [data-mode="measure"] { display: none; }
:host([measure]) button { padding-inline: 9px; }
.seg, .btn { display: flex; padding: 2px; background: var(--cv-panel); border: 1px solid var(--cv-line);
  border-radius: 18px; box-shadow: 0 2px 7px #15343a14;
  backdrop-filter: blur(8px); -webkit-backdrop-filter: blur(8px); overflow: hidden; }
button { all: unset; cursor: pointer; padding: 5px 12px; color: var(--cv-muted); font-weight: 550; border-radius: 16px; }
button:hover { color: var(--cv-fg); background: var(--cv-line); }
button:focus-visible, canvas:focus-visible { outline: 2px solid currentColor; outline-offset: -3px; }
button[aria-pressed="true"] { color: var(--cv-active-ink); background: var(--cv-accent); }
@media (pointer: coarse) { button { padding-block: 8px; } }
.info { position: absolute; left: 10px; bottom: 10px; padding: 3px 8px; border-radius: 6px; background: var(--cv-panel);
  border: 1px solid var(--cv-line); color: var(--cv-muted); font: 11px/1.4 ui-monospace, SFMono-Regular, Menlo, monospace;
  pointer-events: none; max-width: calc(100% - 20px); white-space: nowrap; overflow: hidden; text-overflow: ellipsis; }
.tip { position: absolute; padding: 4px 8px; border-radius: 7px; background: var(--cv-panel); border: 1px solid var(--cv-line);
  max-width: calc(100% - 38px); overflow: hidden; text-overflow: ellipsis; white-space: nowrap;
  pointer-events: none; transform: translate(12px, 12px); display: none; font-size: 12px; }
.toast { position: absolute; left: 50%; bottom: 12px; transform: translateX(-50%); padding: 5px 12px; border-radius: 8px;
  background: var(--cv-fg); color: var(--cv-bg); opacity: 0; transition: opacity .2s; pointer-events: none; }
:host([transparent]) .toast { color: #fff; background: #152429; }
.toast.show { opacity: .92; }
.status { position: absolute; inset: 0; display: flex; align-items: center; justify-content: center; padding: 24px;
  text-align: center; color: var(--cv-muted); pointer-events: none; }
.status.error { color: var(--cv-error); pointer-events: auto; }
.status:empty { display: none; }
:host([data-loading]) .bar, :host([data-failed]) .bar, :host([data-failed]) .info { display: none; }
`;

class BomcadViewer extends HTMLElement {
  static observedAttributes = ["src", "mode", "theme", "find", "view", "transparent"];

  constructor() {
    super();
    const root = this.attachShadow({ mode: "open" });
    root.innerHTML = `<style>${STYLE}</style>
      <div class="stage" part="stage"></div>
      <svg class="move-guide" aria-hidden="true" hidden><path></path><circle r="3.5"></circle><text dominant-baseline="central"></text></svg>
      <div class="bar" part="toolbar">
        <div class="seg" role="group" aria-label="Click mode">
          <button data-mode="select" title="Click a body to select it">Select</button>
          <button data-mode="measure" title="Measure an edge, diameter or gap">Measure</button>
          <button data-mode="pick" title="Click a face or edge to copy its geometry">Pick</button>
        </div>
        <div class="seg" role="group" aria-label="Zoom">
          <button data-act="zoom-in" aria-label="Zoom in" title="Zoom in (+)">+</button>
          <button data-act="zoom-out" aria-label="Zoom out" title="Zoom out (−)">−</button>
        </div>
        <div class="btn"><button data-act="fit" title="Frame everything (F)">Frame</button></div>
      </div>
      <div class="info" part="info"></div>
      <div class="tip"></div>
      <div class="toast" role="status"></div>
      <div class="status" part="status"></div>`;
    this.$ = (s) => root.querySelector(s);
    this.solids = [];
    this.loadTicket = 0;
    this.lastPick = null;
    this.selected = -1;
    this.state = { xray: new Set(), hidden: new Set(), lit: new Set() };
    this.layers = null;
    root.querySelectorAll("[data-mode]").forEach((b) => b.addEventListener("click", () => this.setAttribute("mode", b.dataset.mode)));
    this.$("[data-act=zoom-in]").addEventListener("click", () => this.#zoomStep(0.78));
    this.$("[data-act=zoom-out]").addEventListener("click", () => this.#zoomStep(1.28));
    this.$("[data-act=fit]").addEventListener("click", () => this.frame());
  }

  // --- lifecycle ---

  connectedCallback() {
    if (!this.renderer) this.#setupRenderer();
    this.#applyTheme();
    this.#syncMode();
    this.resizer.observe(this);
    this.visibility.observe(this);
    this.#loop();
    if (this.getAttribute("src") && !this.scene) this.#load(this.getAttribute("src"));
  }

  disconnectedCallback() {
    this.resizer?.disconnect();
    this.visibility?.disconnect();
    cancelAnimationFrame(this.frameId);
    this.frameId = 0;
  }

  attributeChangedCallback(name, before, after) {
    if (!this.renderer || before === after) return;
    if (name === "src" && after) this.#load(after);
    if (name === "mode") {
      this.#syncMode();
      if (this.scene && (after === "measure" || before === "measure")) this.#measure(null);
    }
    if (name === "theme" || name === "transparent") this.#applyTheme();
    if ((name === "find" || name === "view") && this.solids.length) this.#applyFindAndView();
  }

  get mode() {
    const mode = this.getAttribute("mode");
    return mode === "pick" || mode === "measure" ? mode : "select";
  }
  set mode(value) { this.setAttribute("mode", value); }
  get digest() { return this.scene?.digest ?? null; }
  get pick() { return this.lastPick; }

  #setupRenderer() {
    const renderer = new THREE.WebGLRenderer({ antialias: true, alpha: true, preserveDrawingBuffer: false });
    renderer.setPixelRatio(Math.min(devicePixelRatio || 1, 2));
    renderer.toneMapping = THREE.NeutralToneMapping;
    renderer.toneMappingExposure = 1.0;
    renderer.localClippingEnabled = false;
    this.renderer = renderer;
    this.canvas = renderer.domElement;
    this.canvas.tabIndex = 0;
    this.canvas.setAttribute("aria-label", "3D view");
    this.$(".stage").appendChild(this.canvas);

    const scene = new THREE.Scene();
    const pmrem = new THREE.PMREMGenerator(renderer);
    scene.environment = pmrem.fromScene(new RoomEnvironment(), 0.04).texture;
    scene.environmentIntensity = 0.75;
    pmrem.dispose();
    const key = new THREE.DirectionalLight(0xffffff, 1.4);
    key.position.set(1, -1.2, 2);
    scene.add(key);
    const fill = new THREE.DirectionalLight(0xffffff, 0.35);
    fill.position.set(-1.2, 0.8, 0.3);
    scene.add(fill);
    this.lights = [key, fill];
    this.world = scene;
    this.model = new THREE.Group();
    this.marks = new THREE.Group();
    this.hoverMarks = new THREE.Group();
    scene.add(this.model, this.marks, this.hoverMarks);

    const camera = new THREE.PerspectiveCamera(35, 1, 0.1, 10000);
    camera.up.set(0, 0, 1);
    camera.position.set(100, -100, 80);
    this.camera = camera;

    const controls = new TrackballControls(camera, this.canvas);
    controls.rotateSpeed = 2;
    controls.panSpeed = 2 * Math.tan(THREE.MathUtils.degToRad(camera.fov) / 2);
    controls.staticMoving = true;
    controls.noZoom = true;
    controls.addEventListener("change", () => this.#dirty());
    this.controls = controls;

    this.lineMaterials = new Set();
    this.resizer = new ResizeObserver(() => this.#resize());
    this.visibility = new IntersectionObserver(([entry]) => {
      this.onScreen = entry.isIntersecting;
      if (this.onScreen) this.#loop();
    });
    this.onScreen = true;
    this.#wireInput();
    matchMedia("(prefers-color-scheme: dark)").addEventListener?.("change", () => this.#applyTheme());
  }

  #resize() {
    const w = Math.max(1, this.clientWidth), h = Math.max(1, this.clientHeight);
    this.renderer.setSize(w, h, false);
    this.camera.aspect = w / h;
    this.camera.updateProjectionMatrix();
    this.controls.handleResize();
    const size = this.renderer.getDrawingBufferSize(new THREE.Vector2());
    for (const m of this.lineMaterials) m.resolution.copy(size);
    this.#dirty();
  }

  #loop() {
    if (this.frameId || !this.isConnected) return;
    const tick = () => {
      this.frameId = 0;
      if (!this.isConnected || !this.onScreen) return;
      this.controls.update();
      if (this.needsRender) {
        this.needsRender = false;
        this.#fitDepth();
        this.renderer.render(this.world, this.camera);
        if (this.moveDirection) this.#paintMoveGuide();
      }
      this.frameId = requestAnimationFrame(tick);
    };
    this.frameId = requestAnimationFrame(tick);
  }

  #dirty() { this.needsRender = true; }

  #applyTheme() {
    const asked = this.getAttribute("theme") || "auto";
    const dark = asked === "dark" || (asked === "auto" && matchMedia("(prefers-color-scheme: dark)").matches);
    this.dataset.theme = dark ? "dark" : "light";
    if (this.renderer) {
      if (this.hasAttribute("transparent")) this.renderer.setClearColor(0x000000, 0);
      else this.renderer.setClearColor(dark ? 0x252b31 : 0xeff3f5, 1);
    }
    this.#dirty();
  }

  #syncMode() {
    this.shadowRoot.querySelectorAll("[data-mode]").forEach((b) => b.setAttribute("aria-pressed", String(b.dataset.mode === this.mode)));
    this.#clearHover();
    if (this.canvas) this.canvas.style.cursor = this.mode === "select" ? "" : "crosshair";
  }

  // --- loading ---

  async #load(src) {
    const ticket = ++this.loadTicket;
    this.#reset();
    this.dataset.loading = "";
    delete this.dataset.failed;
    this.#status("Loading…");
    try {
      const response = await fetch(src);
      if (!response.ok) throw new Error(`could not fetch ${src}: HTTP ${response.status}`);
      const bytes = await this.#readAll(response, ticket);
      if (ticket !== this.loadTicket) return;
      await this.#decodeBytes(bytes, src, ticket);
    } catch (error) {
      if (ticket !== this.loadTicket) return;
      this.#failLoad(src, error);
    }
  }

  async loadBytes(input, options = {}) {
    if (!this.renderer && this.isConnected) this.#setupRenderer();
    const label = options.file || options.name || "model";
    if (options.file) this.setAttribute("file", options.file);
    else if (options.name) this.setAttribute("file", options.name);
    const ticket = ++this.loadTicket;
    const keepView = options.keepView && label === this.viewSource;
    this.#reset();
    this.dataset.loading = "";
    delete this.dataset.failed;
    this.#status("Reading…");
    try {
      const bytes = input instanceof Uint8Array ? input : new Uint8Array(input);
      await this.#decodeBytes(bytes, label, ticket, options.inputUnit, keepView);
      return this.scene;
    } catch (error) {
      if (ticket !== this.loadTicket) return null;
      this.#failLoad(label, error);
      throw error;
    }
  }

  async #decodeBytes(bytes, label, ticket, inputUnit, keepView) {
    this.#status("Reading…");
    const [digest, decoded] = await Promise.all([
      sha256Hex(bytes),
      Promise.resolve().then(() => decodeSceneFile(bytes, { name: label, inputUnit })),
    ]);
    if (ticket !== this.loadTicket) return;
    this.#build(decoded, digest, label, keepView);
    delete this.dataset.loading;
    this.#status("");
    const b = this.scene.bounds;
    this.dispatchEvent(new CustomEvent("load", { detail: {
      digest, solids: this.solids.map((s) => s.name), triangles: this.scene.triangles,
      bounds: { min: b.min.slice(), max: b.max.slice() }, format: decoded.format,
    } }));
    if (!keepView) this.#applyFindAndView();
    this.#computeEdges(ticket);
  }

  #failLoad(src, error) {
    this.#reset();
    delete this.dataset.loading;
    this.dataset.failed = "";
    const message = `${fileName(src)}: ${error.message || error}`;
    this.#status(message, true);
    this.dispatchEvent(new CustomEvent("error", { detail: { message, src } }));
  }

  async #readAll(response, ticket) {
    const total = Number(response.headers.get("content-length")) || 0;
    if (!response.body?.getReader) return new Uint8Array(await response.arrayBuffer());
    const reader = response.body.getReader();
    const chunks = [];
    let received = 0;
    for (;;) {
      const { done, value } = await reader.read();
      if (done) break;
      if (ticket !== this.loadTicket) { reader.cancel(); return new Uint8Array(0); }
      chunks.push(value);
      received += value.length;
      if (total > 2e6) this.#status(`Loading ${(received / 1e6).toFixed(1)} of ${(total / 1e6).toFixed(1)} MB`);
    }
    if (total && received !== total && !response.headers.get("content-encoding")) {
      throw new Error(`the download stopped at ${received} of ${total} bytes`);
    }
    const out = new Uint8Array(received);
    let at = 0;
    for (const c of chunks) { out.set(c, at); at += c.length; }
    return out;
  }

  #reset() {
    this.edgeWorker?.terminate();
    this.edgeWorker = null;
    for (const s of this.solids) {
      s.mesh.geometry.dispose();
      s.mesh.material.dispose();
      s.lines?.geometry.dispose();
      s.lines?.material.dispose();
    }
    this.model.clear();
    this.#clearGroup(this.marks);
    this.#clearGroup(this.hoverMarks);
    this.solids = [];
    this.scene = null;
    this.selected = -1;
    this.lastPick = null;
    this.state = { xray: new Set(), hidden: new Set(), lit: new Set() };
    this.layers = null;
    this.$(".info").textContent = "";
    this.$(".move-guide").setAttribute("hidden", "");
    this.#dirty();
  }

  #build(decoded, digest, src, keepView) {
    const bounds = sceneBounds(decoded.solids);
    this.scene = { digest, format: decoded.format, meta: decoded.meta, triangles: triangleCount(decoded.solids), bounds, src };
    decoded.solids.forEach((data, index) => {
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute("position", new THREE.BufferAttribute(data.positions, 3));
      if (data.normals) geometry.setAttribute("normal", new THREE.BufferAttribute(data.normals, 3));
      geometry.setIndex(new THREE.BufferAttribute(data.indices, 1));
      if (!data.normals) geometry.computeVertexNormals();
      geometry.computeBoundingBox();
      geometry.computeBoundingSphere();
      if (data.colors) geometry.setAttribute("color", new THREE.BufferAttribute(data.colors, 3));
      const rgb = data.color || (data.colors ? [1, 1, 1] : DEFAULT_BODY);
      const color = new THREE.Color().setRGB(rgb[0], rgb[1], rgb[2], THREE.LinearSRGBColorSpace);
      const material = new THREE.MeshStandardMaterial({
        color, roughness: 0.55, metalness: 0, side: THREE.DoubleSide, vertexColors: Boolean(data.colors),
        polygonOffset: true, polygonOffsetFactor: 1, polygonOffsetUnits: 1,
      });
      const mesh = new THREE.Mesh(geometry, material);
      mesh.userData.index = index;
      this.model.add(mesh);
      const luminance = 0.2126 * rgb[0] + 0.7152 * rgb[1] + 0.0722 * rgb[2];
      this.solids.push({
        index, name: data.name, data, mesh, color, box: geometry.boundingBox.clone(),
        edgeColor: new THREE.Color(luminance < 0.06 ? 0x8b9ca1 : 0x152429),
        chunks: buildChunks(data.positions, data.indices),
        faceKinds: new Map(), edges: null, lines: null,
      });
    });
    this.$(".info").textContent = `sha256 ${digest.slice(0, 12)} · ${this.solids.length} solid${this.solids.length === 1 ? "" : "s"} · ${this.scene.triangles.toLocaleString("en-US")} triangles`;
    this.$(".info").title = `SHA-256 ${digest}`;
    this.viewSource = src;
    if (keepView) {
      this.radius = Math.max(this.#allBox().getSize(new THREE.Vector3()).length() / 2, 1e-3);
      this.#dirty();
    } else this.#view(ISO_AZ, ISO_EL, this.#allBox());
  }

  // Edge chains come from a worker when the page allows one, and from this thread otherwise.
  #computeEdges(ticket) {
    const queue = this.solids.slice();
    const accept = (solid, data) => {
      if (ticket !== this.loadTicket) return;
      solid.edges = data;
      if (!data.lines.length) return;
      const geometry = new THREE.BufferGeometry();
      geometry.setAttribute("position", new THREE.BufferAttribute(data.points, 3));
      geometry.setIndex(new THREE.BufferAttribute(data.lines, 1));
      const material = new THREE.LineBasicMaterial({ color: solid.edgeColor, transparent: true, opacity: 0.6, depthWrite: false });
      solid.lines = new THREE.LineSegments(geometry, material);
      solid.lines.renderOrder = 2;
      solid.mesh.add(solid.lines);
      this.#paint(solid);
    };
    const local = () => {
      const next = () => {
        if (ticket !== this.loadTicket || !queue.length) return;
        const s = queue.shift();
        accept(s, solidEdges(s.data.positions, s.data.indices, s.data.faces));
        setTimeout(next, 0);
      };
      next();
    };
    if (this.hasAttribute("no-worker")) {
      local();
      return;
    }
    let worker;
    try {
      worker = new Worker(new URL("./edges-worker.js", import.meta.url), { type: "module" });
    } catch {
      local();
      return;
    }
    this.edgeWorker = worker;
    const send = () => {
      const s = queue[0];
      if (!s) { worker.terminate(); if (this.edgeWorker === worker) this.edgeWorker = null; return; }
      worker.postMessage({ id: s.index, positions: s.data.positions.slice(), indices: s.data.indices.slice(), faces: s.data.faces.slice() });
    };
    worker.onmessage = ({ data }) => {
      const s = queue.shift();
      if (data.error) {
        this.#notice(`Edges of ${s.name} could not be computed: ${data.error}`);
      } else accept(s, data);
      send();
    };
    worker.onerror = (event) => {
      event.preventDefault?.();
      worker.terminate();
      if (this.edgeWorker === worker) this.edgeWorker = null;
      local();
    };
    send();
  }

  // --- how each solid is drawn ---

  #paint(s) {
    const { xray, hidden, lit } = this.state;
    const ghost = xray.has(s.index);
    const mat = s.mesh.material;
    s.mesh.visible = !hidden.has(s.index);
    const layer = this.layers?.get(s.name);
    if (layer?.color != null) mat.color.setHex(layer.color);
    else mat.color.copy(s.color);
    mat.transparent = ghost;
    mat.opacity = layer?.opacity ?? (ghost ? XRAY_OPACITY : 1);
    mat.depthWrite = !ghost;
    s.mesh.renderOrder = ghost ? 3 : 0;
    const emphasis = s.index === this.selected || lit.has(s.index);
    const hovered = s.index === this.hoverSolid && this.mode === "select" && !emphasis;
    mat.emissive.copy(emphasis ? PICKED : HOVER).multiplyScalar(emphasis ? 0.18 : hovered ? 0.12 : 0);
    mat.needsUpdate = true;
    if (s.lines) {
      if (ghost && layer?.color != null) s.lines.material.color.copy(mat.color);
      else s.lines.material.color.copy(emphasis ? PICKED : s.edgeColor);
      s.lines.material.opacity = ghost ? Math.min(0.85, mat.opacity * 1.6) : emphasis ? 0.9 : 0.6;
    }
    this.#dirty();
  }

  #paintAll() { for (const s of this.solids) this.#paint(s); }

  // --- camera ---

  #allBox() {
    const b = this.scene.bounds;
    return new THREE.Box3(v3(b.min), v3(b.max));
  }

  #boxOf(indices) {
    const box = new THREE.Box3();
    for (const i of indices) box.union(this.solids[i].box);
    return box;
  }

  // Looks at `box` from azimuth `az` (from +X toward +Y) and elevation `el`, in degrees.
  #view(az, el, box) {
    if (box.isEmpty()) return;
    const center = box.getCenter(new THREE.Vector3());
    const radius = Math.max(box.getSize(new THREE.Vector3()).length() / 2, 1e-3);
    const a = THREE.MathUtils.degToRad(az), e = THREE.MathUtils.degToRad(el);
    const dir = new THREE.Vector3(Math.cos(e) * Math.cos(a), Math.cos(e) * Math.sin(a), Math.sin(e));
    this.camera.up.set(0, 0, 1);
    if (Math.abs(dir.z) > 0.999) this.camera.up.set(-Math.cos(a), -Math.sin(a), 0);
    // The nearest distance at which every corner of the box falls inside the view, with a margin.
    const right = new THREE.Vector3().crossVectors(this.camera.up, dir).normalize();
    const up = new THREE.Vector3().crossVectors(dir, right);
    const tanV = Math.tan(THREE.MathUtils.degToRad(this.camera.fov) / 2), tanH = tanV * this.camera.aspect;
    let distance = radius * 0.1;
    for (let i = 0; i < 8; i++) {
      const rel = new THREE.Vector3(i & 1 ? box.max.x : box.min.x, i & 2 ? box.max.y : box.min.y, i & 4 ? box.max.z : box.min.z).sub(center);
      const along = rel.dot(dir);
      distance = Math.max(distance, along + Math.abs(rel.dot(right)) / (tanH * 0.88), along + Math.abs(rel.dot(up)) / (tanV * 0.88));
    }
    this.camera.position.copy(center).addScaledVector(dir, distance);
    this.camera.lookAt(center);
    this.controls.target.copy(center);
    this.radius = Math.max(radius, this.#allBox().getSize(new THREE.Vector3()).length() / 2);
    this.#dirty();
  }

  // The current view direction as azimuth and elevation in degrees.
  #viewAngles() {
    const d = this.camera.position.clone().sub(this.controls.target).normalize();
    return { az: THREE.MathUtils.radToDeg(Math.atan2(d.y, d.x)), el: THREE.MathUtils.radToDeg(Math.asin(THREE.MathUtils.clamp(d.z, -1, 1))) };
  }

  #fitDepth() {
    if (!this.scene) return;
    const box = this.#allBox();
    const center = box.getCenter(new THREE.Vector3());
    const radius = box.getSize(new THREE.Vector3()).length() / 2 || 1;
    const distance = this.camera.position.distanceTo(center);
    const near = Math.max(distance - radius * 1.5, distance * 0.002, 1e-3);
    const far = distance + radius * 2;
    if (near !== this.camera.near || far !== this.camera.far) {
      this.camera.near = near;
      this.camera.far = far;
      this.camera.updateProjectionMatrix();
    }
  }

  #paintMoveGuide() {
    const guide = this.$(".move-guide");
    const { name, axis } = this.moveDirection;
    const body = this.solids.find(solid => solid.name === name);
    if (!body || body.index !== this.selected || !body.mesh.visible) {
      guide.setAttribute("hidden", "");
      return;
    }
    const center = body.box.getCenter(new THREE.Vector3());
    const start = center.clone().project(this.camera);
    if ([start.x, start.y, start.z].some(value => !Number.isFinite(value) || Math.abs(value) >= 1)) {
      guide.setAttribute("hidden", "");
      return;
    }
    const ahead = center.clone().setComponent(axis, center.getComponent(axis) + this.camera.position.distanceTo(center) * 0.12)
      .project(this.camera);
    const width = this.clientWidth, height = this.clientHeight;
    const x = (start.x + 1) * width / 2, y = (1 - start.y) * height / 2;
    const dx = (ahead.x - start.x) * width / 2, dy = (start.y - ahead.y) * height / 2;
    const length = Math.hypot(dx, dy);
    const span = Math.min(50, width / 5, height / 3);
    const ux = length === 0 ? 0 : dx / length, uy = length === 0 ? 0 : dy / length;
    const endX = x + ux * span, endY = y + uy * span;
    const arrow = guide.querySelector("path"), origin = guide.querySelector("circle"), label = guide.querySelector("text");
    const toward = this.camera.position.getComponent(axis) > center.getComponent(axis);
    const axisName = "+" + "XYZ"[axis];
    origin.setAttribute("cx", x);
    origin.setAttribute("cy", y);
    if (length < 3) {
      arrow.setAttribute("d", "");
      label.textContent = axisName + (toward ? " toward you" : " away");
      label.setAttribute("x", Math.max(8, Math.min(width - 96, x + 10)));
      label.setAttribute("y", Math.min(height - 12, y + 13));
      label.setAttribute("text-anchor", "start");
    } else {
      arrow.setAttribute("d", `M ${x} ${y} L ${endX} ${endY}
        M ${endX - 8 * ux + 5 * uy} ${endY - 8 * uy - 5 * ux} L ${endX} ${endY}
        L ${endX - 8 * ux - 5 * uy} ${endY - 8 * uy + 5 * ux}`);
      label.textContent = axisName;
      label.setAttribute("x", Math.max(18, Math.min(width - 18, endX + ux * 13)));
      label.setAttribute("y", Math.max(12, Math.min(height - 12, endY + uy * 12)));
      label.setAttribute("text-anchor", "middle");
    }
    guide.removeAttribute("hidden");
  }

  // Scales the camera and its target about `point`, so the point under the cursor stays put.
  #zoomAt(point, factor) {
    const c = this.camera.position, t = this.controls.target;
    const minDistance = (this.radius || 1) * 1e-3;
    if (factor < 1 && c.distanceTo(point) * factor < minDistance) return;
    c.sub(point).multiplyScalar(factor).add(point);
    t.sub(point).multiplyScalar(factor).add(point);
    this.#dirty();
  }

  #zoomPoint(x, y) {
    const hit = this.#hitAt(x, y, { ghosts: true });
    if (hit) return hit.point;
    const ray = this.#ray(x, y);
    const normal = this.camera.getWorldDirection(new THREE.Vector3());
    const plane = new THREE.Plane().setFromNormalAndCoplanarPoint(normal, this.controls.target);
    return ray.intersectPlane(plane, new THREE.Vector3()) || this.controls.target.clone();
  }

  #zoomStep(factor) {
    if (!this.scene) return;
    this.#zoomAt(this.controls.target.clone(), factor);
  }

  #pageCanScroll() {
    let node = this.parentNode;
    while (node) {
      if (node instanceof ShadowRoot) { node = node.host; continue; }
      if (node instanceof Element && node !== document.documentElement && node !== document.body) {
        const overflowY = getComputedStyle(node).overflowY;
        if ((overflowY === "auto" || overflowY === "scroll") && node.scrollHeight > node.clientHeight + 2) return true;
      }
      node = node.parentNode;
    }
    const root = document.scrollingElement;
    return Boolean(root && root.scrollHeight > root.clientHeight + 2);
  }

  // --- input ---

  #wireInput() {
    const canvas = this.canvas;
    const touches = new Map();
    let pinch = 0;
    canvas.addEventListener("wheel", (e) => {
      if (!this.scene) return;
      if (!e.ctrlKey && !e.metaKey && this.#pageCanScroll()) return;
      e.preventDefault();
      const scale = e.deltaMode === 1 ? 33 : e.deltaMode === 2 ? 400 : 1;
      const factor = Math.exp(THREE.MathUtils.clamp(e.deltaY * scale, -200, 200) * 0.0015);
      this.#zoomAt(this.#zoomPoint(e.clientX, e.clientY), factor);
    }, { passive: false });
    canvas.addEventListener("pointerdown", (e) => {
      this.down = { x: e.clientX, y: e.clientY, time: performance.now(), moved: false };
      if (e.pointerType === "touch") {
        touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
        if (touches.size === 2) pinch = spread(touches);
        if (touches.size > 1 && this.down) this.down.moved = true;
      }
      this.#clearHover();
    });
    canvas.addEventListener("pointermove", (e) => {
      if (this.down && Math.hypot(e.clientX - this.down.x, e.clientY - this.down.y) > 5) this.down.moved = true;
      if (e.pointerType === "touch") {
        if (!touches.has(e.pointerId)) return;
        touches.set(e.pointerId, { x: e.clientX, y: e.clientY });
        if (touches.size === 2 && pinch) {
          const now = spread(touches);
          if (now > 0) {
            const [p, q] = [...touches.values()];
            this.#zoomAt(this.#zoomPoint((p.x + q.x) / 2, (p.y + q.y) / 2), pinch / now);
            pinch = now;
          }
        }
        return;
      }
      if (e.buttons) return;
      this.hoverAt = [e.clientX, e.clientY];
      if (!this.hoverFrame) {
        this.hoverFrame = requestAnimationFrame(() => {
          this.hoverFrame = 0;
          if (this.hoverAt) this.#hover(...this.hoverAt);
        });
      }
    });
    const end = (e) => {
      touches.delete(e.pointerId);
      if (touches.size < 2) pinch = 0;
      const down = this.down;
      this.down = null;
      if (e.type !== "pointerup" || !down || down.moved || performance.now() - down.time > 600 || touches.size) return;
      if (e.button !== 0 && e.pointerType === "mouse") return;
      this.#click(e.clientX, e.clientY);
    };
    canvas.addEventListener("pointerup", end);
    canvas.addEventListener("pointercancel", end);
    canvas.addEventListener("pointerleave", () => { this.hoverAt = null; this.#clearHover(); });
    canvas.addEventListener("keydown", (e) => {
      if (e.key === "f" || e.key === "F") this.frame();
      else if (e.key === "+" || e.key === "=") this.#zoomStep(0.78);
      else if (e.key === "-" || e.key === "_") this.#zoomStep(1.28);
      else if (e.key === "Escape") this.clear();
      else if (e.key === "p" || e.key === "P") this.mode = this.mode === "pick" ? "select" : "pick";
    });
  }

  #ray(x, y) {
    const rect = this.canvas.getBoundingClientRect();
    const ndc = new THREE.Vector2(((x - rect.left) / rect.width) * 2 - 1, -((y - rect.top) / rect.height) * 2 + 1);
    const caster = new THREE.Raycaster();
    caster.setFromCamera(ndc, this.camera);
    return caster.ray;
  }

  // The nearest surface under the screen point. Ghosted solids are passed through unless
  // `ghosts` is set and nothing solid lies under the point.
  #hitAt(x, y, { ghosts = false } = {}) {
    if (!this.scene) return null;
    const ray = this.#ray(x, y);
    const solid = this.#cast(ray.origin, ray.direction, (s) => !this.state.xray.has(s.index));
    if (solid || !ghosts) return solid;
    return this.#cast(ray.origin, ray.direction, (s) => this.state.xray.has(s.index));
  }

  #cast(origin, direction, accept, far = Infinity) {
    let best = null;
    const box = new THREE.Box3(), at = new THREE.Vector3();
    const ray = new THREE.Ray(origin, direction);
    for (const s of this.solids) {
      if (!s.mesh.visible || !accept(s)) continue;
      box.copy(s.box);
      const enter = box.containsPoint(origin) ? 0 : ray.intersectBox(box, at) ? at.distanceTo(origin) : Infinity;
      if (enter >= (best ? best.distance : far)) continue;
      const hit = raycastSolid(origin, direction, s.data.positions, s.data.indices, s.chunks, best ? best.distance : far);
      if (hit) best = { solid: s, triangle: hit.triangle, distance: hit.t, point: origin.clone().addScaledVector(direction, hit.t) };
    }
    return best;
  }

  #hover(x, y) {
    if (!this.scene || this.down) return;
    const rect = this.getBoundingClientRect();
    if (this.mode === "select") {
      const hit = this.#hitAt(x, y, { ghosts: true });
      const index = hit ? hit.solid.index : -1;
      if (index !== this.hoverSolid) {
        const before = this.solids[this.hoverSolid];
        this.hoverSolid = index;
        if (before) this.#paint(before);
        if (hit) this.#paint(hit.solid);
      }
      this.#tip(hit ? this.layers?.get(hit.solid.name)?.label ?? hit.solid.name : "", x - rect.left, y - rect.top);
      return;
    }
    const target = this.#pickTarget(x, y);
    this.#clearGroup(this.hoverMarks);
    if (target?.edge) {
      this.hoverMarks.add(this.#polyline(target.edge.points, HOVER, 3));
      this.#tip(`${target.solid.name} · ${edgeWords(target.edge)}`, x - rect.left, y - rect.top);
    } else if (target?.face >= 0) {
      this.hoverMarks.add(this.#faceOverlay(target.solid, target.face, HOVER, 0.35));
      this.#tip(`${target.solid.name} · face ${target.face} · ${this.#faceKind(target.solid, target.face).kind}`, x - rect.left, y - rect.top);
    } else if (target?.region) {
      this.hoverMarks.add(this.#rangesOverlay(target.solid, ranges(target.region.triangles), HOVER, 0.35));
      this.#tip(`${target.solid.name} · ${faceWords(target.region.kind, fnum)}`, x - rect.left, y - rect.top);
    } else if (target) {
      this.#tip(`${target.solid.name} · a click gives a point`, x - rect.left, y - rect.top);
    } else this.#tip("", 0, 0);
    this.#dirty();
  }

  #tip(text, x, y) {
    const tip = this.$(".tip");
    tip.textContent = text;
    tip.style.display = text ? "block" : "none";
    if (!text) return;
    const width = tip.offsetWidth;
    tip.style.left = `${Math.min(x, this.clientWidth - width - 16)}px`;
    tip.style.top = `${Math.min(y, this.clientHeight - 40)}px`;
  }

  #clearHover() {
    this.$(".tip").style.display = "none";
    if (this.hoverMarks?.children.length) { this.#clearGroup(this.hoverMarks); this.#dirty(); }
    const before = this.solids[this.hoverSolid];
    this.hoverSolid = -1;
    if (before) this.#paint(before);
  }

  #click(x, y) {
    if (!this.scene) return;
    this.canvas.focus({ preventScroll: true });
    if (this.mode === "select") {
      const hit = this.#hitAt(x, y, { ghosts: true });
      this.#select(hit ? hit.solid.index : -1);
      return;
    }
    const target = this.#pickTarget(x, y);
    if (this.mode === "measure") {
      this.#measure(target);
      return;
    }
    if (!target) {
      this.#clearGroup(this.marks);
      this.#dirty();
      return;
    }
    this.#emitPick(target);
  }

  #select(index, { emit = true } = {}) {
    this.selected = this.layers ? -1 : index;
    this.state.lit.clear();
    if (!this.layers) this.state.xray = new Set(index < 0 ? [] : this.solids.filter((s) => s.index !== index).map((s) => s.index));
    if (!this.layers) this.#clearGroup(this.marks);
    this.#paintAll();
    if (emit) {
      const s = this.solids[index];
      this.dispatchEvent(new CustomEvent("select", { detail: s ? { solid: s.name, index, triangles: s.data.indices.length / 3, bounds: { min: s.box.min.toArray(), max: s.box.max.toArray() } } : { solid: null } }));
    }
  }

  // --- picking faces and edges ---

  #measure(target) {
    this.#clearGroup(this.marks);
    this.#dirty();
    const send = (dimension, hint) => this.dispatchEvent(new CustomEvent("measure", { detail: { dimension, hint } }));
    if (this.mode !== "measure") return send();
    if (!target) return send(undefined, "Tap an edge, bore or inside face");
    const { solid, point, edge, face } = target;
    const value = (kind, mm, a, b) => send({ kind, mm, solid: solid.name, points: [arr(a), arr(b)] });
    if (edge?.kind === "straight") return value("edge", edge.length, edge.a, edge.b);
    if (edge?.kind === "arc") return value("radius", edge.radius, edge.center, edge.a);
    const shape = edge || (face >= 0 ? this.#faceKind(solid, face) : target.region?.kind);
    if (shape?.kind === "cylinder" || shape?.kind === "circle") {
      const center = shape.kind === "circle" ? v3(arr(shape.center)) : v3(arr(shape.axis));
      if (shape.kind === "cylinder") {
        const axis = v3(arr(shape.dir)).normalize();
        center.addScaledVector(axis, point.clone().sub(center).dot(axis));
      }
      const radius = shape.r ?? shape.radius;
      const radial = point.clone().sub(center).setLength(radius);
      return value("diameter", 2 * radius, center.clone().sub(radial), center.add(radial));
    }
    if (shape?.kind !== "plane") return send(undefined, "Try a straight edge or a flat inside face");
    // Start on the visible side of the face. Only the first surface along the normal can bound this gap.
    const normal = v3(arr(shape.n)).normalize();
    const facing = normal.dot(this.camera.position.clone().sub(point)) > 0;
    const hit = facing && this.#cast(point, normal, () => true);
    if (hit && hit.distance > 1e-6) {
      const index = faceAtTriangle(hit.solid.data.faces, hit.triangle);
      const opposite = index >= 0 && this.#faceKind(hit.solid, index);
      if (opposite?.kind === "plane" && normal.dot(v3(arr(opposite.n)).normalize()) < -1 + 1e-9) {
        return value("gap", hit.distance, point, hit.point);
      }
    }
    send(undefined, "No parallel face opposite. Try an edge.");
  }

  // What lies under the screen point in pick mode: the nearest edge chain within EDGE_PICK_PX
  // that no surface hides, else the CAD face under the cursor, else, on a solid that states no
  // faces, the face-like region under it (regions.js), as the app selects it.
  #pickTarget(x, y) {
    const hit = this.#hitAt(x, y);
    const edge = this.#edgeAt(x, y);
    if (edge && !this.#occluded(edge.point, edge.solid)) return edge;
    if (!hit) return null;
    const face = faceAtTriangle(hit.solid.data.faces, hit.triangle);
    const region = face < 0 && !hit.solid.data.faces.length ? this.#region(hit.solid, hit.triangle, hit.point) : null;
    return { solid: hit.solid, triangle: hit.triangle, face, region, point: hit.point };
  }

  // The region of triangle `t` on a solid that states no faces: {triangles, kind}.
  #region(s, t, point) {
    s.regionIndex ??= regionIndex(s.data.positions, s.data.indices);
    const triangles = regionAt(s.regionIndex, t);
    return { triangles, kind: regionKind(s.data.positions, s.data.indices, triangles, point) };
  }

  #edgeAt(x, y) {
    const rect = this.canvas.getBoundingClientRect();
    const px = x - rect.left, py = y - rect.top;
    const vp = new THREE.Matrix4().multiplyMatrices(this.camera.projectionMatrix, this.camera.matrixWorldInverse);
    const sx = rect.width / (2 * EDGE_PICK_PX), sy = rect.height / (2 * EDGE_PICK_PX);
    const crop = new THREE.Matrix4().set(sx, 0, 0, -sx * ((2 * px) / rect.width - 1), 0, sy, 0, -sy * (1 - (2 * py) / rect.height), 0, 0, 1, 0, 0, 0, 0, 1);
    const frustum = new THREE.Frustum().setFromProjectionMatrix(crop.multiply(vp));
    const e = vp.elements;
    const project = (pts, i) => {
      const X = pts[i * 3], Y = pts[i * 3 + 1], Z = pts[i * 3 + 2];
      const w = e[3] * X + e[7] * Y + e[11] * Z + e[15];
      if (w <= 1e-6) return null;
      return { x: ((e[0] * X + e[4] * Y + e[8] * Z + e[12]) / w * 0.5 + 0.5) * rect.width,
        y: (-(e[1] * X + e[5] * Y + e[9] * Z + e[13]) / w * 0.5 + 0.5) * rect.height,
        depth: (e[2] * X + e[6] * Y + e[10] * Z + e[14]) / w, w };
    };
    const box = new THREE.Box3();
    let best = null;
    for (const s of this.solids) {
      if (!s.edges || !s.mesh.visible || this.state.xray.has(s.index) || !frustum.intersectsBox(s.box)) continue;
      const { points, starts, boxes } = s.edges;
      for (let c = 0; c + 1 < starts.length; c++) {
        box.min.fromArray(boxes, c * 6); box.max.fromArray(boxes, c * 6 + 3);
        if (!frustum.intersectsBox(box)) continue;
        let prev = project(points, starts[c]);
        for (let p = starts[c] + 1; p < starts[c + 1]; p++) {
          const cur = project(points, p);
          if (prev && cur) {
            const dx = cur.x - prev.x, dy = cur.y - prev.y, l2 = dx * dx + dy * dy;
            const t = l2 ? THREE.MathUtils.clamp(((px - prev.x) * dx + (py - prev.y) * dy) / l2, 0, 1) : 0;
            const d = Math.hypot(px - prev.x - t * dx, py - prev.y - t * dy);
            const depth = prev.depth + (cur.depth - prev.depth) * t;
            if (d <= EDGE_PICK_PX && (!best || d < best.d - 1.5 || (Math.abs(d - best.d) <= 1.5 && depth < best.depth))) {
              best = { s, c, p, t: (t * prev.w) / ((1 - t) * cur.w + t * prev.w), d, depth };
            }
          }
          prev = cur;
        }
      }
    }
    if (!best) return null;
    const { s, c, p, t } = best;
    const pts = s.edges.points;
    const point = new THREE.Vector3().fromArray(pts, (p - 1) * 3).lerp(new THREE.Vector3().fromArray(pts, p * 3), t);
    return { solid: s, edge: this.#edgeRecord(s, c), chain: c, point };
  }

  #edgeRecord(s, c) {
    s.edgeRecords ??= new Map();
    if (!s.edgeRecords.has(c)) {
      const { points, starts, pairs } = s.edges;
      const list = [];
      for (let p = starts[c]; p < starts[c + 1]; p++) list.push(vec(points[p * 3], points[p * 3 + 1], points[p * 3 + 2]));
      const record = classifyEdge(list);
      record.faces = [pairs[c * 2], pairs[c * 2 + 1]];
      s.edgeRecords.set(c, record);
    }
    return s.edgeRecords.get(c);
  }

  // Something solid stands clearly in front of `point`.
  #occluded(point) {
    const origin = this.camera.position.clone();
    const distance = origin.distanceTo(point);
    const dir = point.clone().sub(origin).normalize();
    const hit = this.#cast(origin, dir, (s) => !this.state.xray.has(s.index), distance);
    return !!hit && hit.distance < distance - Math.max(0.05, distance * 0.002);
  }

  #faceKind(s, face) {
    if (!s.faceKinds.has(face)) {
      const f = s.data.faces;
      s.faceKinds.set(face, classifyFace(s.data.positions, s.data.normals, s.data.indices, f[face * 2], f[face * 2 + 1]));
    }
    return s.faceKinds.get(face);
  }

  #sources(s, face) {
    return face >= 0 && s.data.faceSources ? s.data.faceSources[face] : null;
  }

  #featuresAt(s, triangle) {
    return s.data.features.filter((f) => f.triangles.some(([a, b]) => a <= triangle && triangle <= b))
      .map((f) => ({ id: f.id, label: f.label ?? f.id, key: `${bodyName(s.name)}::${f.id}` }));
  }

  #fileLabel() {
    if (this.getAttribute("file")) return this.getAttribute("file");
    const src = String(this.scene.src).split(/[?#]/)[0];
    try {
      const url = new URL(src, document.baseURI);
      return url.origin === location.origin ? decodeURIComponent(url.pathname).replace(/^\/+/, "") : url.href;
    } catch { return src; }
  }

  #emitPick(target) {
    const s = target.solid;
    const picks = [{ kind: "solid", name: s.name }];
    let pick, sources = null, face = -1, triangle = target.triangle ?? -1;
    this.#clearGroup(this.marks);
    if (target.edge) {
      const edge = target.edge;
      pick = edgePick(edge);
      picks.push(pick);
      const [fa, fb] = edge.faces;
      [fa, fb].forEach((f, k) => {
        if (f < 0 || !s.data.faces.length) return;
        picks.push({ ...facePick(this.#faceKind(s, f)), label: k ? "faceB" : "faceA" });
        const records = this.#sources(s, f);
        if (records) picks.push({ kind: "sources", records });
      });
      sources = [fa, fb].filter((f) => f >= 0).flatMap((f) => this.#sources(s, f) || []);
      if (!s.data.faceSources) sources = null;
      face = [fa, fb];
      this.marks.add(this.#polyline(edge.points, PICKED, 4));
      const ends = edge.kind === "circle" || edge.kind === "arc" ? [edge.center] : [];
      if (edge.kind !== "circle") ends.push(edge.a, edge.b);
      this.marks.add(this.#dots(ends.map((p) => new THREE.Vector3(p.x, p.y, p.z)), 0xff7a1a));
    } else if (target.face >= 0) {
      face = target.face;
      pick = facePick(this.#faceKind(s, face));
      picks.push(pick);
      sources = this.#sources(s, face);
      if (sources) picks.push({ kind: "sources", records: sources });
      this.marks.add(this.#faceOverlay(s, face, PICKED, 0.45));
    } else if (target.region) {
      pick = facePick(target.region.kind);
      picks.push(pick);
      this.marks.add(this.#rangesOverlay(s, ranges(target.region.triangles), PICKED, 0.45));
    } else {
      pick = { kind: "click", point: arr(target.point) };
    }
    const point = arr(target.point);
    if (pick.kind !== "click") picks.push({ kind: "click", point });
    else picks.push(pick);
    this.marks.add(this.#dots([target.point], 0x22c55e));
    const request = { file: this.#fileLabel(), picks };
    const text = formatPicks(request);
    const features = triangle >= 0 ? this.#featuresAt(s, triangle) : [];
    this.lastPick = { text, pick, request, solid: s.name, face, sources, features, point, digest: this.scene.digest };
    this.#dirty();
    this.#copy(text);
    this.dispatchEvent(new CustomEvent("pick", { detail: { ...this.lastPick } }));
  }

  async #copy(text) {
    try {
      await navigator.clipboard.writeText(text);
      this.#notice("Pick copied");
    } catch {
      this.#notice("Pick ready (the page did not allow copying)");
    }
  }

  #notice(text) {
    const toast = this.$(".toast");
    toast.textContent = text;
    toast.classList.add("show");
    clearTimeout(this.toastTimer);
    this.toastTimer = setTimeout(() => toast.classList.remove("show"), 1800);
  }

  #status(text, error = false) {
    const el = this.$(".status");
    el.textContent = text;
    el.classList.toggle("error", error);
  }

  // --- overlays ---

  #clearGroup(group) {
    for (const child of [...group.children]) {
      group.remove(child);
      child.geometry?.dispose();
      if (child.material) {
        this.lineMaterials.delete(child.material);
        child.material.dispose();
      }
    }
  }

  #faceOverlay(s, face, color, opacity) {
    return this.#rangesOverlay(s, [[s.data.faces[face * 2], s.data.faces[face * 2 + 1]]], color, opacity);
  }

  #rangesOverlay(s, ranges, color, opacity) {
    const { positions, indices } = s.data;
    const count = ranges.reduce((n, [a, b]) => n + (b - a + 1), 0);
    const out = new Float32Array(count * 9);
    let k = 0;
    for (const [a, b] of ranges) {
      for (let i = a * 3; i < (b + 1) * 3; i++) {
        const v = indices[i] * 3;
        out[k++] = positions[v]; out[k++] = positions[v + 1]; out[k++] = positions[v + 2];
      }
    }
    const geometry = new THREE.BufferGeometry();
    geometry.setAttribute("position", new THREE.BufferAttribute(out, 3));
    const mesh = new THREE.Mesh(geometry, new THREE.MeshBasicMaterial({
      color, transparent: true, opacity, side: THREE.DoubleSide, depthWrite: false,
      polygonOffset: true, polygonOffsetFactor: -2, polygonOffsetUnits: -2,
    }));
    mesh.renderOrder = 5;
    return mesh;
  }

  #polyline(points, color, width) {
    const flat = [];
    for (let i = 1; i < points.length; i++) flat.push(points[i - 1].x, points[i - 1].y, points[i - 1].z, points[i].x, points[i].y, points[i].z);
    const geometry = new LineSegmentsGeometry().setPositions(flat);
    const material = new LineMaterial({ color, linewidth: width, depthTest: false, transparent: true });
    material.resolution.copy(this.renderer.getDrawingBufferSize(new THREE.Vector2()));
    material.linewidth = width * this.renderer.getPixelRatio();
    this.lineMaterials.add(material);
    const line = new LineSegments2(geometry, material);
    line.renderOrder = 10;
    line.frustumCulled = false;
    return line;
  }

  #dots(points, color) {
    const geometry = new THREE.BufferGeometry().setFromPoints(points);
    const dots = new THREE.Points(geometry, new THREE.PointsMaterial({ color, size: 9, sizeAttenuation: false, depthTest: false, transparent: true }));
    dots.renderOrder = 11;
    dots.frustumCulled = false;
    return dots;
  }

  // --- being pointed at ---

  #applyFindAndView() {
    if (!this.scene) return;
    const params = new URLSearchParams(location.search);
    const find = this.getAttribute("find") ?? params.get("find");
    const view = this.getAttribute("view") ?? params.get("view");
    let angles = null;
    if (view) {
      const [az, el] = view.split(",").map(Number);
      if (Number.isFinite(az) && Number.isFinite(el)) angles = { az, el };
      else this.#notice(`view="${view}" is not "azimuth,elevation" in degrees`);
    }
    if (find) this.find(find, angles ?? undefined);
    else if (angles) this.#view(angles.az, angles.el, this.#allBox());
  }

  // Lights and frames what `text` names: a body name, `body::feature`, or pick text. What
  // stands in front of it turns to x-ray. Returns what was found.
  find(text, angles) {
    if (!this.scene) return null;
    this.#clearFound();
    const query = String(text ?? "").trim();
    let found = null;
    const read = parsePicks(query);
    const geometric = read.picks.filter((p) => !["solid", "view", "sources"].includes(p.kind));
    const named = read.picks.filter((p) => p.kind === "solid").map((p) => p.name);
    const view = read.picks.find((p) => p.kind === "view");
    angles ??= view ? { az: view.az, el: view.el } : undefined;
    if (geometric.length) found = this.#findPicks(geometric, named);
    else if (named.length) found = this.#findBodies(named);
    else if (query.includes("::")) found = this.#findFeature(query);
    else if (query) found = this.#findBodies(query.split(",").map((q) => q.trim()).filter(Boolean));
    const detail = { query, found: !!found?.box && !found.box.isEmpty(), solids: found ? [...found.solids].map((i) => this.solids[i].name) : [], missing: found?.missing ?? [] };
    if (!detail.found) {
      this.#notice(`Nothing here matches "${query.length > 60 ? `${query.slice(0, 57)}…` : query}"`);
      if (angles) this.#view(angles.az, angles.el, this.#allBox());
    } else {
      const { az, el } = angles ?? (geometric.length ? this.#viewAngles() : { az: ISO_AZ, el: ISO_EL });
      this.#view(az, el, found.box.clone().expandByScalar(Math.max(1, found.box.getSize(new THREE.Vector3()).length() * 0.35)));
      this.#uncover(found);
      if (detail.missing.length) this.#notice(`Not found: ${detail.missing.join("; ")}`);
    }
    this.dispatchEvent(new CustomEvent("find", { detail }));
    this.#dirty();
    return detail;
  }

  #clearFound() {
    this.selected = -1;
    this.state.lit.clear();
    this.state.xray.clear();
    this.#clearGroup(this.marks);
    this.#paintAll();
  }

  #solidsNamed(query) {
    const key = normalizeName(query);
    if (!key) return [];
    const exact = this.solids.filter((s) => normalizeName(s.name) === key || normalizeName(bodyName(s.name)) === key);
    if (exact.length) return exact;
    if (key.length < 2) return [];
    return this.solids.filter((s) => normalizeName(s.name).includes(key));
  }

  #findBodies(names) {
    const solids = new Set(), missing = [];
    for (const name of names) {
      const hits = this.#solidsNamed(name);
      if (!hits.length) missing.push(name);
      for (const s of hits) solids.add(s.index);
    }
    if (!solids.size) return { box: new THREE.Box3(), solids, missing };
    for (const i of solids) this.state.lit.add(i);
    this.state.xray = new Set(this.solids.filter((s) => !solids.has(s.index)).map((s) => s.index));
    this.#paintAll();
    return { box: this.#boxOf(solids), solids, missing, bodies: true };
  }

  #findFeature(query) {
    const at = query.lastIndexOf("::");
    const body = query.slice(0, at).trim(), id = normalizeName(query.slice(at + 2));
    const solids = new Set(), box = new THREE.Box3(), targets = [];
    for (const s of this.#solidsNamed(body)) {
      for (const f of s.data.features) {
        if (normalizeName(f.id) !== id && normalizeName(f.label ?? "") !== id) continue;
        solids.add(s.index);
        const overlay = this.#rangesOverlay(s, f.triangles, PICKED, 0.55);
        overlay.geometry.computeBoundingBox();
        box.union(overlay.geometry.boundingBox);
        this.marks.add(overlay);
        targets.push(...samplePoints(overlay.geometry.boundingBox));
      }
    }
    return { box, solids, targets, missing: solids.size ? [] : [query] };
  }

  #findPicks(picks, names) {
    const pool = names.length ? names.flatMap((n) => this.#solidsNamed(n)) : this.solids;
    const solids = new Set(), box = new THREE.Box3(), targets = [], missing = [];
    const mark = (s, points) => {
      solids.add(s?.index ?? -1);
      for (const p of points) { box.expandByPoint(p); targets.push(p); }
    };
    const click = picks.find((p) => p.kind === "click");
    const clicked = click ? v3(click.point) : null;
    for (const pick of picks) {
      const line = pick.text ? `${pick.kind} "${pick.text}"` : pick.kind;
      if (pick.kind === "click") {
        const p = v3(pick.point);
        this.marks.add(this.#dots([p], 0x22c55e));
        mark(null, [p]);
      } else if (pick.kind === "box") {
        const b = new THREE.Box3(v3(pick.lo), v3(pick.hi));
        const helper = new THREE.Box3Helper(b, PICKED);
        helper.material.depthTest = false;
        helper.renderOrder = 10;
        this.marks.add(helper);
        mark(null, samplePoints(b));
      } else if (pick.kind === "face") {
        const p = v3(pick.point);
        let best = null;
        for (const s of pool) {
          if (!s.box.clone().expandByScalar(MATCH_TOLERANCE).containsPoint(p)) continue;
          const hit = nearestTriangle(p, s.data.positions, s.data.indices, s.chunks, best ? best.distance : MATCH_TOLERANCE);
          if (hit) best = { ...hit, s };
        }
        if (!best) { missing.push(line); continue; }
        const face = faceAtTriangle(best.s.data.faces, best.triangle);
        const triangles = face >= 0 ? null : best.s.data.faces.length ? [[best.triangle, best.triangle]] : ranges(this.#region(best.s, best.triangle, p).triangles);
        const overlay = face >= 0 ? this.#faceOverlay(best.s, face, PICKED, 0.5) : this.#rangesOverlay(best.s, triangles, PICKED, 0.6);
        this.marks.add(overlay);
        this.marks.add(this.#dots([p], 0x22c55e));
        mark(best.s, [p, ...overlayPoints(overlay)]);
      } else if (["plane", "cylinder", "curved"].includes(pick.kind)) {
        let best = null;
        for (const s of pool) {
          for (let f = 0; f < s.data.faces.length / 2; f++) {
            const score = scoreFace(pick, facePick(this.#faceKind(s, f)));
            if (score <= MATCH_TOLERANCE && (!best || score < best.score)) best = { s, f, score };
          }
        }
        if (!best) {
          // A solid that states no faces: the region at the point the pick was made, as the app
          // lights it.
          const at = clicked ?? (pick.thru ? v3(pick.thru) : pick.near ? v3(pick.near) : null);
          let near = null;
          for (const s of at ? pool : []) {
            if (s.data.faces.length || !s.box.clone().expandByScalar(1).containsPoint(at)) continue;
            const hit = nearestTriangle(at, s.data.positions, s.data.indices, s.chunks, near ? near.distance : 1);
            if (hit) near = { ...hit, s };
          }
          if (!near) { missing.push(line); continue; }
          const overlay = this.#rangesOverlay(near.s, ranges(this.#region(near.s, near.triangle, at).triangles), PICKED, 0.5);
          this.marks.add(overlay);
          mark(near.s, overlayPoints(overlay));
          continue;
        }
        const overlay = this.#faceOverlay(best.s, best.f, PICKED, 0.5);
        this.marks.add(overlay);
        mark(best.s, overlayPoints(overlay));
      } else {
        let best = null;
        for (const s of pool) {
          if (!s.edges) {
            const e = solidEdges(s.data.positions, s.data.indices, s.data.faces);
            s.edges = e;
          }
          for (let c = 0; c + 1 < s.edges.starts.length; c++) {
            const score = scoreEdge(pick, edgePick(this.#edgeRecord(s, c)));
            if (score <= MATCH_TOLERANCE && (!best || score < best.score)) best = { s, c, score };
          }
        }
        if (!best) { missing.push(line); continue; }
        const record = this.#edgeRecord(best.s, best.c);
        this.marks.add(this.#polyline(record.points, PICKED, 4));
        mark(best.s, record.points.map((p) => new THREE.Vector3(p.x, p.y, p.z)));
      }
    }
    solids.delete(-1);
    return { box, solids, targets, missing };
  }

  // Turns to x-ray every solid that stands between the camera and the found spot. A found
  // body keeps the rest as x-ray already.
  #uncover(found) {
    if (found.bodies) return;
    const targets = found.targets?.length ? found.targets : samplePoints(found.box);
    const origin = this.camera.position.clone();
    const step = Math.max(1, Math.floor(targets.length / 48));
    for (let i = 0; i < targets.length; i += step) {
      const p = targets[i];
      const dist = origin.distanceTo(p);
      const dir = p.clone().sub(origin).normalize();
      for (;;) {
        const hit = this.#cast(origin, dir, (s) => !this.state.xray.has(s.index), dist - Math.max(0.05, dist * 0.002));
        if (!hit) break;
        this.state.xray.add(hit.solid.index);
      }
    }
    this.#paintAll();
  }

  // --- public methods ---

  showMoveDirection(name, axis) {
    this.moveDirection = name && [0, 1, 2].includes(axis) ? { name, axis } : null;
    if (!this.moveDirection) this.$(".move-guide").setAttribute("hidden", "");
    this.#dirty();
  }

  // Frames the named bodies, or everything.
  frame(names) {
    if (!this.scene) return;
    const list = names === undefined || names === null ? [] : Array.isArray(names) ? names : [names];
    const indices = new Set(list.flatMap((n) => this.#solidsNamed(n)).map((s) => s.index));
    const { az, el } = this.#viewAngles();
    this.#view(az, el, indices.size ? this.#boxOf(indices) : list.length ? new THREE.Box3() : this.#allBox());
  }

  showMeasurement(points) {
    this.#clearGroup(this.marks);
    if (points?.length === 2) {
      const ends = points.map(p => v3(p));
      const ink = 0x142f42;
      if (ends[0].distanceTo(ends[1]) > 0) {
        this.marks.add(this.#polyline(ends, 0xffffff, 4), this.#polyline(ends, ink, 2));
      }
      this.marks.add(this.#dots(ends, ink));
    }
    this.#dirty();
  }

  // A layer switch preserves the shared camera, even when a revision moves the whole model.
  showLayers(layers, points) {
    this.layers = layers ? new Map(layers.map(layer => [layer.name, layer])) : null;
    this.showMeasurement(points);
    this.state.hidden.clear();
    this.state.xray.clear();
    this.selected = -1;
    this.#clearHover();
    for (const s of this.solids) {
      const layer = this.layers?.get(s.name);
      if (this.layers && !layer) this.state.hidden.add(s.index);
      if ((layer?.opacity ?? 1) < 1) this.state.xray.add(s.index);
    }
    this.#paintAll();
  }

  // Lights the named bodies, keeping the rest as they are.
  highlight(names) {
    for (const n of [].concat(names ?? [])) for (const s of this.#solidsNamed(n)) this.state.lit.add(s.index);
    this.#paintAll();
  }

  // Turns every solid except the named ones to x-ray.
  only(names) {
    const keep = new Set([].concat(names ?? []).flatMap((n) => this.#solidsNamed(n)).map((s) => s.index));
    if (!keep.size) return;
    for (const s of this.solids) {
      if (keep.has(s.index)) this.state.xray.delete(s.index);
      else this.state.xray.add(s.index);
    }
    this.#paintAll();
  }

  // Limits visible bodies while keeping the camera, selection and x-ray state.
  isolate(name) {
    const body = this.solids.find(s => s.name === name);
    if (name != null && !body) return;
    this.state.hidden = new Set(body ? this.solids.filter(s => s !== body).map(s => s.index) : []);
    this.#clearHover();
    this.#paintAll();
  }

  // Turns the named bodies to x-ray.
  xray(names) {
    for (const n of [].concat(names ?? [])) for (const s of this.#solidsNamed(n)) this.state.xray.add(s.index);
    this.#paintAll();
  }

  // Selects one body by name, as a click does; null clears.
  select(name) {
    const s = name == null ? null : this.#solidsNamed(name)[0];
    this.#select(s ? s.index : -1);
  }

  clear() {
    if (this.mode === "measure") this.#measure(null);
    this.#clearFound();
    this.#clearHover();
    this.lastPick = null;
    this.dispatchEvent(new CustomEvent("select", { detail: { solid: null } }));
  }

  // The current view as an image (PNG data URL).
  snapshot() {
    this.renderer.render(this.world, this.camera);
    return this.canvas.toDataURL("image/png");
  }
}

// --- typed picks from fitted records ---

function edgePick(edge) {
  switch (edge.kind) {
    case "straight": return { kind: "straight", a: arr(edge.a), b: arr(edge.b), length: edge.length, dir: arr(edge.dir) };
    case "arc": return { kind: "arc", a: arr(edge.a), b: arr(edge.b), length: edge.length, r: edge.radius, center: arr(edge.center), axis: arr(edge.axis) };
    case "circle": return { kind: "circle", d: edge.radius * 2, center: arr(edge.center), axis: arr(edge.axis), circumference: edge.length };
    default: return { kind: "curve", a: arr(edge.a), b: arr(edge.b), length: edge.length };
  }
}

function edgeWords(edge) {
  if (edge.kind === "circle") return `circle ⌀${(edge.radius * 2).toFixed(3)}`;
  if (edge.kind === "arc") return `arc r=${edge.radius.toFixed(3)}`;
  return `${edge.kind} edge · ${edge.length.toFixed(3)} mm`;
}

function samplePoints(box) {
  const c = box.getCenter(new THREE.Vector3());
  const out = [c];
  for (let i = 0; i < 8; i++) {
    out.push(new THREE.Vector3(i & 1 ? box.max.x : box.min.x, i & 2 ? box.max.y : box.min.y, i & 4 ? box.max.z : box.min.z).lerp(c, 0.1));
  }
  return out;
}

function overlayPoints(mesh) {
  const pos = mesh.geometry.attributes.position.array;
  const out = [];
  const step = Math.max(1, Math.floor(pos.length / 3 / 64));
  for (let i = 0; i < pos.length / 3; i += step) out.push(new THREE.Vector3(pos[i * 3], pos[i * 3 + 1], pos[i * 3 + 2]));
  return out;
}

function spread(touches) {
  const [p, q] = [...touches.values()];
  return Math.hypot(p.x - q.x, p.y - q.y);
}

function normalizeName(s) {
  return String(s).toLowerCase().replace(/[^a-z0-9]/g, "");
}

function bodyName(name) {
  const m = /^(.*)\/(\d+)$/.exec(name);
  return m ? m[1] : name;
}

function fileName(src) {
  return String(src).split(/[?#]/)[0].split("/").pop() || String(src);
}

if (!customElements.get("bomcad-viewer")) customElements.define("bomcad-viewer", BomcadViewer);
export default BomcadViewer;
