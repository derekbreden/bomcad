#!/usr/bin/env node
// Captures the pictures of the app that bomcad.com shows (docs/images/app/) from the app as it is
// now: the five sample companies opened the way the desktop app opens them, light and dark, 1280
// wide and phone.
//
//   (cd web/app && npm run build) && cargo build -p bomcad
//   node web/app/scripts/capture-site-screens.mjs            # every picture
//   node web/app/scripts/capture-site-screens.mjs sales-mobile books-mobile   # only these
//
// Needs Google Chrome and python3 with Pillow. Runs one server and one browser at a time.

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const OUT = path.join(REPO, "docs/images/app");
const DIST = path.join(REPO, "web/app/dist");
const SERVER = path.join(REPO, "target/debug/bomcad");
const CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const PORT = 3597;
const only = new Set(process.argv.slice(2));
const wanted = (name) => only.size === 0 || only.has(name);

const DESKTOP = { width: 1280, height: 800 };
const PHONE = { width: 390, height: 844 };

function saveWebp(png, name, { maxWidth, crop } = {}) {
  const dest = path.join(OUT, `${name}.webp`);
  const script = `
import sys
from PIL import Image
im = Image.open(sys.argv[1])
crop = sys.argv[3]
if crop:
    box = [int(v) for v in crop.split(",")]
    im = im.crop((box[0], box[1], min(box[2], im.width), min(box[3], im.height)))
limit = int(sys.argv[4])
if im.width > limit:
    im = im.resize((limit, round(im.height * limit / im.width)), Image.Resampling.LANCZOS)
im.save(sys.argv[2], "WEBP", quality=90, method=6)
print(sys.argv[2], im.size)
`;
  process.stdout.write(
    execFileSync("python3", ["-c", script, png, dest, crop ? crop.join(",") : "", String(maxWidth)], {
      encoding: "utf8",
    }),
  );
  fs.rmSync(png);
}

async function startServer(workspace) {
  const proc = spawn(
    SERVER,
    ["serve", "--workspace", workspace, "--port", String(PORT), "--web-dir", DIST],
    { env: { PATH: "/usr/bin:/bin", HOME: workspace }, stdio: ["ignore", "pipe", "pipe"] },
  );
  const signIn = await new Promise((resolve, reject) => {
    let out = "";
    const timer = setTimeout(() => {
      proc.kill("SIGTERM");
      reject(new Error(`server did not start:\n${out}`));
    }, 20_000);
    const read = (chunk) => {
      out += chunk;
      const match = out.match(/(http:\/\/127\.0\.0\.1:\d+\/\?loopback_token=\S+)/);
      if (match) {
        clearTimeout(timer);
        resolve(match[1]);
      }
    };
    proc.stdout.on("data", read);
    proc.stderr.on("data", read);
    proc.on("exit", (code) => reject(new Error(`server exited ${code}:\n${out}`)));
  });
  return { proc, signIn, base: `http://127.0.0.1:${PORT}` };
}

const workspace = fs.mkdtempSync(path.join(os.tmpdir(), "bomcad-site-screens-"));
const { proc, signIn, base } = await startServer(workspace);
const browser = await chromium.launch({ executablePath: CHROME, headless: true });

try {
  // Every context signs in through the link the server prints, as the desktop app does at launch.
  const first = await browser.newContext({ viewport: DESKTOP, deviceScaleFactor: 2 });
  const firstPage = await first.newPage();
  await firstPage.goto(signIn, { waitUntil: "networkidle" });

  async function open(viewport, theme, route = "", tenant = "") {
    const context = await browser.newContext({
      viewport,
      deviceScaleFactor: 2,
      colorScheme: theme,
    });
    const page = await context.newPage();
    await page.goto(signIn, { waitUntil: "networkidle" });
    const query = new URLSearchParams({ theme, ...(tenant ? { tenant } : {}) });
    await page.goto(`${base}/?${query}${route ? `#${route}` : ""}`, { waitUntil: "networkidle" });
    await page.waitForTimeout(900);
    return { context, page };
  }

  async function shoot(name, viewport, route, tenant, { crop, settle = 0, before } = {}) {
    for (const theme of ["light", "dark"]) {
      const file = `${name}-${theme}`;
      if (!wanted(name) && !wanted(file)) continue;
      const { context, page } = await open(viewport, theme, route, tenant);
      if (before) await before(page);
      if (settle) await page.waitForTimeout(settle);
      await page.evaluate(() => document.querySelectorAll(".toast-stack").forEach((el) => el.remove()));
      const png = path.join(workspace, `${file}.png`);
      await page.screenshot({ path: png });
      saveWebp(png, file, { maxWidth: viewport === PHONE ? 780 : 1600, crop });
      await context.close();
    }
  }

  const slugs = {};
  for (const profile of ["hardware_d2c", "ag_farm", "cnc_job_shop", "local_service", "enterprise_mfg"]) {
    const res = await firstPage.request.post(`${base}/api/tenants/seed-sample`, { data: { profile } });
    if (!res.ok()) throw new Error(`seed ${profile}: ${res.status()} ${await res.text()}`);
    const body = await res.json();
    slugs[profile] = body.data?.tenant?.slug ?? body.data?.slug ?? body.tenant?.slug ?? body.slug;
  }
  console.log("companies", slugs);

  const sunpulse = slugs.hardware_d2c;
  const cedarRidge = slugs.ag_farm;
  const redstone = slugs.cnc_job_shop;
  const sparkline = slugs.local_service;
  const midwest = slugs.enterprise_mfg;

  await shoot("eng-3d-studio", DESKTOP, "engineering/parts", sunpulse, { settle: 1500 });
  await shoot("eng-3d-studio-mobile", PHONE, "engineering/parts", sunpulse, { settle: 1500 });

  await shoot("books-checkbook", DESKTOP, "books/checkbook", cedarRidge);
  const farmStatement = {
    before: (page) => page.getByTestId("schedule-f-hide-empty-btn").click(),
  };
  await shoot("books-reports", DESKTOP, "books/reports", cedarRidge, farmStatement);
  await shoot("books-reports-mobile", PHONE, "books/reports", cedarRidge, farmStatement);
  await shoot("books-mobile", PHONE, "books/checkbook", cedarRidge);

  await shoot("ops-planning", DESKTOP, "operations/planning", midwest);
  await shoot("ops-planning-mobile", PHONE, "operations/planning", midwest);
  await shoot("ops-inventory", DESKTOP, "operations/inventory", midwest);
  await shoot("ops-inventory-mobile", PHONE, "operations/inventory", midwest);
  const northstar = async (page) => {
    const row = page.getByTestId("so-row-SO-MH-8001");
    await (await row.isVisible() ? row : page.getByTestId("so-mobile-card-SO-MH-8001")).click();
    await page.getByTestId("sales-order-detail-panel").waitFor();
  };
  await shoot("sales-orders", DESKTOP, "operations/sales", midwest, { before: northstar, settle: 500 });
  await shoot("sales-mobile", PHONE, "operations/sales", midwest, { before: northstar, settle: 500 });
  const configure = {
    settle: 1500,
    before: (page) => page.getByTestId("sales-tab-configurator").click(),
  };
  await shoot("sales-configurator", DESKTOP, "operations/sales", midwest, configure);
  await shoot("sales-configurator-mobile", PHONE, "operations/sales", midwest, configure);

  const api = async (method, url, data) => {
    const res = await firstPage.request.fetch(`${base}/api/tenants/${midwest}${url}`, { method, data });
    if (!res.ok()) throw new Error(`${method} ${url}: ${res.status()} ${await res.text()}`);
    const body = await res.json();
    return body.data ?? body;
  };

  if (!only.size || [...only].some((name) => name.startsWith("engineering-change"))) {
    await api("POST", "/master/items", {
      company: "MH01", id: "MHC-PORT-KIT", sku: "MHC-PORT-KIT", name: "Port protection kit",
      kind: "purchased", base_unit: "ea", standard_unit_cost_6dp: "2.50", default_sell_price: "0",
      plant_mrp: { P100: { lead_time_days: 4 } },
    });
    await api("POST", "/ecm/ecos", {
      company: "MH01", eco_id: "ECO-MH-0042", part_id: "MHC-VALVE-ASSY", from_rev: "A", to_rev: "B",
      title: "Protect the valve ports in transit", process_kind: "assembly",
      reason: "Northstar needs each valve delivered with a port protection kit.",
      bom_changes: [{ action: "add", part_id: "MHC-PORT-KIT", qty_per: "1", unit: "ea" }],
    });
    const impact = async (page) => {
      await page.getByTestId("eco-row-ECO-MH-0042").click();
      const section = page.getByTestId("eco-special-order-impact-section");
      await section.getByText("SO-MH-8001").first().waitFor();
      await section.evaluate((el) => el.scrollIntoView({ block: "center" }));
    };
    await shoot("engineering-change", DESKTOP, "engineering/eco", midwest, { before: impact, settle: 300 });
    await shoot("engineering-change-mobile", PHONE, "engineering/eco", midwest, { before: impact, settle: 300 });
  }

  // The sample company starts with no issue projects; the board picture shows one in use,
  // made through the same requests the Issues screen sends.
  if (!only.size || [...only].some((name) => name.startsWith("issues-board"))) {
    await api("POST", "/issues/projects", {
      key: "VALVE",
      name: "Proportional valve Rev B",
      company: "MH01",
      board_kind: "scrum",
      workflow_preset: "engineering_quality",
    });
    const sprint = await api("POST", "/issues/projects/VALVE/sprints", {
      name: "Rev B release",
      goal: "Coil and seal checks",
      start_date: "2026-12-08",
      end_date: "2026-12-22",
    });
    await api("POST", `/issues/projects/VALVE/sprints/${sprint.id}/start`, {});
    const work = [
      ["Verify 24 VDC coil temperature rise at 65 °C ambient", "bug", "high", 3, "triage"],
      ["Add O-ring groove tolerance to the Rev B drawing", "task", "medium", 2, "triage"],
      ["Spool bore runout on P100 lot 2026-11", "bug", "highest", 5, "investigating"],
      ["Viton seal lead time from the supplier", "task", "high", 2, "investigating"],
      ["Chamfer the manifold edge for burr relief", "story", "medium", 3, "in_design"],
      ["Safety stock for MHC-CAST-01 across plants", "task", "medium", 2, "in_design"],
      ["50,000-cycle pressure endurance report", "task", "high", 2, "verification"],
    ];
    for (const [title, issue_type, priority, story_points, status] of work) {
      const { issue } = await api("POST", "/issues", {
        project_key: "VALVE",
        title,
        issue_type,
        priority,
        story_points,
        sprint_id: sprint.id,
      });
      let version = issue.version;
      for (const step of ["investigating", "in_design", "verification"]) {
        if (status === "triage") break;
        const moved = await api("POST", `/issues/${issue.key}/transition`, {
          expected_version: version,
          to_status: step,
        });
        version = moved.issue.version;
        if (step === status) break;
      }
    }
  }
  await shoot("issues-board", DESKTOP, "operations/issues", midwest);
  await shoot("issues-board-mobile", PHONE, "operations/issues", midwest, {
    before: (page) => page.getByTestId("issues-tab-backlog").click(),
    settle: 400,
  });

  const inspectionPlans = async (page) => {
    await page.getByTestId("quality-tab-plans-gauges").click();
  };
  await shoot("example-redstone", DESKTOP, "operations/quality", redstone, { before: inspectionPlans });
  await shoot("example-redstone-mobile", PHONE, "operations/quality", redstone, { before: inspectionPlans });
  await shoot("example-sparkline", DESKTOP, "books/money-in", sparkline);
  await shoot("example-sparkline-mobile", PHONE, "books/money-in", sparkline);

  await first.close();
} finally {
  await browser.close();
  proc.kill("SIGTERM");
  fs.rmSync(workspace, { recursive: true, force: true });
}
