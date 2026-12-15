import { expect, test } from "@playwright/test";

test("Priya measures a shaft in CAD, costs a 25-unit build and allocates freight in Books", async ({ page }) => {
  await page.goto("/");
  const switcher = page.getByTestId("studio-switcher");
  await switcher.click();
  await page.getByTestId("studio-cad").click();
  await expect(page.getByRole("img", { name: "Interactive 3D solid viewport" })).toBeVisible();
  await page.getByTestId("stage-solid-PRT-SHF-405").click();
  const inspector = page.getByTestId("properties-inspector");
  const close = inspector.getByRole("button", { name: "Close Properties Inspector" });
  await expect(page.getByTestId("inspector-record-id")).toHaveText("PRT-SHF-405");
  await expect(inspector).toContainText("Drive Spindle Shaft (Rev D)");
  await expect(inspector).toContainText("Coordinates (X, Y, Z)");
  await expect(inspector).toContainText("8.5000 in (215.90 mm)");
  await expect(inspector).toContainText("-3.6220 in (-92.00 mm)");

  await close.click();
  await page.getByRole("button", { name: "mm", exact: true }).click();
  await expect(inspector).toContainText("215.90 mm");
  await expect(inspector).toContainText("-92.00 mm, 0.00 mm, 6.00 mm");
  await expect(inspector).not.toContainText("8.5000 in");
  await close.click();
  await page.getByRole("button", { name: "in", exact: true }).click();
  await expect(inspector).toContainText("8.5000 in");
  await expect(inspector).toContainText("-3.6220 in, 0.0000 in, 0.2362 in");
  await expect(inspector).not.toContainText("215.90 mm");
  await close.click();

  await switcher.click();
  await page.getByTestId("studio-bom").click();
  const quantity = page.getByRole("spinbutton", { name: "Build quantity" });
  const shaft = page.getByRole("row").filter({ hasText: "PRT-SHF-405" });
  await expect(quantity).toHaveValue("1");
  await expect(shaft).toContainText("Covered");
  await quantity.fill("25");
  await expect(shaft).toContainText("Short 23");
  await expect(shaft).toContainText("$2,968.75");
  await expect(page.getByRole("main")).toContainText("$6,953.75");

  await switcher.click();
  await page.getByTestId("studio-books").click();
  await page.getByTestId("sidebar-books.money-out").click();
  const upload = page.getByTestId("receipt-file-input");
  await expect(upload).toHaveAttribute("accept", "application/pdf,image/*");
  await upload.setInputFiles({
    name: "supplier-invoice.pdf",
    mimeType: "application/pdf",
    buffer: Buffer.from("%PDF-1.4\n\xff\x00\xfe", "latin1"),
  });
  await expect(page.getByText("Connect to your company to upload receipts")).toBeVisible();
  await expect(page.getByRole("main")).not.toContainText("supplier-invoice.pdf");

  await page.getByRole("button", { name: "POs & landed cost" }).click();
  await expect(page.getByLabel("Purchase Order")).toHaveValue("PO-4418");
  await expect(page.locator("#lc-freight")).toHaveValue("340.00");
  await expect(page.locator("#lc-tariff")).toHaveValue("185.00");
  await page.getByTestId("capitalize-landed-cost-btn").click();
  await expect(page.getByText("Capitalized $525.00 landed cost onto PO-4418")).toBeVisible();
});
