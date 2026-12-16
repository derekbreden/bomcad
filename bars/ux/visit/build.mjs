import { execFile, execFileSync } from "node:child_process";
import { promisify } from "node:util";
import { createHash } from "node:crypto";
import { closeSync, constants, copyFileSync, cpSync, existsSync, lstatSync, mkdirSync, openSync, readFileSync, readdirSync,
  readSync, realpathSync, renameSync, rmSync, statSync, symlinkSync, writeFileSync } from "node:fs";
import { join, resolve } from "node:path";

export const root = resolve(import.meta.dirname, "../../..");
const execute = promisify(execFile);
const shell = "desktop/tauri/src-tauri";
const reader = "step/node_modules/occt-import-js/dist";
const config = JSON.parse(readFileSync(join(root, shell, "tauri.conf.json")));
const env = { ...process.env, PATH: process.env.PATH + ":/opt/homebrew/opt/rustup/bin" };
const target = resolve(process.env.CARGO_TARGET_DIR || join(root, "target"));
const native = join(target, "visit-mac");

function run(program, args, cwd = root, extra = {}) {
  return execFileSync(program, args, { cwd, env: { ...env, ...extra }, encoding: "utf8",
    stdio: ["ignore", "pipe", "inherit"] }).trim();
}

export function digest(...paths) {
  const hash = createHash("sha256");
  const buffer = Buffer.allocUnsafe(1024 * 1024);
  function add(path, name) {
    const stat = statSync(path);
    if (stat.isDirectory()) {
      for (const entry of readdirSync(path).sort()) {
        if (entry !== ".DS_Store") add(join(path, entry), join(name, entry));
      }
    } else {
      hash.update(JSON.stringify([name, stat.size]));
      const fd = openSync(path, "r");
      try {
        let size;
        while ((size = readSync(fd, buffer))) hash.update(buffer.subarray(0, size));
      } finally {
        closeSync(fd);
      }
    }
  }
  paths.forEach((path, i) => add(resolve(root, path), String(i)));
  return hash.digest("hex");
}

async function desktop(dir, dist, engine, build, elapsed) {
  const object = join(dir, "screen.o");
  run("clang", ["-fobjc-arc", "-c", join(import.meta.dirname, "screen.m"), "-o", object]);
  const settings = { identifier: "com.bomcad.visits", bundle: { externalBin: [], resources: [] },
    build: { frontendDist: dist },
    app: { windows: [{ ...config.app.windows[0], visible: false, focus: false }] } };
  await execute("cargo", ["rustc", "--locked", "-q", "-j", "3", "--target-dir", native,
    "--manifest-path", shell + "/Cargo.toml", "--features", "tauri/custom-protocol",
    "--", "-C", "link-arg=" + object], { cwd: root, env:
    { ...env, TAURI_CONFIG: JSON.stringify(settings), CARGO_PROFILE_DEV_DEBUG: "0" } });
  build.shellMs = elapsed();
  const scene = join(native, "debug/bomcad-desktop");
  const input = join(import.meta.dirname, "input.js");
  const assets = ["convert.cjs", "import.mjs", "jsc.js", "NOTICE.txt"].map(name => join(root, "step", name));
  for (const name of ["occt-import-js.js", "occt-import-js.wasm", "license.occt.txt", "license.occt-import-js.txt"])
    assets.push(join(root, reader, name));
  const image = join(dir, build.filename);
  const disk = join(dir, "disk");
  const contents = join(disk, "Bomcad.app/Contents");
  const resources = join(contents, "Resources");
  const bin = join(contents, "MacOS");
  mkdirSync(bin, { recursive: true });
  mkdirSync(join(resources, "resources/step"), { recursive: true });
  copyFileSync(scene, join(bin, "bomcad-desktop"), constants.COPYFILE_FICLONE);
  copyFileSync(engine, join(bin, "bomcad"), constants.COPYFILE_FICLONE);
  for (const file of assets) copyFileSync(file, join(resources, "resources/step", file.split("/").pop()));
  copyFileSync(input, join(resources, "input.js"));
  copyFileSync(join(root, shell, "icons/icon.icns"), join(resources, "icon.icns"));
  writeFileSync(join(contents, "Info.plist"), `<?xml version="1.0" encoding="UTF-8"?>
<plist version="1.0"><dict>
<key>CFBundleExecutable</key><string>bomcad-desktop</string>
<key>CFBundleIdentifier</key><string>${settings.identifier}</string>
<key>CFBundleName</key><string>Bomcad</string>
<key>CFBundleVersion</key><string>${config.version}</string>
<key>CFBundleIconFile</key><string>icon.icns</string>
<key>CFBundlePackageType</key><string>APPL</string>
<key>LSUIElement</key><true/>
</dict></plist>`);
  run("codesign", ["--force", "--sign", "-", join(disk, "Bomcad.app")]);
  symlinkSync("/Applications", join(disk, "Applications"));
  build.signMs = elapsed();
  await execute("hdiutil", ["create", "-quiet", "-format", "UDRO", "-fs", "HFS+", "-volname",
    "Bomcad", "-srcfolder", disk, image]);
  rmSync(disk, { recursive: true, force: true });
}

export async function prepare(dir, mac = true, onSite, phone = false, pinnedSite) {
  const start = performance.now();
  const elapsed = () => Math.round(performance.now() - start);
  const app = join(dir, "app");
  const site = join(dir, "site");
  if (pinnedSite) {
    const source = realpathSync(pinnedSite);
    if (!statSync(source).isDirectory() || !existsSync(join(source, "index.html"))
      || !existsSync(join(source, "try", "index.html"))) {
      throw Error("Choose the staged site root containing the homepage and browser trial.");
    }
    cpSync(source, site, { recursive: true, mode: constants.COPYFILE_FICLONE, filter: path => {
      const entry = lstatSync(path);
      if (!entry.isDirectory() && !entry.isFile()) throw Error("The staged site includes an entry that is not a regular file or directory.");
      return true;
    } });
    const siteDigest = digest(site);
    if (siteDigest !== digest(source)) throw Error("The staged site changed while it was being copied.");
    const appDigest = digest(join(site, "try"));
    const readyMs = elapsed();
    const build = { mode: "Browser", pinned: true, site: siteDigest, app: appDigest, browseMs: readyMs, readyMs };
    writeFileSync(join(dir, "build.json"), JSON.stringify(build));
    onSite?.(build);
    return build;
  }
  const engine = join(dir, "bomcad");
  const build = { commit: run("git", ["rev-parse", "HEAD"]), mode: phone ? "Browser" : mac ? "Mac" : "Preview" };
  if (!phone) build.engineTarget = existsSync(join(target, "debug/build"));
  if (!phone && mac) build.shellTarget = existsSync(join(native, "debug/build"));
  const compile = async (cmd, args, cwd = root) => execute(cmd, args, { env, cwd, maxBuffer: 8_000_000 });
  const frontend = [
    compile("python3", ["scripts/build-site.py", "--output", site])
      .then(() => { build.siteMs = elapsed(); }),
    compile("node_modules/.bin/vite", ["build", "--mode", "site", "--minify", "false", "--logLevel", "error",
      "--outDir", app, "--emptyOutDir"], join(root, "web/app"))
      .then(() => { build.webMs = elapsed(); }),
  ];
  const tasks = [...frontend];
  if (!phone) {
    tasks.push(compile("cargo", ["build", "-p", "bomcad", "--locked", "-j", "3", "--target-dir", target])
      .then(() => {
        copyFileSync(join(target, "debug/bomcad"), engine, constants.COPYFILE_FICLONE);
        build.engineMs = elapsed();
      }));
  }
  const builds = Promise.allSettled(tasks);
  try {
    await Promise.all(frontend);
    run("python3", ["scripts/stage-browser-app.py", join(site, "try"), app]);
    build.browseMs = elapsed();
    if (phone) {
      build.site = digest(site);
      build.app = digest(app);
      build.readyMs = elapsed();
    } else {
      build.filename = mac ? "Bomcad-mac.dmg" : "Bomcad-mac.zip";
      if (!mac) build.launch = "browser";
    }
    writeFileSync(join(dir, "build.json"), JSON.stringify(build));
    onSite?.(build);
  } finally {
    const failed = (await builds).find(job => job.status === "rejected");
    if (failed) throw failed.reason;
  }
  if (phone) return build;
  const file = join(dir, build.filename);
  if (mac) await desktop(dir, app, engine, build, elapsed);
  else run("zip", ["-qr0", file, "."], app);
  build.site = digest(site);
  build.app = digest(app);
  build.image = digest(file);
  build.engine = digest(engine);
  build.readyMs = elapsed();
  writeFileSync(join(dir, "ready.json"), JSON.stringify(build, null, 2));
  renameSync(join(dir, "ready.json"), join(dir, "build.json"));
  return build;
}
