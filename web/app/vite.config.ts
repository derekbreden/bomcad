import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { defineConfig, type Plugin } from "vite";
import react from "@vitejs/plugin-react";

const __dirname = path.dirname(fileURLToPath(import.meta.url));
const viewerDir = path.resolve(__dirname, "../viewer");
const stepDir = path.resolve(__dirname, "../../step");
const stepReaderDir = path.join(stepDir, "node_modules/occt-import-js/dist");
const stepFiles = new Map([
  ["browser.js", "browser.js"], ["convert.js", "convert.cjs"], ["NOTICE.txt", "NOTICE.txt"],
  ["bracket.step", "../examples/bracket/bracket.step"], ["bracket-b.step", "../examples/bracket/bracket-b.step"],
  ["bracket-c.step", "../examples/bracket/bracket-c.step"],
]);
const readerFiles = new Set(["occt-import-js.js", "occt-import-js.wasm", "license.occt-import-js.txt", "license.occt.txt"]);

const basePath = process.env.BOMCAD_BASE ?? "./";
const apiTarget = process.env.BOMCAD_API_ORIGIN ?? "http://127.0.0.1:3480";

const VIEWER_MIME_TYPES: Record<string, string> = {
  ".js": "application/javascript; charset=utf-8",
  ".mjs": "application/javascript; charset=utf-8",
  ".css": "text/css; charset=utf-8",
  ".html": "text/html; charset=utf-8",
  ".json": "application/json; charset=utf-8",
  ".wasm": "application/wasm",
  ".svg": "image/svg+xml",
  ".png": "image/png",
  ".mesh": "application/octet-stream",
  ".glb": "model/gltf-binary",
  ".stl": "application/octet-stream",
  ".step": "application/octet-stream",
};

function createViewerStaticMiddleware() {
  return (
    req: { url?: string; method?: string },
    res: {
      statusCode: number;
      setHeader: (name: string, value: string) => void;
      end: (chunk?: unknown) => void;
    },
    next: () => void,
  ) => {
    const rawUrl = req.url ?? "";
    const pathname = (rawUrl.split("?")[0] ?? "").replace(/^\/try\//, "/");
    let candidate: string;
    if (pathname.startsWith("/step/")) {
      const name = pathname.slice(6);
      const worker = stepFiles.get(name);
      if (worker) candidate = path.join(stepDir, worker);
      else if (readerFiles.has(name)) candidate = path.join(stepReaderDir, name);
      else return next();
    } else if (pathname.startsWith("/viewer/")) {
      const relPath = decodeURIComponent(pathname.slice(8));
      if (!relPath || relPath.includes("\0")) return next();
      candidate = path.resolve(viewerDir, relPath);
      if (candidate !== viewerDir && !candidate.startsWith(`${viewerDir}${path.sep}`)) {
        res.statusCode = 403;
        res.end("Forbidden");
        return;
      }
    } else return next();
    if (!fs.existsSync(candidate) || !fs.statSync(candidate).isFile()) {
      next();
      return;
    }
    const ext = path.extname(pathname).toLowerCase();
    res.statusCode = 200;
    res.setHeader("Content-Type", VIEWER_MIME_TYPES[ext] ?? "application/octet-stream");
    res.setHeader("Cache-Control", "no-cache");
    if (req.method === "HEAD") {
      res.end();
      return;
    }
    fs.createReadStream(candidate).pipe(res as unknown as NodeJS.WritableStream);
  };
}

const VIEWER_EXCLUDED_ROOT_ENTRIES = new Set(["tests", "demo.html"]);

function copyViewerDirectory(srcDir: string, destDir: string, isRoot = true): void {
  fs.mkdirSync(destDir, { recursive: true });
  const entries = fs.readdirSync(srcDir, { withFileTypes: true });
  for (const entry of entries) {
    if (entry.name.startsWith(".")) continue;
    if (isRoot && VIEWER_EXCLUDED_ROOT_ENTRIES.has(entry.name)) continue;
    const srcPath = path.join(srcDir, entry.name);
    const destPath = path.join(destDir, entry.name);
    if (entry.isDirectory()) {
      copyViewerDirectory(srcPath, destPath, false);
    } else if (entry.isFile()) {
      fs.copyFileSync(srcPath, destPath);
    }
  }
}

function serveBomcadViewerPlugin(mode: string): Plugin {
  const middleware = createViewerStaticMiddleware();
  let outDir = path.resolve(__dirname, "dist");
  return {
    name: "bomcad-serve-local-viewer",
    configResolved(config) {
      outDir = path.resolve(config.root, config.build.outDir);
    },
    configureServer(server) {
      server.middlewares.use(middleware);
    },
    configurePreviewServer(server) {
      server.middlewares.use(middleware);
    },
    closeBundle() {
      if (!fs.existsSync(viewerDir)) return;
      const targetDir = path.join(outDir, "viewer");
      fs.rmSync(targetDir, { recursive: true, force: true });
      copyViewerDirectory(viewerDir, targetDir, true);
      fs.mkdirSync(path.join(outDir, "step"), { recursive: true });
      for (const [target, source] of stepFiles) {
        fs.copyFileSync(path.join(stepDir, source), path.join(outDir, "step", target));
      }
      if (mode === "desktop") {
        for (const name of readerFiles) {
          fs.copyFileSync(path.join(stepReaderDir, name), path.join(outDir, "step", name));
        }
      }
    },
  };
}

export default defineConfig(({ mode }) => ({
  base: basePath,
  plugins: [react(), serveBomcadViewerPlugin(mode)],
  server: {
    fs: { allow: [".", "../viewer", "../../docs/brand", "../../examples/ranch-monitor/cad", "../../crates/docs-pdf/fonts", "../../crates/samples/src/bike_shop.json", "../../crates/samples/src/service_board.json", "../../crates/samples/src/software_project.json"] },
    host: "127.0.0.1",
    port: 5173,
    strictPort: false,
    proxy: {
      "/api": {
        target: apiTarget,
        changeOrigin: false,
        ws: false,
      },
      "/cad": {
        target: apiTarget,
        changeOrigin: false,
      },
      "/viewer": {
        target: apiTarget,
        changeOrigin: false,
      },
    },
  },
  build: {
    outDir: "dist",
    sourcemap: false,
    target: "es2022",
    rollupOptions: {
      input: mode === "site" ? ["index.html", "public-workflow.html"] : undefined,
      output: {
        manualChunks: {
          "vendor-react": ["react", "react-dom"],
          "vendor-tanstack": ["@tanstack/react-query", "@tanstack/react-table"],
          "vendor-icons": ["lucide-react"],
        },
      },
    },
  },
}));
