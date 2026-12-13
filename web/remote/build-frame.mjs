import fs from "node:fs";
import path from "node:path";

export async function buildFrame(esbuild, here) {
  const erp = path.resolve(here, "../erp");
  const index = fs.readFileSync(path.join(erp, "index.html"), "utf8");
  const body = index.slice(index.indexOf('<div id="app"'), index.lastIndexOf('<script type="module">'));
  const cssNames = [...index.matchAll(/rel="stylesheet" href="\.\/([a-z-]+\.css)"/g)].map(([, name]) => name);
  if (!cssNames.includes("revisions.css")) cssNames.push("revisions.css");
  const css = [...new Set(cssNames)]
    .map((name) => fs.readFileSync(path.join(erp, name), "utf8")).join("\n");
  const { outputFiles } = await esbuild.build({
    entryPoints: [path.join(here, "src/paired-frame.js")],
    bundle: true, minify: true, format: "esm", target: ["es2022"], write: false,
    // Paired devices keep the desktop-synced native Engineering views mounted outside this frame,
    // while still bundling the shared Engineering Revisions view (`web/erp/views/revisions.js`).
    plugins: [{
      name: "paired-engineering",
      setup(build) {
        build.onResolve({ filter: /\/views\/engineering\.js$/ }, () => ({ path: "return", namespace: "paired" }));
        build.onLoad({ filter: /.*/, namespace: "paired" }, () => ({ contents: "export function renderEngineering() { window.bomcadPaired.back(); }" }));
      },
    }],
  });
  return `<!doctype html><html lang="en" data-density="comfortable"><head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src blob: data:; frame-src blob:; worker-src blob:; form-action 'none'; base-uri 'none'">
  <style>${css}
    .books-tools, .books-create, .books-sample, .persona-cockpit, .books-shell [download], iframe.pdf-frame { display:none!important }
    body[data-route="revisions"] #sidebar,
    body[data-route="revisions"] #nav-scrim,
    body[data-route="revisions"] #sidebar-collapse-btn,
    body[data-route="revisions"] #palette-trigger,
    body[data-route="revisions"] #display-menu,
    body[data-route="revisions"] #access-menu,
    body[data-route="revisions"] #area-menu summary > svg { display:none!important }
    body[data-route="revisions"] #compact-source { display:block }
    body[data-route="revisions"] .area-bar { border-right:0; width:auto }
    body[data-route="revisions"] #area-menu summary { pointer-events:none; cursor:default }
    body[data-route="revisions"] .main-stage { max-width:960px; width:100%; margin-inline:auto }
  </style></head><body>${body}<script type="module">${outputFiles[0].text.replace(/<\/script/gi, "<\\/script")}</script></body></html>`;
}
