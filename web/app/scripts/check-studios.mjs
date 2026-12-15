// Run against a staged copy of the public site including /try/.
import assert from "node:assert/strict";
import fs from "node:fs";
import { chromium } from "playwright";

const tasks = JSON.parse(fs.readFileSync(new URL("../src/lib/starts.json", import.meta.url)));
const base = new URL(process.argv[2]);
const browser = await chromium.launch({ channel: "chrome", headless: true });
const errors = [];
try {
  const page = await browser.newPage({ viewport: { width: 1360, height: 880 } });
  page.on("pageerror", error => errors.push(error.message));
  page.on("response", res => {
    if (res.status() >= 400 && res.url().startsWith(base.href)) errors.push(res.status() + " " + res.url());
  });
  await page.goto(base.href);
  const studios = await page.locator(".entrances a[data-key]").evaluateAll(nodes => nodes.map(a => a.dataset.key));
  assert.deepEqual(studios, ["bom", "cad", "books", "tickets", "sales"]);
  for (const studio of studios) {
    await page.goto(new URL(studio + "/", base).href);
    for (const tab of await page.getByRole("tab").all()) {
      await tab.click();
      const panel = page.getByRole("tabpanel");
      const visible = await panel.getAttribute("data-trial");
      const expected = new URL(visible, page.url());
      const action = page.locator(".studio-try .button");
      assert.equal(new URL(await action.getAttribute("href"), page.url()).href, expected.href);
      assert.equal(new URL(await page.locator(".install .button").getAttribute("href"), page.url()).href, expected.href);
      assert((await action.innerText()).startsWith(await panel.getAttribute("data-action")));
      await panel.locator("img").first().evaluate(img => img.decode());
    }
    console.log(studio, "examples and trial buttons agree");
  }

  const company = page.locator(".sample-company");
  for (const task of tasks) {
    const studio = task.studio.toLowerCase();
    const query = new URLSearchParams({studio});
    if (task.id !== studio) query.set("start", task.id);
    await page.goto(new URL("try/?" + query, base).href);
    await company.waitFor();
    const project = new URLSearchParams(task.route.split("?")[1]).get("project");
    if (project) {
      const ready = () => page.waitForFunction(id =>
        document.querySelector("main select")?.selectedOptions[0]?.textContent?.includes(id), project);
      await ready();
      await page.reload();
      await ready();
    }
    if (task.id === "change") await page.getByLabel("Study batch").waitFor();
    const name = await company.innerText();
    const own = page.getByRole("link", { name: "Get Bomcad" });
    assert.equal(new URL(await own.getAttribute("href"), page.url()).search, "?" + query);
    if (task.id === "change") {
      const next = page.getByRole("link", { name: "Use my own parts" });
      assert.equal(await next.getAttribute("href"), await own.getAttribute("href"));
      const [options] = await Promise.all([page.waitForEvent("popup"), next.click()]);
      await options.locator(".back-to-sample").waitFor();
      assert.equal(new URL(options.url()).search, "?" + query);
      await options.close();
      await page.goto(new URL(await next.getAttribute("href"), page.url()).href);
    } else await own.click();
    const back = page.locator(".back-to-sample");
    await back.waitFor();
    assert((await back.innerText()).includes(name), task.id);
    assert.equal(new URL(await back.getAttribute("href"), page.url()).hash, "#" + task.route);
    const subject = new URL(await page.locator("#invitation").getAttribute("href")).searchParams.get("subject");
    assert.equal(subject, "Hosted Bomcad · " + (studio === task.id ? task.studio : task.label));
    console.log(task.label, name, "→", subject);
  }
  assert.deepEqual(errors, []);
} finally {
  await browser.close();
}
