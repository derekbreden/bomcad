import fs from "node:fs";
import path from "node:path";

const FRAME_CSP =
  "default-src 'none'; script-src 'unsafe-inline'; style-src 'unsafe-inline'; img-src blob: data:; font-src data:; frame-src blob:; worker-src blob:; form-action 'none'; base-uri 'none'";

const UNIFIED_RETURN_CSS = `
.bc-paired-return-btn {
  position: fixed;
  right: 14px;
  bottom: 14px;
  z-index: 9999;
  border: 1px solid rgba(127, 127, 127, 0.35);
  border-radius: 999px;
  background: rgba(23, 36, 40, 0.88);
  color: #f4f7f8;
  font: 600 12.5px system-ui, -apple-system, sans-serif;
  padding: 7px 14px;
  cursor: pointer;
  backdrop-filter: blur(8px);
}
.bc-paired-return-btn:hover { opacity: 0.92; }
`;

function escapeInlineScript(code) {
  return String(code).replace(/<\/script/gi, "<\\/script");
}

function escapeInlineStyle(css) {
  return String(css).replace(/<\/style/gi, "<\\/style");
}

function resolveContainedAsset(rootDir, rawHref) {
  const clean = String(rawHref || "").split(/[?#]/)[0].trim();
  if (!clean || /^[a-zA-Z][a-zA-Z0-9+.-]*:/.test(clean) || clean.startsWith("//")) return null;
  const rel = clean.replace(/^\/+/, "");
  const resolved = path.resolve(rootDir, rel);
  const rootPrefix = rootDir.endsWith(path.sep) ? rootDir : `${rootDir}${path.sep}`;
  if (resolved !== rootDir && !resolved.startsWith(rootPrefix)) return null;
  return fs.existsSync(resolved) && fs.statSync(resolved).isFile() ? resolved : null;
}

/**
 * Builds the legacy paired ERP workspace frame (Operations & Books) without any
 * agent/revision-request relics. Gracefully emits a minimal fallback shell when
 * `web/erp/` is absent.
 */
export async function buildFrame(esbuild, here) {
  const erp = path.resolve(here, "../erp");
  const indexPath = path.join(erp, "index.html");
  if (!fs.existsSync(indexPath)) {
    return `<!doctype html><html lang="en"><head><meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1"><meta http-equiv="Content-Security-Policy" content="${FRAME_CSP}"></head><body><div id="root"></div></body></html>`;
  }

  const index = fs.readFileSync(indexPath, "utf8");
  const appStart = index.indexOf('<div id="app"');
  const scriptStart = index.lastIndexOf('<script type="module">');
  const body =
    appStart >= 0 && scriptStart > appStart ? index.slice(appStart, scriptStart) : '<div id="app"></div>';

  const cssNames = [...index.matchAll(/rel="stylesheet" href="\.\/([a-z-]+\.css)"/g)]
    .map(([, name]) => name)
    .filter((name) => name !== "revisions.css");
  const css = [...new Set(cssNames)]
    .map((name) => path.join(erp, name))
    .filter((filePath) => fs.existsSync(filePath))
    .map((filePath) => fs.readFileSync(filePath, "utf8"))
    .join("\n");

  const { outputFiles } = await esbuild.build({
    entryPoints: [path.join(here, "src/paired-frame.js")],
    bundle: true,
    minify: true,
    format: "esm",
    target: ["es2022"],
    write: false,
    // Paired devices keep native Engineering CAD views mounted outside this frame.
    plugins: [
      {
        name: "paired-engineering",
        setup(build) {
          build.onResolve({ filter: /\/views\/engineering\.js$/ }, () => ({
            path: "return",
            namespace: "paired",
          }));
          build.onLoad({ filter: /.*/, namespace: "paired" }, () => ({
            contents: "export function renderEngineering() { window.bomcadPaired.back(); }",
          }));
        },
      },
    ],
  });

  return `<!doctype html><html lang="en" data-density="comfortable"><head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1">
  <meta http-equiv="Content-Security-Policy" content="${FRAME_CSP}">
  <style>${escapeInlineStyle(css)}
    .books-tools, .books-create, .books-sample, .persona-cockpit, .books-shell [download], iframe.pdf-frame { display:none!important }
  </style></head><body>${body}<script type="module">${escapeInlineScript(outputFiles[0].text)}</script></body></html>`;
}

/**
 * When `web/app/dist/index.html` is present, builds a self-contained sandboxed HTML
 * document hosting the unified `web/app` bundle behind our binary-safe E2EE `/api/v2/*`
 * MessagePort fetch shim. Returns `{ available: false, html: "" }` when building standalone.
 */
export async function buildUnifiedWebAppFrame(esbuild, here, webAppDistDir = path.resolve(here, "../app/dist")) {
  const indexPath = path.join(webAppDistDir, "index.html");
  if (!fs.existsSync(indexPath)) {
    return { available: false, html: "", cssCount: 0, entryCount: 0 };
  }

  const indexHtml = fs.readFileSync(indexPath, "utf8");

  const cssPaths = [];
  for (const match of indexHtml.matchAll(/<link\b[^>]*rel=["']stylesheet["'][^>]*href=["']([^"']+)["'][^>]*>/gi)) {
    const resolved = resolveContainedAsset(webAppDistDir, match[1]);
    if (resolved && !cssPaths.includes(resolved)) cssPaths.push(resolved);
  }
  for (const match of indexHtml.matchAll(/<link\b[^>]*href=["']([^"']+)["'][^>]*rel=["']stylesheet["'][^>]*>/gi)) {
    const resolved = resolveContainedAsset(webAppDistDir, match[1]);
    if (resolved && !cssPaths.includes(resolved)) cssPaths.push(resolved);
  }

  const entryPaths = [];
  for (const match of indexHtml.matchAll(/<script\b[^>]*type=["']module["'][^>]*src=["']([^"']+)["'][^>]*>/gi)) {
    const resolved = resolveContainedAsset(webAppDistDir, match[1]);
    if (resolved && !entryPaths.includes(resolved)) entryPaths.push(resolved);
  }
  for (const match of indexHtml.matchAll(/<script\b[^>]*src=["']([^"']+)["'][^>]*type=["']module["'][^>]*>/gi)) {
    const resolved = resolveContainedAsset(webAppDistDir, match[1]);
    if (resolved && !entryPaths.includes(resolved)) entryPaths.push(resolved);
  }

  if (entryPaths.length === 0) {
    return { available: false, html: "", cssCount: cssPaths.length, entryCount: 0 };
  }

  const bootstrapPath = path.join(here, "src/e2ee-frame-bootstrap.js");
  const loaders = entryPaths.map((p) => `await import(${JSON.stringify(p)});`).join("\n  ");
  const virtualEntry = `import { bootstrapUnifiedRemoteFrame } from ${JSON.stringify(bootstrapPath)};
bootstrapUnifiedRemoteFrame(async () => {
  ${loaders}
});
`;

  const { outputFiles } = await esbuild.build({
    stdin: {
      contents: virtualEntry,
      resolveDir: webAppDistDir,
      sourcefile: "unified-remote-entry.js",
      loader: "js",
    },
    bundle: true,
    minify: true,
    format: "esm",
    target: ["es2022"],
    write: false,
  });

  const combinedCss = [
    ...cssPaths.map((p) => fs.readFileSync(p, "utf8")),
    UNIFIED_RETURN_CSS,
  ].join("\n");

  const bodyMatch = /<body[^>]*>([\s\S]*?)<\/body>/i.exec(indexHtml);
  const rawBody = bodyMatch ? bodyMatch[1] : '<div id="root"></div>';
  const cleanBody = rawBody.replace(/<script\b[^>]*type=["']module["'][^>]*>[\s\S]*?<\/script>/gi, "").trim() ||
    '<div id="root"></div>';

  const html = `<!doctype html><html lang="en" data-theme="light" data-density="comfortable"><head>
  <meta charset="utf-8"><meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
  <meta http-equiv="Content-Security-Policy" content="${FRAME_CSP}">
  <style>${escapeInlineStyle(combinedCss)}</style>
</head><body>${cleanBody}<script type="module">${escapeInlineScript(outputFiles[0].text)}</script></body></html>`;

  return {
    available: true,
    html,
    cssCount: cssPaths.length,
    entryCount: entryPaths.length,
  };
}

function collectFilesRecursively(baseDir, currentDir = baseDir, out = []) {
  for (const entry of fs.readdirSync(currentDir, { withFileTypes: true })) {
    const full = path.join(currentDir, entry.name);
    if (entry.isDirectory()) {
      collectFilesRecursively(baseDir, full, out);
    } else if (entry.isFile()) {
      out.push(path.relative(baseDir, full).split(path.sep).join("/"));
    }
  }
  return out;
}

/**
 * Stages `web/app/dist/*` into `stageDir` (`web/remote/dist/web-app/`) when present,
 * or removes any stale staged directory when building standalone.
 */
export function stageUnifiedWebAppDist(webAppDistDir, stageDir) {
  fs.rmSync(stageDir, { recursive: true, force: true });
  const indexPath = path.join(webAppDistDir, "index.html");
  if (!fs.existsSync(indexPath)) {
    return [];
  }
  fs.mkdirSync(stageDir, { recursive: true });
  const files = collectFilesRecursively(webAppDistDir).sort();
  for (const rel of files) {
    const src = path.join(webAppDistDir, ...rel.split("/"));
    const dst = path.join(stageDir, ...rel.split("/"));
    fs.mkdirSync(path.dirname(dst), { recursive: true });
    fs.copyFileSync(src, dst);
  }
  return files;
}
