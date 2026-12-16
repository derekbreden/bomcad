import { fileURLToPath } from "node:url";
import { escape } from "./search.mjs";

export const pdfViewer = "https://downloads.test/pdf/";
const viewerTabs = new WeakSet();
const pdfjs = new URL("../../../web/app/node_modules/pdfjs-dist/build/", import.meta.url);
const scripts = new Map([
  [pdfViewer + "viewer.mjs", { path: fileURLToPath(new URL("./pdf-viewer.mjs", import.meta.url)) }],
  [pdfViewer + "pdf.min.mjs", { path: fileURLToPath(new URL("pdf.min.mjs", pdfjs)) }],
  [pdfViewer + "pdf.worker.min.mjs", { path: fileURLToPath(new URL("pdf.worker.min.mjs", pdfjs)),
    headers: { "Content-Security-Policy": "default-src 'none'" } }],
]);
const policy = "default-src 'none'; script-src 'self'; worker-src 'self'; connect-src 'self'; " +
  "style-src 'unsafe-inline'; img-src blob: data:; font-src blob: data:; base-uri 'none'; form-action 'none'; frame-ancestors 'none'";

function documentPage(name) {
  return `<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>${escape(name)}</title>
<style>
  body { margin: 0; height: 100dvh; display: flex; flex-direction: column; font: 16px system-ui; color: #181e24; background: #edf0f3; }
  header { padding: 12px; background: white; border-bottom: 1px solid #c8ced5; overflow-wrap: anywhere; }
  h1 { margin: 3px 0 8px; font-size: 16px; }
  p { margin: 0; }
  #status { font-size: 14px; }
  button { font: inherit; padding: 6px 9px; min-height: 36px; cursor: pointer; }
  main { flex: 1; min-height: 0; overflow: auto; }
  canvas { display: block; margin: 0 auto; background: white; }
  [hidden] { display: none; }
</style>
<script type="module" src="viewer.mjs"></script>
</head>
<body data-pdf-state="loading">
<header>
  <p>Study PDF viewer</p>
  <h1>${escape(name)}</h1>
  <p id="status" role="status">Opening the saved PDF…</p>
  <div id="controls" hidden>
    <button id="previous" type="button">Previous page</button>
    <button id="next" type="button">Next page</button>
    <button id="zoom" type="button">Zoom in</button>
  </div>
</header>
<main tabindex="0" aria-label="PDF page"><canvas hidden></canvas></main>
</body>
</html>`;
}

export function isPdfViewer(page) {
  return viewerTabs.has(page);
}

export async function openPdf(page, name, path) {
  viewerTabs.add(page);
  await page.route("**/*", async route => {
    const req = route.request();
    const url = req.url();
    if (req.method() !== "GET") return route.abort();
    const script = scripts.get(url);
    try {
      if (url === pdfViewer && req.isNavigationRequest()) {
        return await route.fulfill({ contentType: "text/html; charset=utf-8", body: documentPage(name), headers: {
          "Content-Security-Policy": policy,
        } });
      }
      if (script && req.resourceType() === "script") {
        return await route.fulfill({ contentType: "text/javascript; charset=utf-8", ...script });
      }
      if (url === pdfViewer + "data" && req.resourceType() === "fetch") {
        return await route.fulfill({ path, contentType: "application/octet-stream", headers: {
          "X-Content-Type-Options": "nosniff", "Cache-Control": "no-store",
        } });
      }
    } catch {
      return route.abort().catch(() => {});
    }
    return route.abort();
  });
  await page.goto(pdfViewer, { waitUntil: "domcontentloaded" });
}

export async function pdfReady(page) {
  try {
    const outcome = await page.waitForFunction(() => {
      const state = document.body.dataset.pdfState;
      return state === "ready" || state === "unavailable" ? state : null;
    });
    return await outcome.jsonValue() === "ready";
  } catch {
    return false;
  }
}
