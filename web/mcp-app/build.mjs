import { build } from "esbuild";
import fs from "node:fs";
import path from "node:path";
import { fileURLToPath } from "node:url";

const here = path.dirname(fileURLToPath(import.meta.url));
const outDir = path.join(here, "dist");
fs.mkdirSync(outDir, { recursive: true });

const result = await build({
  entryPoints: [path.join(here, "main.js")],
  bundle: true,
  minify: true,
  format: "esm",
  target: ["es2022"],
  write: false,
  logLevel: "info",
});

const js = result.outputFiles[0].text.replace(/<\/script/gi, "<\\/script");
const template = fs.readFileSync(path.join(here, "index.html"), "utf8");
const marker = "<!--__BUNDLE__-->";
if (!template.includes(marker)) {
  throw new Error(`Missing ${marker} in index.html`);
}
const html = template.replace(marker, () => `<script type="module">\n${js}\n</script>`);
const outPath = path.join(outDir, "viewer.html");
fs.writeFileSync(outPath, html, "utf8");

const kb = (Buffer.byteLength(html, "utf8") / 1024).toFixed(1);
console.log(`Built ${path.relative(process.cwd(), outPath)} (${kb} KB)`);
