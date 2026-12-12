import "../viewer/bomcad-viewer.js";
import {
  App,
  applyDocumentTheme,
  applyHostStyleVariables,
} from "@modelcontextprotocol/ext-apps";
import {
  EmptyResultSchema,
  ResourceUpdatedNotificationSchema,
} from "@modelcontextprotocol/sdk/types.js";

const $ = (id) => document.getElementById(id);

const viewer = $("viewer");
const titleEl = $("title");
const metaEl = $("meta");
const updatedPill = $("updated-pill");
const btnReload = $("btn-reload");
const btnOpenApp = $("btn-open-app");
const overlay = $("overlay");
const overlayTitle = $("overlay-title");
const overlayBody = $("overlay-body");
const btnBrowse = $("btn-browse");
const fileInput = $("file-input");
const overlayOpenApp = $("overlay-open-app");
const dropRing = $("drop-ring");
const pickbar = $("pickbar");
const pickLabel = $("pick-label");
const btnAttach = $("btn-attach");
const btnCopy = $("btn-copy");
const btnClearPick = $("btn-clear-pick");
const askForm = $("ask-form");
const askInput = $("ask-input");
const btnSend = $("btn-send");

const surface = document.documentElement.dataset.surface || "panel";
const inHost = window.parent !== window;

const state = {
  connected: false,
  capabilities: {},
  hostContext: {},
  file: null, // { name, resourceUri } for file entrypoint
  subscribedUri: null,
  fetchArgs: null, // arguments for app-only viewer_bytes tool
  viewOptions: null, // { find, view, highlight, xray, only }
  link: null, // https://bomcad.com/open#...
  pickText: null,
  pickSummary: null,
  attached: false,
  loadSeq: 0,
};

const app = new App(
  { name: "bomcad", version: "0.1.0" },
  {},
  { autoResize: false },
);

// --- theme & capabilities ---

function applyHostContext(ctx) {
  if (!ctx) return;
  state.hostContext = { ...state.hostContext, ...ctx };
  if (ctx.theme) {
    applyDocumentTheme(ctx.theme);
    viewer.setAttribute("theme", ctx.theme === "dark" ? "dark" : "light");
  }
  if (ctx.styles?.variables) {
    applyHostStyleVariables(ctx.styles.variables);
  }
  if (ctx.containerDimensions?.maxHeight && surface === "panel" && !ctx.containerDimensions.height) {
    const h = Math.min(540, Math.max(420, Math.floor(ctx.containerDimensions.maxHeight)));
    app.sendSizeChanged({ width: window.innerWidth || 640, height: h });
  }
}

function syncCapabilities() {
  const caps = state.capabilities || {};
  const canAttach = Boolean(state.connected && caps.updateModelContext);
  const canMessage = Boolean(state.connected && caps.message);
  const canOpenLink = Boolean(state.link && (!state.connected || caps.openLinks));

  btnAttach.classList.toggle("hidden", !canAttach);
  askForm.classList.toggle("hidden", !canMessage);
  btnOpenApp.classList.toggle("hidden", !canOpenLink);
  overlayOpenApp.classList.toggle("hidden", !canOpenLink);
}

// --- UI helpers ---

function setTitle(name, subtitle = "") {
  const text = name || "Bomcad 3D";
  titleEl.textContent = text;
  document.title = text;
  metaEl.textContent = subtitle;
}

function showOverlay(title, body, { error = false, allowBrowse = false } = {}) {
  overlayTitle.textContent = title;
  overlayBody.textContent = body;
  overlayBody.classList.toggle("overlay-error", error);
  btnBrowse.classList.toggle("hidden", !allowBrowse);
  overlay.classList.remove("hidden");
  syncCapabilities();
}

function hideOverlay() {
  overlay.classList.add("hidden");
}

function flashUpdated() {
  updatedPill.classList.remove("hidden");
  clearTimeout(flashUpdated.timer);
  flashUpdated.timer = setTimeout(() => updatedPill.classList.add("hidden"), 3000);
}

function setLink(link) {
  state.link = link || null;
  syncCapabilities();
}

function base64ToBytes(b64) {
  const binary = atob(b64);
  const bytes = new Uint8Array(binary.length);
  for (let i = 0; i < binary.length; i++) bytes[i] = binary.charCodeAt(i);
  return bytes;
}

// --- loading models ---

function applyViewOptions(opts) {
  if (!opts) return;
  viewer.clear();
  if (opts.view) viewer.setAttribute("view", opts.view);
  if (opts.only?.length) viewer.only(opts.only);
  if (opts.xray?.length) viewer.xray(opts.xray);
  if (opts.highlight?.length) viewer.highlight(opts.highlight);
  if (opts.find) viewer.find(opts.find);
}

async function renderBytes(bytes, { file, name, viewOptions, quiet = false }) {
  const seq = ++state.loadSeq;
  if (!quiet) showOverlay("Reading model…", file || name || "Decoding geometry…");
  try {
    await viewer.loadBytes(bytes, { file: file || name, name: name || file });
    if (seq !== state.loadSeq) return;
    hideOverlay();
    if (viewOptions) applyViewOptions(viewOptions);
    btnReload.classList.toggle("hidden", !state.file && !state.fetchArgs);
    if (quiet) flashUpdated();
  } catch (err) {
    if (seq !== state.loadSeq) return;
    showOverlay("Could not display model", String(err?.message || err), {
      error: true,
      allowBrowse: surface !== "file",
    });
  }
}

async function loadHostFile(file, { quiet = false } = {}) {
  if (!file?.resourceUri) return;
  state.file = file;
  state.fetchArgs = null;
  setTitle(file.name || "Model");
  if (!quiet) showOverlay("Opening file…", file.name || file.resourceUri);

  try {
    const params = { uri: file.resourceUri };
    if (state.capabilities?.experimental?.["openai/resource"]) {
      params._meta = { "openai/resource": { representation: "blob" } };
    }
    const result = await app.readServerResource(params);
    const item = result?.contents?.[0];
    if (!item) throw new Error("The host returned no file contents.");

    let bytes;
    if (typeof item.blob === "string") {
      bytes = base64ToBytes(item.blob);
    } else if (typeof item.text === "string") {
      bytes = new TextEncoder().encode(item.text);
    } else {
      throw new Error("The host returned neither binary nor text file data.");
    }

    await renderBytes(bytes, { file: file.name, name: file.name, quiet });
    await subscribeHostFile(file.resourceUri);
  } catch (err) {
    showOverlay("Could not read file", String(err?.message || err), {
      error: true,
      allowBrowse: false,
    });
  }
}

async function subscribeHostFile(uri) {
  if (!state.connected || state.subscribedUri === uri) return;
  if (!state.capabilities?.experimental?.["openai/resource"]) return;
  try {
    await app.request({ method: "resources/subscribe", params: { uri } }, EmptyResultSchema);
    state.subscribedUri = uri;
  } catch {
    // Host does not support resource subscriptions; Reload button remains available.
  }
}

async function fetchModelFromServer(fetchArgs, meta, { quiet = false } = {}) {
  state.file = null;
  state.fetchArgs = fetchArgs;
  state.viewOptions = meta?.options || null;
  setLink(meta?.link || null);
  setTitle(meta?.title || meta?.file || "Bomcad 3D");
  if (!quiet) showOverlay("Loading model…", meta?.file || meta?.title || "Fetching geometry…");

  try {
    const result = await app.callServerTool({ name: "viewer_bytes", arguments: fetchArgs });
    if (result?.isError) {
      const msg = result.content?.find((c) => c.type === "text")?.text || "Failed to load model bytes.";
      showOverlay("Open in Bomcad for Mac", msg, { error: true, allowBrowse: true });
      return;
    }
    const payload = result?.structuredContent;
    if (!payload?.blob) {
      throw new Error("Server returned no geometry payload.");
    }
    if (payload.link && !state.link) setLink(payload.link);
    const bytes = base64ToBytes(payload.blob);
    await renderBytes(bytes, {
      file: payload.file || meta?.file,
      name: payload.name || meta?.file,
      viewOptions: state.viewOptions,
      quiet,
    });
  } catch (err) {
    showOverlay("Could not load model", String(err?.message || err), {
      error: true,
      allowBrowse: true,
    });
  }
}

// --- host tool notifications ---

function handleToolInput(params) {
  const args = params?.arguments;
  if (!args || typeof args !== "object") return;
  if (args.file?.resourceUri) {
    if (state.file?.resourceUri !== args.file.resourceUri) {
      loadHostFile(args.file);
    }
    return;
  }
  if (args.model || args.scene || args.project) {
    const label = args.model || args.scene?.split("/").pop() || "model";
    setTitle(label);
    showOverlay("Loading model…", `Preparing ${label}…`);
  }
}

function handleToolResult(result) {
  if (result?.isError) {
    const msg = result.content?.find((c) => c.type === "text")?.text || "Tool failed.";
    showOverlay("Could not open view", msg, { error: true, allowBrowse: surface !== "file" });
    return;
  }
  const data = result?.structuredContent;
  if (!data || typeof data !== "object") return;

  if (data.file?.resourceUri) {
    if (state.file?.resourceUri !== data.file.resourceUri) {
      loadHostFile(data.file);
    }
    return;
  }
  if (data.empty) {
    setTitle("Bomcad 3D");
    setLink(null);
    showOverlay(
      "Bomcad 3D Viewer",
      data.message || "Ask your agent to view a part or model, or drop a .mesh, .glb, or .stl file here.",
      { allowBrowse: true },
    );
    return;
  }
  if (data.fetch) {
    fetchModelFromServer(data.fetch, data);
  }
}

// --- viewer events & pick loop ---

viewer.addEventListener("load", ({ detail }) => {
  const solids = detail.solids.length;
  const tris = detail.triangles.toLocaleString("en-US");
  const sub = `${solids} solid${solids === 1 ? "" : "s"} · ${tris} tris`;
  metaEl.textContent = sub;
});

function summarizePick(detail) {
  const solid = detail.solid || "solid";
  const p = detail.pick;
  if (!p) return solid;
  switch (p.kind) {
    case "plane":
      return `${solid} · plane`;
    case "cylinder":
      return `${solid} · cyl r=${Number(p.r).toFixed(2)} mm`;
    case "curved":
      return `${solid} · curved face`;
    case "circle":
      return `${solid} · circle ⌀${Number(p.d).toFixed(2)} mm`;
    case "arc":
      return `${solid} · arc r=${Number(p.r).toFixed(2)} mm`;
    case "straight":
      return `${solid} · edge ${Number(p.length).toFixed(2)} mm`;
    default:
      return `${solid} · ${p.kind}`;
  }
}

function showPick(text, summary) {
  state.pickText = text;
  state.pickSummary = summary;
  state.attached = false;
  pickLabel.textContent = summary;
  pickLabel.title = text;
  btnAttach.textContent = "Attach to prompt";
  btnAttach.classList.remove("btn-attached");
  pickbar.classList.remove("hidden");
  syncCapabilities();
}

function clearPick() {
  state.pickText = null;
  state.pickSummary = null;
  if (state.attached && state.connected && state.capabilities?.updateModelContext) {
    app.updateModelContext({ content: [] }).catch(() => {});
  }
  state.attached = false;
  pickbar.classList.add("hidden");
}

viewer.addEventListener("pick", ({ detail }) => {
  if (!detail?.text) return;
  showPick(detail.text, summarizePick(detail));
});

viewer.addEventListener("select", ({ detail }) => {
  if (!detail?.solid) {
    if (!viewer.pick) clearPick();
    return;
  }
  const file = viewer.getAttribute("file") || state.file?.name || "";
  const lines = [];
  if (file) lines.push(`file: ${file}`);
  lines.push(`solid: ${detail.solid}`);
  showPick(lines.join("\n"), `solid · ${detail.solid}`);
});

btnAttach.addEventListener("click", async () => {
  if (!state.pickText || !state.connected || !state.capabilities?.updateModelContext) return;
  if (state.attached) {
    await app.updateModelContext({ content: [] }).catch(() => {});
    state.attached = false;
    btnAttach.textContent = "Attach to prompt";
    btnAttach.classList.remove("btn-attached");
    return;
  }
  const label = `Pick: ${state.pickSummary}`;
  await app.updateModelContext({
    content: [
      {
        type: "text",
        text: state.pickText,
        _meta: { "com.google.antigravity/ui": { label } },
      },
    ],
  });
  state.attached = true;
  btnAttach.textContent = "Attached ✓";
  btnAttach.classList.add("btn-attached");
});

btnCopy.addEventListener("click", async () => {
  if (!state.pickText) return;
  try {
    await navigator.clipboard.writeText(state.pickText);
    btnCopy.textContent = "Copied";
    setTimeout(() => { btnCopy.textContent = "Copy"; }, 1400);
  } catch {
    btnCopy.textContent = "Copy";
  }
});

btnClearPick.addEventListener("click", () => {
  viewer.clear();
  clearPick();
});

askForm.addEventListener("submit", async (event) => {
  event.preventDefault();
  const question = askInput.value.trim();
  if (!question || !state.pickText || !state.connected || !state.capabilities?.message) return;
  btnSend.disabled = true;
  try {
    const linkLine = state.link ? `\nview: ${state.link}` : "";
    const text = `${question}\n\n\`\`\`\n${state.pickText}${linkLine}\n\`\`\``;
    await app.sendMessage({
      role: "user",
      content: [{ type: "text", text }],
    });
    askInput.value = "";
  } finally {
    btnSend.disabled = false;
  }
});

// --- reload & Open in Bomcad ---

btnReload.addEventListener("click", () => {
  if (state.file) loadHostFile(state.file, { quiet: true });
  else if (state.fetchArgs) fetchModelFromServer(state.fetchArgs, { title: titleEl.textContent, link: state.link, options: state.viewOptions }, { quiet: true });
});

function openInBomcad() {
  if (!state.link) return;
  if (state.connected && state.capabilities?.openLinks) {
    app.openLink({ url: state.link }).catch(() => {});
  } else {
    window.open(state.link, "_blank", "noopener");
  }
}
btnOpenApp.addEventListener("click", openInBomcad);
overlayOpenApp.addEventListener("click", openInBomcad);

// --- local file drop / browse ---

async function openLocalFile(file) {
  if (!file) return;
  const bytes = new Uint8Array(await file.arrayBuffer());
  state.file = null;
  state.fetchArgs = null;
  setLink(null);
  setTitle(file.name);
  await renderBytes(bytes, { file: file.name, name: file.name });
}

fileInput.addEventListener("change", () => {
  const file = fileInput.files?.[0];
  if (file) openLocalFile(file);
  fileInput.value = "";
});

let dragDepth = 0;
window.addEventListener("dragenter", (e) => {
  if (surface === "file") return;
  e.preventDefault();
  dragDepth++;
  dropRing.classList.remove("hidden");
});
window.addEventListener("dragover", (e) => {
  if (surface === "file") return;
  e.preventDefault();
});
window.addEventListener("dragleave", () => {
  if (surface === "file") return;
  dragDepth = Math.max(0, dragDepth - 1);
  if (!dragDepth) dropRing.classList.add("hidden");
});
window.addEventListener("drop", (e) => {
  if (surface === "file") return;
  e.preventDefault();
  dragDepth = 0;
  dropRing.classList.add("hidden");
  const file = e.dataTransfer?.files?.[0];
  if (file) openLocalFile(file);
});

// --- boot ---

app.ontoolinput = handleToolInput;
app.ontoolresult = handleToolResult;
app.onhostcontextchanged = applyHostContext;
app.setNotificationHandler(ResourceUpdatedNotificationSchema, ({ params }) => {
  if (state.file && params?.uri === state.file.resourceUri) {
    loadHostFile(state.file, { quiet: true });
  }
});

async function boot() {
  const params = new URLSearchParams(location.search);
  const queryTheme = params.get("theme");
  const initialTheme =
    queryTheme === "dark" || queryTheme === "light"
      ? queryTheme
      : window.matchMedia?.("(prefers-color-scheme: dark)").matches
        ? "dark"
        : "light";
  applyDocumentTheme(initialTheme);
  viewer.setAttribute("theme", initialTheme);

  if (inHost) {
    if (surface === "file") {
      showOverlay("Opening model…", "Waiting for file from host…", { allowBrowse: false });
    }
    try {
      await app.connect();
      state.connected = true;
      state.capabilities = app.getHostCapabilities() || {};
      applyHostContext(app.getHostContext());
      syncCapabilities();
    } catch (err) {
      showOverlay("Connection failed", String(err?.message || err), {
        error: true,
        allowBrowse: surface !== "file",
      });
    }
    return;
  }

  // Standalone browser preview mode (for local testing & screenshots).
  const src = params.get("src");
  if (src) {
    setTitle(src.split("/").pop());
    hideOverlay();
    viewer.setAttribute("src", src);
    const find = params.get("find");
    if (find) viewer.setAttribute("find", find);
    const mode = params.get("mode");
    if (mode) viewer.setAttribute("mode", mode);
  } else {
    showOverlay(
      "Bomcad 3D Viewer",
      "Drop a .mesh, .glb, or .stl file here to inspect it, or pass ?src=… in the URL.",
      { allowBrowse: true },
    );
  }
}

boot();
