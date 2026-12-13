import { buildFrame, buildUnifiedWebAppFrame, stageUnifiedWebAppDist } from "./build-frame.mjs";
import crypto from "node:crypto";
import { execFileSync } from "node:child_process";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath, pathToFileURL } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.join(here, "dist");
fs.mkdirSync(outDir, { recursive: true });

function resolveWebAppDistDir() {
  const flagIdx = process.argv.indexOf("--web-app-dist");
  if (flagIdx >= 0 && process.argv[flagIdx + 1]) {
    return path.resolve(process.argv[flagIdx + 1]);
  }
  if (process.env.BOMCAD_WEB_APP_DIST) {
    return path.resolve(process.env.BOMCAD_WEB_APP_DIST);
  }
  return path.resolve(here, "../app/dist");
}

async function loadEsbuild() {
  const candidates = [
    path.join(here, "node_modules/esbuild/lib/main.js"),
    path.resolve(here, "../mcp-app/node_modules/esbuild/lib/main.js"),
  ];
  try {
    const commonDir = execFileSync("git", ["rev-parse", "--git-common-dir"], {
      cwd: here,
      encoding: "utf8",
      stdio: ["ignore", "pipe", "ignore"],
    }).trim();
    if (commonDir) {
      const repoRoot = path.resolve(here, commonDir, "..");
      candidates.push(path.join(repoRoot, "web/remote/node_modules/esbuild/lib/main.js"));
      candidates.push(path.join(repoRoot, "web/mcp-app/node_modules/esbuild/lib/main.js"));
    }
  } catch {
    // Ignore when building outside a git repository.
  }

  for (const candidate of candidates) {
    if (fs.existsSync(candidate)) {
      return await import(pathToFileURL(candidate).href);
    }
  }
  return await import("esbuild");
}

const esbuild = await loadEsbuild();
const webAppDistDir = resolveWebAppDistDir();
const webAppStageDir = path.join(outDir, "web-app");

// 0. Build sandboxed workspace frames & stage unified web/app assets when present
const legacyFrameHtml = await buildFrame(esbuild, here);
const unifiedWebApp = await buildUnifiedWebAppFrame(esbuild, here, webAppDistDir);
const stagedWebAppFiles = unifiedWebApp.available
  ? stageUnifiedWebAppDist(webAppDistDir, webAppStageDir)
  : stageUnifiedWebAppDist(path.join(here, "__nonexistent_web_app__"), webAppStageDir);

if (unifiedWebApp.available) {
  fs.writeFileSync(path.join(webAppStageDir, "e2ee-frame.html"), unifiedWebApp.html, "utf8");
}

// 1. Bundle ESM app entry (imports ../../viewer/bomcad-viewer.js) -> dist/remote.js
const jsOut = path.join(outDir, "remote.js");
await esbuild.build({
  entryPoints: [path.join(here, "src/main.js")],
  bundle: true,
  minify: true,
  format: "esm",
  target: ["es2022"],
  define: {
    PAIRED_WORKSPACE_HTML: JSON.stringify(legacyFrameHtml),
    PAIRED_WEB_APP_HTML: JSON.stringify(unifiedWebApp.available ? unifiedWebApp.html : ""),
  },
  outfile: jsOut,
  logLevel: "info",
});

// 2. Minify CSS -> dist/remote.css
const cssOut = path.join(outDir, "remote.css");
await esbuild.build({
  entryPoints: [path.join(here, "src/styles.css")],
  bundle: true,
  minify: true,
  outfile: cssOut,
  logLevel: "info",
});

// 3. Bundle edges-worker.js -> dist/edges-worker.js (self-contained so no ./edges.js import breaks)
const workerSrc = path.resolve(here, "../viewer/edges-worker.js");
const workerOut = path.join(outDir, "edges-worker.js");
if (!fs.existsSync(workerSrc)) {
  throw new Error(`Missing viewer worker at ${workerSrc}`);
}
await esbuild.build({
  entryPoints: [workerSrc],
  bundle: true,
  minify: true,
  format: "esm",
  target: ["es2022"],
  outfile: workerOut,
  logLevel: "info",
});

// 4. Compute deterministic content version hash & emit dist/boot.json
const hash = crypto.createHash("sha256");
for (const file of [jsOut, cssOut, workerOut]) {
  hash.update(fs.readFileSync(file));
}
for (const rel of stagedWebAppFiles) {
  hash.update(rel);
  hash.update(fs.readFileSync(path.join(webAppStageDir, ...rel.split("/"))));
}
const version = hash.digest("hex").slice(0, 12);

const bootManifest = {
  version,
  files: {
    css: "/app/remote.css",
    js: "/app/remote.js",
    worker: "/app/edges-worker.js",
  },
  webApp: unifiedWebApp.available
    ? {
        bundled: true,
        entry: "/app/web-app/index.html",
        e2eeFrame: "/app/web-app/e2ee-frame.html",
        files: stagedWebAppFiles.map((rel) => `/app/web-app/${rel}`),
      }
    : {
        bundled: false,
        entry: null,
        e2eeFrame: null,
        files: [],
      },
};
const bootOut = path.join(outDir, "boot.json");
fs.writeFileSync(bootOut, `${JSON.stringify(bootManifest, null, 2)}\n`, "utf8");

const fmtSize = (p) => `${(fs.statSync(p).size / 1024).toFixed(1)} KB`;
const webAppNote = unifiedWebApp.available
  ? ` + unified web/app (${stagedWebAppFiles.length} staged files)`
  : " (standalone fallback; web/app/dist not built)";
console.log(
  `Built Bomcad Remote PWA v${version}: ` +
    `remote.js (${fmtSize(jsOut)}), ` +
    `remote.css (${fmtSize(cssOut)}), ` +
    `edges-worker.js (${fmtSize(workerOut)}), ` +
    `boot.json (${fmtSize(bootOut)})` +
    webAppNote,
);
