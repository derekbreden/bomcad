#!/usr/bin/env node
// Captures the pictures of the app that bomcad.com shows (docs/images/app/) from the app as it is
// now: the five sample companies opened the way the desktop app opens them, light and dark, 1280
// wide and phone.
//
//   (cd web/app && npm run build) && cargo build -p bomcad
//   node web/app/scripts/capture-site-screens.mjs            # every picture
//   node web/app/scripts/capture-site-screens.mjs sales-orders books-checkbook   # only these
//
// Needs Google Chrome and python3 with Pillow. The STEP shot also needs (cd step && npm ci).

import { execFileSync, spawn } from "node:child_process";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { fileURLToPath } from "node:url";
import { chromium } from "playwright";

const REPO = path.resolve(path.dirname(fileURLToPath(import.meta.url)), "../../..");
const OUT = process.env.SCREENS_DIR ?? path.join(REPO, "docs/images/app");
const DIST = process.env.WEB_DIR ?? path.join(REPO, "web/app/dist");
if (!fs.existsSync(path.join(DIST, "index.html"))) {
  throw new Error(`No web app is built at ${DIST}. Run (cd web/app && npm run build) first, or set WEB_DIR.`);
}
const SERVER = process.env.BOMCAD_BIN ?? path.join(REPO, "target/debug/bomcad");
const CHROME = "/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const PORT = Number(process.env.PORT ?? 3597);
fs.mkdirSync(OUT, { recursive: true });
const only = new Set(process.argv.slice(2));
const wanted = (name) => only.size === 0 || only.has(name);

const DESKTOP = { width: 1280, height: 800 };
const PHONE = { width: 390, height: 844 };

function saveWebp(png, name, maxWidth) {
  const dest = path.join(OUT, `${name}.webp`);
  const script = `
import sys
from PIL import Image
im = Image.open(sys.argv[1])
limit = int(sys.argv[3])
if im.width > limit:
    im = im.resize((limit, round(im.height * limit / im.width)), Image.Resampling.LANCZOS)
im.save(sys.argv[2], "WEBP", quality=90, method=6)
print(sys.argv[2], im.size)
`;
  process.stdout.write(
    execFileSync("python3", ["-c", script, png, dest, String(maxWidth)], {
      encoding: "utf8",
    }),
  );
  fs.rmSync(png);
}

async function startServer(workspace) {
  let web = DIST;
  if (!only.size || [...only].some((name) => /^(builds-|cad-|cash-|farm-mixed-|eng-3d-studio|change|clearance|capital|season)/.test(name))) {
    web = path.join(workspace, "web");
    fs.cpSync(DIST, web, { recursive: true });
    execFileSync("python3", ["scripts/stage-browser-app.py", path.join(web, "try"), DIST], { cwd: REPO });
  }
  const proc = spawn(
    SERVER,
    ["serve", "--workspace", workspace, "--port", String(PORT), "--web-dir", web],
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
  const first = await browser.newContext({ viewport: DESKTOP, deviceScaleFactor: 2 });
  const firstPage = await first.newPage();
  await firstPage.goto(signIn, { waitUntil: "networkidle" });

  const profile = await firstPage.request.patch(`${base}/api/auth/me`, { data: { display_name: "Sam Rivera" } });
  if (!profile.ok()) throw new Error(`sample owner: ${profile.status()}`);
  const storageState = await first.storageState();
  await firstPage.close();

  async function open(viewport, theme, route, tenant, studio) {
    const context = await browser.newContext({
      viewport,
      deviceScaleFactor: 2,
      colorScheme: theme,
      storageState,
    });
    const page = await context.newPage();
    const query = new URLSearchParams({ theme, ...(studio ? { studio } : { tenant }) });
    if (route === "engineering/materials?tab=builds") query.set("start", "builds");
    await page.goto(`${base}/${studio ? "try/" : ""}?${query}#${route}`, { waitUntil: "networkidle" });
    page.setDefaultTimeout(15_000);
    await page.waitForTimeout(500);
    return { context, page };
  }

  async function capture(page, viewport, file) {
    await page.screenshot({
      path: path.join(workspace, `${file}.png`),
      animations: "disabled",
      style: ".toast-stack { visibility: hidden !important }",
    });
    saveWebp(path.join(workspace, `${file}.png`), file, viewport === PHONE ? 780 : 1600);
  }

  async function shoot(name, viewport, route, tenant, { settle = 0, before, studio } = {}) {
    for (const theme of ["light", "dark"]) {
      const file = `${name}-${theme}`;
      if (!wanted(name) && !wanted(file) && !wanted(name.replace(/-mobile$/, ""))) continue;
      const { context, page } = await open(viewport, theme, route, tenant, studio);
      if (before) await before(page);
      if (settle) await page.waitForTimeout(settle);
      await capture(page, viewport, file);
      await context.close();
    }
  }

  async function seedSample(profile, slug) {
    const res = await first.request.post(`${base}/api/tenants/seed-sample`, { data: { profile, slug } });
    if (!res.ok()) throw new Error(`seed ${profile}: ${res.status()} ${await res.text()}`);
    const body = await res.json();
    return body.data?.tenant?.slug ?? body.data?.slug ?? body.tenant?.slug ?? body.slug;
  }

  const slugs = {};
  for (const profile of ["hardware_d2c", "ag_farm", "cnc_job_shop", "local_service", "enterprise_mfg", "smb_general"]) {
    slugs[profile] = await seedSample(profile);
  }
  console.log("companies", slugs);

  const sunpulse = slugs.hardware_d2c;
  const cedarRidge = slugs.ag_farm;
  const redstone = slugs.cnc_job_shop;
  const sparkline = slugs.local_service;
  const midwest = slugs.enterprise_mfg;

  async function pair(name, route, tenant, options = {}) {
    await shoot(name, DESKTOP, route, tenant, options);
    await shoot(`${name}-mobile`, PHONE, route, tenant, options);
  }

  async function sequence(names, route, tenant, studio, run) {
    for (const viewport of [DESKTOP, PHONE]) {
      for (const theme of ["light", "dark"]) {
        const device = viewport === PHONE ? "-mobile" : "";
        const suffix = `${device}-${theme}`;
        const needs = name => wanted(name) || wanted(name + device) || wanted(name + suffix);
        if (!names.some(needs)) continue;
        const { context, page } = await open(viewport, theme, route, tenant, studio);
        const record = async name => {
          if (!needs(name)) return;
          await page.waitForTimeout(300);
          await capture(page, viewport, name + suffix);
        };
        await run(page, record, viewport);
        await context.close();
      }
    }
  }

  await pair("jobs", "work/jobs", sparkline);
  await pair("work-calendar", "work/jobs", sparkline, {
    before: (page) => page.getByRole("button", { name: "Calendar", exact: true }).click(),
    settle: 350,
  });
  await pair("jobs-ready", "work/jobs", sparkline, {
    before: (page) => page.getByRole("button", { name: "To invoice" }).click(),
    settle: 300,
  });
  await sequence(["season", "season-pause", "season-week", "season-move", "season-route", "season-customer"],
    "work/jobs?tab=recurring", null, "tickets", async (page, record) => {
      const click = name => page.getByRole("button", { name, exact: true }).click();
      const openSeason = () => page.locator(".work-queue .work-entry").filter({ hasText: "Henderson" }).click();
      const stops = page.locator(".season-stop");
      const drawer = page.getByRole("dialog");
      await openSeason();
      await stops.first().waitFor();
      await record("season");
      await click("Change visits");
      await drawer.locator("select").selectOption("skip");
      await drawer.getByRole("checkbox").nth(2).check();
      await drawer.getByLabel(/Reason/).fill("Family away that week");
      await record("season-pause");
      await click("Skip 1 visit");
      await drawer.waitFor({state:"hidden"});
      await stops.first().click();
      await click("Calendar");
      await page.getByRole("button", { name: /Week list ·/ }).click();
      await drawer.getByText(/Henderson/).first().waitFor();
      await record("season-week");
      await click("Back to calendar");
      await page.getByLabel("Filter by crew").selectOption("North crew");
      await click("Select scheduled visits");
      await record("season-move");
      await click("Move 1 visit");
      await page.getByText(/Moved 1 visit to/).waitFor();
      await click("Weekly route");
      await drawer.getByText(/Moved from/).first().waitFor();
      await record("season-route");
      await drawer.getByRole("button", {name:"Close",exact:true}).click();
      await click("Recurring visits");
      await openSeason();
      await click("Customer copy");
      await drawer.getByText(/Moved from/).first().waitFor();
      await record("season-customer");
    });
  const fieldService = "work/issues?project=SITE";
  await pair("work-issues", fieldService, sparkline);
  await pair("work-project", "work/projects/SITE", sparkline);
  await pair("work-ticket", fieldService, sparkline, {
    before: (page) => page.getByText("Side gate locked", { exact: true }).first().click(),
    settle: 500,
  });
  await pair("support", "work/issues?project=SUP", sparkline, {
    before: page => page.getByText("SUP-1", { exact: true }).first().waitFor(),
  });
  await pair("support-delivery", "work/issues/SUP-1?project=SUP", sparkline, {
    before: page => page.getByTestId("issue-detail-drawer").waitFor(),
  });
  await sequence(["capital", "capital-decision", "capital-comparison", "capital-budget", "capital-signed"],
    "work/issues?project=CAP", null, "tickets", async (page, record) => {
      const drawer = page.getByTestId("issue-detail-drawer");
      const button = name => drawer.getByRole("button", { name, exact: true });
      const confirm = drawer.getByTestId("issue-transition-confirm-btn");
      const reason = drawer.locator("form textarea").first();
      async function sign(action, note) {
        await button(action).click();
        await reason.fill(note);
        await confirm.click();
        await confirm.waitFor({ state: "hidden" });
      }

      const lift = page.getByTestId("issue-card-CAP-1");
      await lift.waitFor();
      await record("capital");
      await lift.click();
      await button("Approve purchase").waitFor();
      await record("capital-decision");
      await sign("Approve purchase", "Truck 6 is booked Monday. Defer the trailer.");
      await button("Compare revised quote").click();
      await drawer.getByLabel("Reason for reopening (internal)").fill("Review onsite installation and the two-year warranty.");
      await record("capital-comparison");
      await button("Withdraw approval").click();
      await button("Save changes").click();
      await sign("Submit request", "Keep the Friday slot and add the warranty.");
      await button("Verify budget").click();
      await drawer.getByText(/5,000.00 available in Fleet equipment/).waitFor();
      await reason.fill("Checked the fleet account after the van repair.");
      await confirm.scrollIntoViewIfNeeded();
      await record("capital-budget");
      await confirm.click();
      await confirm.waitFor({ state: "hidden" });
      await sign("Approve purchase", "Onsite work keeps the truck on its route.");
      await button("Download approval").scrollIntoViewIfNeeded();
      await record("capital-signed");
    });
  const software = "work/issues?project=APP";
  const duplicate = (page) => page.getByText("Oakridge sees two copies of one photo", { exact: true }).first();
  await pair("software-board", software, sparkline, {
    before: (page) => duplicate(page).waitFor(),
    settle: 350,
  });
  await pair("software-duplicate", software, sparkline, {
    before: async (page) => {
      await duplicate(page).click();
      await page.getByTestId("issue-detail-drawer").getByText("APP-1", { exact: true }).first().waitFor();
    },
    settle: 450,
  });
  await pair("software-investigation", software, sparkline, {
    before: async (page) => {
      await duplicate(page).click();
      const detail = page.getByTestId("issue-detail-drawer");
      await detail.getByText("APP-1", { exact: true }).first().click();
      await detail.getByText(/I reproduced this on Android/).first().waitFor();
    },
    settle: 450,
  });
  await pair("software-backlog", software, sparkline, {
    before: async (page) => {
      await duplicate(page).waitFor();
      await page.getByRole("tab", { name: "Backlog" }).click();
      await page.getByText("Search visit history by street", { exact: true }).first().waitFor();
    },
    settle: 350,
  });
  await pair("quotes", "operations/quotes", midwest);
  const draft = async (page) => {
    await page.getByTestId("quote-from-inquiry").click();
    await page.getByRole("button", { name: "Use example" }).click();
    await page.getByRole("button", { name: "Review items" }).click();
    await page.getByTestId("quote-item-0").waitFor();
  };
  await pair("quote-draft", "operations/quotes", midwest, { before: draft, settle: 750 });
  await pair("quote-review", "operations/quotes", midwest, {
    before: async (page) => {
      await draft(page);
      await page.getByTestId("save-standard-quote-btn").click();
      await page.locator('[data-testid^="quote-review-"]').first().waitFor();
    },
    settle: 500,
  });
  const assembly = async (page, quantity) => {
    await page.getByLabel("Assembly", { exact: true }).selectOption("BOM-SP-UNIT-01");
    await page.getByLabel("Build quantity", { exact: true }).fill(String(quantity));
    await page.getByLabel("Build quantity", { exact: true }).blur();
    await page.getByTestId("bom-explosion-table").getByText("SP-PCBA-01").first().waitFor();
  };
  const study = async (page) => {
    await page.getByLabel("Study batch").fill("20");
    await page.getByLabel("Proposed quantity", { exact: true }).fill("2");
    await page.getByText(/930\.00/).first().waitFor();
  };
  await pair("change", "engineering/materials?tab=change", null, { studio: "bom", before: study });
  await pair("clearance", "engineering/materials?tab=change", null, {
    studio: "bom",
    before: async page => {
      await study(page);
      await page.getByRole("button", { name: "Check clearance" }).click();
      await page.getByText("4 mm clear", { exact: true }).waitFor();
      await page.locator(".study-model").evaluate(model => model.scrollIntoView({ block: "center" }));
    },
    settle: 500,
  });
  for (const viewport of [DESKTOP, PHONE]) {
    for (const theme of ["light", "dark"]) {
      const suffix = `${viewport === PHONE ? "-mobile" : ""}-${theme}`;
      const needs = name => wanted(name) || wanted(name + suffix);
      if (!["change-price", "change-review", "change-build", "change-cost", "change-margin"].some(needs)) continue;
      const { context, page } = await open(viewport, theme, "engineering/materials?tab=change", null, "bom");
      const click = name => page.getByRole("button", { name, exact: true }).click();
      const record = async (name, area) => {
        if (!needs(name)) return;
        await area.evaluate(el => el.scrollIntoView({ block: "center", behavior: "instant" }));
        await capture(page, viewport, name + suffix);
      };
      await study(page);
      await click("Check clearance");
      await page.getByText("4 mm clear", { exact: true }).waitFor();
      await click("Close model");
      await page.getByLabel("Unit price", { exact: true }).fill("150.00");
      await page.getByLabel("Reason for the change").fill("Check the second enclosure on the clamp.");
      await page.getByLabel("Customer description").fill("Ranch water monitor with two sealed telemetry cores");
      await click("Draft quote");
      await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
      await record("change-price", page.getByTestId("quote-price-0"));
      await page.getByTestId("save-standard-quote-btn").click();
      await click("Record as sent");
      await click("I sent this quote");
      await click("Record acceptance");
      await page.getByLabel("Customer reference or PO").fill("HPR-834");
      await click("Customer accepted");
      await click("Send for verification");
      const confirm = page.getByTestId("issue-transition-confirm-btn");
      for (const [action, note] of [
        ["Record verification", "Checked both enclosures on the clamp at 80 mm centers."],
        ["Approve revision", "Release the twenty monitors to production."],
      ]) {
        await click(action);
        await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(note);
        await confirm.click();
        await confirm.waitFor({ state: "hidden" });
      }
      const review = page.getByRole("region", { name: "Engineering review" });
      await review.getByText(/Revision approved/).first().waitFor();
      await record("change-review", review);
      await click("Return to quote");
      await click("Create order");
      await page.locator('button[form="award-quote-form"]').click();
      const build = page.getByRole("region", { name: "Build for this order" });
      await build.getByLabel("Unit cost").fill("30");
      await record("change-build", build);
      await click("Receive 37");
      await click("Build 20 units");
      await build.getByText(/20 units built/).waitFor();
      await click("Trace material costs");
      const costs = build.getByRole("region", { name: "Material costs" });
      await costs.getByText("−$117.00", { exact: true }).waitFor();
      await record("change-cost", costs);
      await click("Hide material costs");
      await click("Ship order");
      await click("Confirm shipment");
      const margin = page.getByRole("region", { name: "Order margin" });
      await margin.getByText(/1,062\.00/).first().waitFor();
      await build.getByText(/20 units built/).waitFor();
      const toggle = margin.locator(".om-heading");
      if (await toggle.getAttribute("aria-expanded") === "false") await toggle.click();
      await record("change-margin", margin);
      await context.close();
    }
  }
  await sequence(["builds-stock", "builds-rush", "builds-whole", "builds-delivery"],
    "engineering/materials?tab=builds", null, "bom", async (page, record) => {
      await page.locator(".build-queue").waitFor();
      await record("builds-stock");
      await page.getByRole("button", { name: "Move Emergency repair up" }).click();
      await record("builds-rush");
      await page.getByLabel("Allow partial builds").uncheck();
      await record("builds-whole");
      await page.getByRole("button", { name: "Try receipt" }).click();
      await record("builds-delivery");
    });
  await pair("assembly", "engineering/materials", sunpulse, { before: (page) => assembly(page, 1) });
  await pair("assembly-run", "engineering/materials", sunpulse, { before: (page) => assembly(page, 50) });
  await pair("assembly-uses", "engineering/materials", sunpulse, {
    before: async (page) => {
      await assembly(page, 1);
      const row = page.getByRole("row").filter({ hasText: "SP-PCBA-01" }).first();
      await row.getByText("Where used", { exact: true }).click();
      await page.getByTestId("where-used-results-table").waitFor();
    },
    settle: 400,
  });
  await pair("books-deposit", "books/banking", cedarRidge, {
    before: async (page) => {
      await page.getByTestId("checkbook-record-deposit-btn").click();
      await page.locator("#cb-dep-from").fill("Oak Valley Grain");
      await page.locator("#cb-dep-ref").fill("DEP-127");
      await page.locator("#cb-dep-amt-0").fill("425.00");
      await page.locator("#cb-dep-ent-0").fill("corn");
      await page.locator("#cb-dep-ent-0").blur();
    },
    settle: 300,
  });
  if (!only.size || [...only].some(name => /^books-(reconcile|matched-check)(?:-|$)/.test(name))) {
    const orchardBank = await seedSample("ag_farm", "orchard-bank-example");
    const bankOp = async (operation, data) => {
      const response = await first.request.post(`${base}/api/tenants/${orchardBank}/books/op/books.${operation}`, { data });
      if (!response.ok()) throw new Error(`${operation}: ${response.status()} ${await response.text()}`);
    };
    for (const [number, payee] of [["1425", "Pine Mill Feed"], ["1426", "County Feed Co-op"]]) {
      await bankOp("checks.write", {
        issue_method: "handwritten", bank_account_code: "1100", check_number: number,
        payee_name: payee, date: "2026-12-16", lines: [{ account_code: "6160", amount: "127.40" }],
      });
    }
    await bankOp("statements.import", {
      account_code: "1100", format: "csv", source_label: "December statement.csv",
      raw_content: "Date,Description,Amount,Check Number\n2026-12-16,Check 1425,-127.40,1425\n",
    });
    await sequence(["books-reconcile", "books-matched-check"], "books/banking", orchardBank, null,
      async (page, record) => {
        await page.getByTestId("tab-bank-feed-recon").click();
        const line = page.getByRole("row").filter({ hasText: "Check 1425" });
        await line.getByRole("button", { name: "Match", exact: true }).click();
        const choices = page.getByRole("radiogroup", { name: "Entries with the same amount" });
        await choices.getByText(/same check number and amount/i).waitFor();
        const other = choices.getByRole("radio", { name: /1426.*County Feed Co-op/ });
        await other.waitFor();
        if (await choices.getByRole("radio", { checked: true }).count()) {
          throw new Error("The example needs both choices available for review.");
        }
        await record("books-reconcile");
        await choices.getByRole("radio", { name: /1425.*Pine Mill Feed/ }).check();
        await page.getByTestId("banking-match-confirm-btn").click();
        await line.getByRole("button", { name: "Unmatch", exact: true }).waitFor();
        await page.getByTestId("tab-checkbook-register").click();
        const cleared = page.locator(".register-entry").filter({ hasText: /Pine Mill Feed/ });
        const outstanding = page.locator(".register-entry").filter({ hasText: /County Feed Co-op/ });
        await cleared.locator(".ledger-cleared").waitFor();
        await outstanding.waitFor();
        if (await outstanding.locator(".ledger-cleared").count()) throw new Error("Check 1426 should still be uncleared.");
        await record("books-matched-check");
        await page.getByTestId("tab-bank-feed-recon").click();
        await line.getByRole("button", { name: "Unmatch", exact: true }).click();
        await line.getByRole("button", { name: "Match", exact: true }).waitFor();
      });
  }
  await pair("books-loan", "books/banking", cedarRidge, {
    before: (page) => page.locator(".register-entry").filter({ hasText: "Combine & Machinery Term Loan" }).first().click(),
    settle: 400,
  });
  await pair("cad-housing", "engineering/parts", null, {
    studio: "cad",
    before: async (page) => {
      const housing = page.getByTestId("studio-solid-row-SP-ENC-01 Housing").first();
      const rail = page.getByTestId("studio-toggle-rail-btn");
      if (await rail.getAttribute("aria-expanded") === "false") await rail.click();
      await housing.click();
      if (page.viewportSize().width < 640 && await rail.getAttribute("aria-expanded") === "true") await rail.click();
      await page.getByTestId("studio-unit-mm-btn").click();
    },
    settle: 900,
  });
  await pair("sales-list", "operations/orders", midwest);
  await pair("ops-supply", "operations/planning", midwest, {
    before: (page) => page.getByTestId("planning-tab-md04").click(),
    settle: 400,
  });
  await pair("ops-purchasing", "operations/purchasing", midwest);
  await pair("ops-shop", "operations/mes", midwest);
  await pair("cad-bom", "engineering/parts", null, {
    studio: "cad",
    before: (page) => page.getByTestId("studio-tab-bom").click(),
    settle: 500,
  });
  await pair("eng-3d-studio", "engineering/parts", null, { studio: "cad", settle: 1500 });
  const openBracket = async (page) => {
    const chooser = page.waitForEvent("filechooser");
    await page.getByRole("button", { name: "Open model", exact: true }).click();
    await (await chooser).setFiles(path.join(workspace, "web/try/step/bracket.step"));
    await page.getByLabel("Length unit", { exact: true }).waitFor({ timeout: 20000 });
  };
  await pair("cad-step", "engineering/parts", null, { studio: "cad", before: openBracket, settle: 750 });
  await pair("cad-step-cover", "engineering/parts", null, {
    studio: "cad",
    before: async (page) => {
      await openBracket(page);
      const modal = page.getByRole("dialog").last();
      const canvas = modal.locator("canvas").first();
      const box = await canvas.boundingBox();
      await canvas.click({ position: { x: box.width * .465, y: box.height * .324 } });
      await modal.getByText("cover", { exact: true }).first().waitFor();
      await modal.getByRole("button", { name: "Show all" }).waitFor();
    },
    settle: 600,
  });

  await sequence(["cad-adapter-stock", "cad-adapter-time", "cad-adapter-price", "cad-adapter-quote", "cad-adapter-sheet", "cad-adapter-repeat"],
    "engineering/parts?tab=plate", null, "cad", async (page, record, viewport) => {
      const button = name => page.getByRole("button", { name, exact: true });
      const field = name => page.getByLabel(name, { exact: true });
      const center = locator => locator.evaluate(node => node.scrollIntoView({ block: "center", behavior: "instant" }));
      const studio = page.getByRole("dialog", { name: "Mounting plate" });
      await button("Bolt pattern").click();
      await page.getByRole("button", { name: /Try a pump flange/ }).click();
      await studio.getByText("4 pins aligned").waitFor();
      await button("Use pattern").click();
      await field("Drawing").fill("Pump adapter");
      await field("Rev").fill("B");
      await field("Plate quantity").fill("12");
      await button("Use with BOM").click();
      await studio.getByText(/stock name matches/).waitFor();
      await center(field("Plate assembly"));
      await record("cad-adapter-stock");
      await studio.getByRole("button", { name: "Preview change" }).click();
      const preview = page.getByRole("dialog", { name: "Preview change" });
      await preview.getByLabel("Reason for the change").fill("Fit the four pump flange pins at 90°.");
      await button("Add machine time").click();
      await field("Setup min").fill("24");
      await field("Min per unit").fill("2");
      await field("Rate $/hr").fill("60");
      await field("Target margin (%)").fill("30");
      await center(preview.getByRole("group", { name: "Machine time" }));
      await record("cad-adapter-time");
      await button("Compare batches").click();
      const options = page.getByRole("region", { name: "Batch comparison" });
      for (const [i, quantity] of ["1", "12", "50"].entries()) await options.getByLabel("Batch option " + (i + 1)).fill(quantity);
      await options.getByText("$891.50", { exact: true }).waitFor();
      await center(options.getByRole("table"));
      await record("cad-adapter-price");
      await button("Offer these quantities").click();
      await page.getByTestId("std-quote-customer-select").selectOption("C-RANCH");
      await page.getByTestId("save-standard-quote-btn").click();
      const paper = page.locator(".sq-paper");
      await paper.getByText(/240\.00/).first().waitFor();
      await center(paper);
      await record("cad-adapter-quote");
      await button("Record as sent").click();
      await button("I sent this quote").click();
      await button("Record acceptance").click();
      await page.getByRole("radio", { name: /12 ea/ }).check();
      await page.getByLabel("Customer reference or PO").fill("RANCH-788");
      await button("Customer accepted").click();
      await button("Send for verification").click();
      const confirm = page.getByTestId("issue-transition-confirm-btn");
      for (const [action, note] of [
        ["Record verification", "Matched the four pump flange pins and the original motor mount."],
        ["Approve revision", "Machine the twelve plates from stock."],
      ]) {
        await button(action).click();
        await page.locator("form:has([data-testid=issue-transition-confirm-btn]) textarea").fill(note);
        await confirm.click();
        await confirm.waitFor({ state: "hidden" });
      }
      await button("Return to quote").click();
      await button("Create order").click();
      await page.locator('button[form="award-quote-form"]').click();
      await button("Open approved plate").click();
      await page.locator(".plate-sheet").waitFor();
      await record("cad-adapter-sheet");
      await page.keyboard.press("Escape");
      await button("Build 12 units").click();
      await page.getByRole("region", { name: "Build for this order" }).getByText(/12 units built/).waitFor();
      await button("Ship order").click();
      await button("Confirm shipment").click();
      await page.getByTestId("so-quote-again").click();
      await page.getByTestId("quote-qty-0").fill("8");
      await page.locator(".sq-margin").getByText(/40 min for 8/).first().waitFor();
      await center(viewport === PHONE ? page.getByRole("group", { name: "Machine time" }) : page.locator(".sq-margin"));
      await record("cad-adapter-repeat");
    });

  await sequence(["cad-plate", "cad-plate-pin", "cad-plate-pattern", "cad-plate-revise", "cad-plate-solid", "cad-plate-sheet"],
    "engineering/parts?tab=plate", null, "cad", async (page, record, viewport) => {
      const studio = page.getByRole("dialog", { name: "Mounting plate" });
      const button = name => studio.getByRole("button", { name, exact: true });
      const field = name => studio.getByLabel(name, { exact: true });
      await studio.getByText("Walls and pin clearances meet the drawing").waitFor();
      const top = () => studio.locator(".modal-body").evaluate(node => { node.scrollTop = 0; });
      await record("cad-plate");
      await field("H1 X").fill("16.2");
      await studio.getByText(/Short by 0.05 mm/).waitFor();
      await studio.locator(".plate-left [role=alert]").evaluate(node => node.scrollIntoView({ block: "end" }));
      await record("cad-plate-pin");
      await field("H1 X").fill("16");
      await button("Bolt pattern").click();
      await field("Choose mating drawing").setInputFiles(path.join(REPO, "docs", "mounting-plate", "Pump-flange.dxf"));
      await studio.getByText(/Pump-flange.dxf/).waitFor();
      await field("Angle").fill("90");
      await field("Pin diameter").fill("5");
      await studio.getByText("4 pins aligned").waitFor();
      await top();
      await record("cad-plate-pattern");
      await button("← Back to plate").click();
      await button("Open drawing").click();
      await field("Open DXF or plate design").setInputFiles(path.join(REPO, "docs", "mounting-plate", "Motor-mount-B.plate.json"));
      await studio.getByText(/Added H6/).waitFor();
      await record("cad-plate-revise");
      await button("Use drawing").click();
      await field("Plate quantity").fill("12");
      await button("3D solid").click();
      await studio.locator("bomcad-viewer").waitFor();
      await page.waitForTimeout(viewport === PHONE ? 1300 : 900);
      await top();
      await record("cad-plate-solid");
      await button("Shop drawing").click();
      await page.locator(".plate-sheet").waitFor();
      await record("cad-plate-sheet");
    });

  await sequence(["cad-compare", "cad-overlap", "cad-thickness", "cad-fit-ticket", "cad-correction", "cad-verified"],
    "engineering/parts?tab=compare", null, "cad", async (page, record, viewport) => {
      const dialog = page.getByRole("dialog", { name: "Compare revisions" });
      await dialog.getByTestId("compare-motor-bracket").click();
      await dialog.getByText("150 mm³ overlap", { exact: true }).waitFor({ timeout: 30000 });
      await page.waitForFunction(() => document.querySelector(".revision-stage bomcad-viewer")?.layers?.size > 0);
      if (viewport === PHONE) await dialog.getByRole("button", { name: /carriage.*Moved/i }).scrollIntoViewIfNeeded();
      await record("cad-compare");
      await dialog.getByRole("button", { name: "Isolate pair" }).click();
      const reveal = async selector => {
        if (viewport === PHONE) await dialog.locator(selector).evaluate(e => e.scrollIntoView({ block: "end" }));
      };
      await reveal(".revision-fit");
      await record("cad-overlap");
      await dialog.getByRole("button", { name: /cover.*Surface change/i }).click();
      await dialog.getByText("2,625 mm³ added", { exact: true }).waitFor();
      await dialog.locator(".revision-fit dl").waitFor();
      await reveal(".revision-detail");
      await record("cad-thickness");
      await dialog.getByRole("button", { name: /carriage.*Moved/i }).click();
      await dialog.getByRole("button", { name: "Request fit review" }).click();
      await dialog.getByLabel("Note for the reviewer").fill("Keep the new cover and restore clearance over the base plate.");
      await dialog.getByRole("button", { name: "Create review ticket" }).click();

      const ticket = page.getByTestId("issue-detail-drawer");
      await ticket.getByText("150 mm³ overlap", { exact: true }).waitFor();
      await record("cad-fit-ticket");
      await ticket.getByRole("button", { name: "Check a correction" }).click();
      const correction = page.getByRole("dialog", { name: /Check a correction/ });
      await correction.getByRole("button", { name: "Compare corrected bracket" }).click();
      await correction.getByLabel("Verification note").fill("The carriage is 2 mm higher and clears the plate.");
      await page.waitForFunction(() => document.querySelector(".revision-stage bomcad-viewer")?.layers?.size > 0);
      const verify = correction.getByRole("button", { name: "Record verification" });
      await verify.scrollIntoViewIfNeeded();
      await record("cad-correction");
      await verify.click();
      await ticket.getByRole("button", { name: "Approve revision" }).click();
      await ticket.locator("textarea").first().fill("Release the new carriage position.");
      await ticket.getByTestId("issue-transition-confirm-btn").click();
      await ticket.getByRole("button", { name: "Reopen" }).waitFor();
      await record("cad-verified");
    });

  await pair("books-checkbook", "books/banking", cedarRidge);
  await sequence(["farm-mixed-check", "farm-mixed-report"], "books/banking", null, "books", async (page, record) => {
    await page.getByTestId("checkbook-write-check-btn").click();
    const drawer = page.getByTestId("checkbook-write-check-drawer");
    await drawer.getByLabel("Pay to the order of").fill("Pine Creek Farm Supply");
    await drawer.locator("#cb-chk-amt-0").fill("150.00");
    await drawer.getByTestId("checkbook-check-add-split-btn").click();
    for (const [index, code, amount] of [[0, "6160", "125.00"], [1, "3300", "25.00"]]) {
      const category = drawer.getByTestId(`checkbook-check-account-${index}`);
      await category.fill(code);
      await category.press("Enter");
      await drawer.locator(`#cb-chk-line-amt-${index}`).fill(amount);
    }
    await drawer.getByText("Amounts add up", { exact: true }).waitFor();
    await record("farm-mixed-check");
    await drawer.getByRole("button", { name: "Record check in sample" }).click();
    await page.getByText("$58,604.05", { exact: true }).first().waitFor();
    await page.evaluate(() => { location.hash = "books/reports"; });
    const emptyLines = page.getByTestId("schedule-f-hide-empty-btn");
    if ((await emptyLines.innerText()).trim() === "Hide empty lines") await emptyLines.click();
    const feed = page.getByRole("row", { name: /16.*Feed.*\$125\.00/ });
    await feed.scrollIntoViewIfNeeded();
    await record("farm-mixed-report");
  });
  await sequence(["cash-dates", "cash-late", "cash-parts", "cash-weeks"],
    "books/banking?tab=cash", null, "books", async (page, record) => {
      await page.getByText("$58,754.05", { exact: true }).first().waitFor();
      await record("cash-dates");
      await page.getByRole("button", { name: /Oak Valley Grain/ }).click();
      await page.getByRole("button", { name: "Two weeks late" }).click();
      await page.getByText("$5,895.95", { exact: true }).waitFor();
      await record("cash-late");
      await page.getByRole("button", { name: /Combine parts/ }).click();
      await page.getByLabel("Expected date").fill("2027-01-07");
      await page.getByRole("button", { name: "Update plan" }).click();
      await page.getByText("$10,804.05", { exact: true }).waitFor();
      await record("cash-parts");
      await page.getByRole("button", { name: "By week", exact: true }).click();
      await record("cash-weeks");
    });
  const farmStatement = {
    before: (page) => page.getByTestId("schedule-f-hide-empty-btn").click(),
  };
  await pair("books-reports", "books/reports", cedarRidge, farmStatement);
  await pair("books-interest", "books/reports", cedarRidge, {
    before: async (page) => {
      await farmStatement.before(page);
      await page.locator(".account-trace").filter({ hasText: "Interest" }).first().click();
      await page.getByTestId("schedule-f-entries").getByText(/Machinery Term Loan/).first().waitFor();
    },
    settle: 350,
  });

  await pair("ops-planning", "operations/planning", midwest);
  await sequence(["shop-shelf", "shop-counter", "shop-paid", "shop-books"],
    "operations/inventory", slugs.smb_general, null, async (page, record) => {
      const light = page.getByTestId("shelf-row-FF-R");
      await page.getByLabel("Find a part or location").fill("firefly");
      await light.getByText("Sell", {exact: true}).waitFor();
      await record("shop-shelf");
      await light.getByRole("button", {name: "Sell", exact: true}).click();
      const checkout = page.getByRole("dialog", {name: "Counter sale"});
      await checkout.getByLabel("Sales tax (%)").fill("0");
      await record("shop-counter");
      await checkout.getByRole("button", {name: "Record cash sale"}).click();
      const paid = page.getByRole("dialog", {name: "Paid receipt"});
      await paid.getByText("Cash received").waitFor();
      await record("shop-paid");
      await paid.getByText("Open in Books").click();
      await page.getByTestId("properties-inspector").getByText("Cash received").waitFor();
      await record("shop-books");
    });
  await pair("ops-inventory", "operations/inventory", midwest);
  const northstar = async (page) => {
    const row = page.getByTestId("so-row-SO-MH-8001");
    await (await row.isVisible() ? row : page.getByTestId("so-mobile-card-SO-MH-8001")).click();
    await page.getByTestId("sales-order-detail-panel").waitFor();
  };
  await pair("sales-orders", "operations/orders", midwest, { before: northstar, settle: 500 });
  await pair("sales-split", "operations/orders", midwest, {
    before: async (page) => {
      await northstar(page);
      await page.locator('[data-testid^="so-blocker-split-"]').first().click();
      const requested = page.getByTestId("rescue-bo-date-input");
      const nextWeek = new Date(await requested.inputValue());
      nextWeek.setUTCDate(nextWeek.getUTCDate() + 7);
      await requested.fill(nextWeek.toISOString().slice(0, 10));
      await requested.blur();
    },
    settle: 500,
  });
  const configure = {
    settle: 1500,
    before: (page) => page.getByTestId("sales-tab-configurator").click(),
  };
  await pair("sales-configurator", "operations/quotes", midwest, configure);

  const api = async (method, url, data) => {
    const res = await first.request.fetch(`${base}/api/tenants/${midwest}${url}`, { method, data });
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
    await pair("engineering-change", "engineering/eco", midwest, { before: impact, settle: 300 });
  }

  const inspectionPlans = async (page) => {
    await page.getByTestId("quality-tab-plans-gauges").click();
  };
  await pair("example-redstone", "operations/quality", redstone, { before: inspectionPlans });
  await pair("example-sparkline", "books/money-in", sparkline);

  // Completing a visit changes the sample for every subsequent capture.
  await pair("work-invoice", "work/jobs", sparkline, {
    before: async (page) => {
      const button = (name) => page.getByRole("button", { name, exact: true });
      const willow = page.getByRole("button", { name: /Willow Court/ });
      if (await willow.isVisible()) {
        await willow.click();
        await button("Open ticket").click();
        await button("Resolve ticket").click();
        await button("Resolve ticket").waitFor({ state: "hidden" });
        await button("Return to job").click();
        await button("Complete visit").click();
      } else {
        await button("To invoice").click();
        await willow.click();
      }
      await button("Review draft").click();
      await page.getByText("Invoice total", { exact: true }).first().waitFor();
    },
    settle: 450,
  });

  await first.close();
} finally {
  await browser.close();
  proc.kill("SIGTERM");
  fs.rmSync(workspace, { recursive: true, force: true });
}
