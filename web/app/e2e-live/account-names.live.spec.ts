import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a receipt and a refund use the same banks as the company's register", async ({ page }) => {
  const server = await startLiveBomcadServer();
  try {
    await server.createTenant({
      slug: "poppy", company_code: "FLOR", legal_name: "Poppy Lane Floral", business_profile: "smb_general",
    });
    const post = (op: string, body: Record<string, unknown>) =>
      server.apiFetch(`/tenants/poppy/books/op/books.${op}`, { method: "POST", body: { company: "FLOR", ...body } });
    await post("accounts.rename", { code: "1100", new_name: "Petal Checking" });
    await post("accounts.create", { code: "1137", name: "Saturday Market", account_type: "asset", role: "bank" });
    await post("accounts.create", { code: "1138", name: "Old Bank", account_type: "asset", role: "bank" });
    await post("accounts.deactivate", { code: "1138", active: false });
    const text = "Blossom Supply\n2026-12-15\nRibbon 41.25\nTotal $41.25";
    await page.setContent(`<pre>${text}</pre>`);
    const image = await page.locator("pre").screenshot();
    const receipt = await post("receipts.ingest", {
      filename: "ribbon.png", mime_type: "image/png", content_base64: image.toString("base64"), raw_text: text,
    });

    await server.authenticatePage(page, "#tenants/poppy/books/banking");
    const banks = page.getByTestId("banking-account-select");
    await expect(banks).toContainText("Petal Checking (1100)");
    await expect(banks).toContainText("Saturday Market (1137)");
    await expect(banks).not.toContainText(/Old Bank|2510|2310/);

    await page.goto(`${server.url}/#tenants/poppy/books/money-out`);
    await page.getByTestId(`approve-receipt-btn-${receipt.receipt_id}`).click();
    const source = page.getByTestId("receipt-paid-from-select");
    await expect(source).toHaveValue("2100");
    await expect(source.locator("option:checked")).toContainText("Accounts Payable");
    await expect(page.getByTestId("confirm-approve-receipt-btn")).toHaveText("Save unpaid bill");
    await expect(source).not.toContainText(/Old Bank|2510|2310|Undeposited|Clearing/);
    await expect(source).toContainText("1137 — Saturday Market");
    await page.setViewportSize({ width: 390, height: 844 });
    await source.selectOption("1100");
    await expect(source.locator("option:checked")).toHaveText("1100 — Petal Checking");
    const review = page.getByTestId("approve-receipt-drawer").locator(".modal-body");
    await expect.poll(() => review.evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0);
    await page.getByRole("button", { name: "Post receipt" }).click();
    await expect(page.getByText(/paid from 1100 — Petal Checking/)).toBeVisible();
    await page.getByTestId(`view-receipt-entry-${receipt.receipt_id}`).click();
    await expect(page.getByTestId("receipt-entry-drawer")).toContainText("1100 — Petal Checking");

    await page.setViewportSize({ width: 1440, height: 900 });
    await page.goto(`${server.url}/#tenants/poppy/books/money-in`);
    await page.getByRole("main").getByRole("button", { name: "More ways to bring money in" }).click();
    await page.getByTestId("credit-memo-btn").click();
    const credit = page.getByTestId("credit-memo-rma-drawer");
    await credit.locator("#cm-action").selectOption("refund");
    await credit.locator("#cm-cust-name").fill("June Green");
    await credit.locator("#cm-amt").fill("14.50");
    await credit.locator("#cm-desc").fill("Returned bud vase");
    const refund = credit.getByRole("button", { name: /Record refund/ });
    await expect(refund).toBeDisabled();
    await credit.getByLabel("Refund from").selectOption({ label: "1137 — Saturday Market" });
    await refund.click();
    await expect(credit).not.toBeVisible();

    for (const [code, name, value] of [["1100", "Petal Checking", "41.25"], ["1137", "Saturday Market", "14.50"]]) {
      const journal = await server.apiFetch<{ entries: { lines: unknown[] }[] }>(
        `/tenants/poppy/finance/journal?company=FLOR&account=${code}`,
      );
      expect(journal.entries).toHaveLength(1);
      expect(journal.entries[0].lines).toContainEqual(
        expect.objectContaining({ account: code, account_name: name, credit: value }),
      );
    }
  } finally {
    await server.stop();
  }
});
