import { expect, test } from "@playwright/test";

test("Field service bills 42 visits in one batch, clears deposits and undoes a card split", async ({ page }) => {
  await page.goto("/");
  await page.getByLabel("Company scope selector").selectOption("greenline-lawn");
  const books = page.getByRole("navigation", { name: "Books destinations" });
  await books.getByRole("button", { name: "Money In" }).click();
  const batch = page.getByTestId("friday-batch-invoice-btn");
  await expect(batch).toHaveText("Bill 42 visits");
  await batch.click();
  const dialog = page.getByRole("dialog");
  await expect(dialog).toHaveCount(1);
  await expect(dialog).toHaveAccessibleName("Confirm Friday Batch Invoicing");
  await expect(dialog).toContainText("42 routes");
  await expect(dialog).toContainText("42 completed recurring properties");
  await expect(dialog).toContainText("$5,670.00");
  await dialog.getByRole("button", { name: "Post All 42 Invoices" }).click();
  await expect(dialog).toHaveCount(0);
  await expect(batch).toBeDisabled();
  await expect(page.getByRole("main")).toContainText("0 visits · $0.00");
  await page.getByRole("button", { name: "Invoices", exact: true }).click();
  const invoice = page.getByRole("row", { name: /Friday Batch \(42 recurring properties\)/ });
  await expect(invoice).toContainText("$5,670.00");
  await expect(invoice.getByRole("cell", { name: "Open" })).toBeVisible();

  await books.getByRole("button", { name: "Checkbook & Bank" }).click();
  await expect(page.getByTestId("checkbook-register-view")).toBeVisible();
  await page.getByRole("tab", { name: "Bank feed" }).click();
  await page.getByTestId("banking-account-select").selectOption("ALL");

  const deposit = page.getByRole("row", { name: /MOBILE CHECK DEPOSIT BATCH/ });
  await expect(deposit).toContainText("Undeposited Funds (1120)");
  await expect(deposit).toContainText("$6,420.00");
  await deposit.getByRole("button", { name: "Batch Clear 1120" }).click();
  await expect(deposit.getByRole("cell", { name: "Matched", exact: true })).toBeVisible();
  await expect(deposit.getByRole("button", { name: "Unmatch" })).toBeVisible();

  const purchase = page.getByRole("row", { name: /HOME DEPOT #4102/ });
  const unmatched = purchase.getByRole("cell", { name: "To match" });
  await expect(unmatched).toBeVisible();
  const split = purchase.getByRole("button", { name: "Split" });
  await split.click();
  await expect(purchase.getByRole("cell", { name: "Split", exact: true })).toBeVisible();
  await purchase.getByRole("button", { name: "Unmatch" }).click();
  await expect(unmatched).toBeVisible();
  await expect(split).toBeVisible();
});

test("A disconnected company form keeps the field service choice and never invents a company", async ({ page }) => {
  await page.goto("/");
  const company = page.getByLabel("Company scope selector");
  await company.selectOption("greenline-lawn");
  await page.getByRole("button", { name: "Add a company" }).click();
  const dialog = page.getByRole("dialog", { name: "Add a company" });
  await expect(dialog.getByRole("radio")).toHaveCount(6);
  for (const profile of ["Farm", "Field service", "Small business", "Hardware product", "CNC job shop", "Manufacturer with several plants"]) {
    await expect(dialog.getByRole("radio", { name: new RegExp("^" + profile) })).toBeVisible();
  }
  const service = dialog.getByRole("radio", { name: /^Field service/ });
  await service.click();
  const name = dialog.getByLabel("Company name");
  await name.fill("Devon Lawn & Turf LLC");
  await dialog.getByRole("button", { name: "Add company" }).click();
  await expect(dialog.getByRole("alert")).toContainText("Devon Lawn & Turf LLC wasn't added");
  await expect(name).toHaveValue("Devon Lawn & Turf LLC");
  await expect(service).toBeChecked();
  await expect(company).toHaveValue("greenline-lawn");
  await expect(company.getByRole("option", { name: "Devon Lawn & Turf LLC" })).toHaveCount(0);
});
