import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a split check can only post for the amount written", async ({ page }, testInfo) => {
  const server = await startLiveBomcadServer({ ownerDisplayName: "Farm office" });
  try {
    await server.apiFetch("/tenants/seed-sample", {
      method: "POST", body: { sample: "ag_farm", slug: "orchard" },
    });
    await page.context().addCookies([{
      name: server.sessionCookieName, value: server.sessionCookieValue,
      url: server.url, httpOnly: true, sameSite: "Lax",
    }]);
    await page.goto(`${server.url}/#tenants/orchard/books/banking`);
    await page.getByTestId("checkbook-write-check-btn").click();
    const drawer = page.getByTestId("checkbook-write-check-drawer");
    await drawer.getByLabel(/Pay to the order of/i).fill("Orchard Community Bank");
    await drawer.getByLabel("Amount", { exact: true }).fill("1,320.00");
    await drawer.getByTestId("checkbook-check-add-split-btn").click();
    const assign = async (line: number, account: string, amount: string) => {
      const input = drawer.getByTestId("checkbook-check-account-" + line);
      await input.fill(account);
      await input.press("Enter");
      await drawer.locator("#cb-chk-line-amt-" + line).fill(amount);
    };
    await assign(0, "2520", "1000");
    await assign(1, "6220", "32");
    const save = drawer.getByTestId("checkbook-write-check-submit");
    const print = drawer.getByTestId("checkbook-write-check-print-btn");
    const total = drawer.getByTestId("checkbook-check-net-total");
    await expect(total).toHaveText("$288.00 left to assign");
    await expect(save).toBeDisabled();
    await expect(print).toBeDisabled();
    await page.screenshot({ path: testInfo.outputPath("unassigned.png") });
    await drawer.locator("#cb-chk-line-amt-1").fill("320");
    await expect(total).toHaveText("Categories match");
    await expect(print).toBeEnabled();
    await page.screenshot({ path: testInfo.outputPath("balanced.png") });
    const [posted] = await Promise.all([
      page.waitForResponse(r => r.url().endsWith("/books/op/books.checks.write")),
      save.click(),
    ]);
    expect(posted.ok()).toBeTruthy();
    expect(posted.request().postDataJSON().lines).toEqual([
      expect.objectContaining({ account_code: "2520", amount: "1000.00" }),
      expect.objectContaining({ account_code: "6220", amount: "320.00" }),
    ]);
    await expect(drawer).not.toBeVisible();
    await expect(page.getByText("Orchard Community Bank").first()).toBeVisible();
  } finally {
    await server.stop();
  }
});
