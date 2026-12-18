import { execFileSync } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";

const WEB_APP_DIR = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../..");

/** Builds the web app as it is now for the live walks, unless `BOMCAD_TEST_WEB` names a build. */
export default function buildCurrentWebApp() {
  if (process.env.BOMCAD_TEST_WEB) return;
  const outDir = fs.mkdtempSync(path.join(os.tmpdir(), "bomcad-live-web-"));
  execFileSync(path.join(WEB_APP_DIR, "node_modules", ".bin", "vite"),
    ["build", "--logLevel", "error", "--outDir", outDir, "--emptyOutDir"],
    { cwd: WEB_APP_DIR, stdio: "inherit" });
  process.env.BOMCAD_TEST_WEB = outDir;
  return () => fs.rmSync(outDir, { recursive: true, force: true });
}
