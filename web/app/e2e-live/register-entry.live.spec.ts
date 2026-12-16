import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";

test("a register link keeps the bank, company and exact entry on a fresh visit", async ({ page, browser }) => {
  const server = await startLiveBomcadServer();
  try {
    const post = (op: string, body: Record<string, unknown>, slug = "field") =>
      server.apiFetch(`/tenants/${slug}/books/op/books.${op}`, { method: "POST", body: { company: "SHOP", ...body } });
    const payment = (entry_id: string, date: string, amount: string, memo: string, slug = "field") =>
      post("journal.post", { entry_id, date, memo, lines: [
        { account: "6320", debit: amount, memo }, { account: "1137", credit: amount, memo },
      ] }, slug);
    for (const slug of ["field", "valley"]) {
      const floral = slug === "field";
      await server.createTenant({
        slug, company_code: "SHOP", business_profile: "smb_general", legal_name: floral ? "Field & Fern" : "Valley Veterinary",
      });
      await post("accounts.create", {
        code: "1137", name: floral ? "Farmers Market" : "Valley Savings", account_type: "asset", role: "bank",
      }, slug);
    }
    await payment("PAY-81", "2024-02-05", "27.80", "Ribbon order");
    await payment("PAY-810", "2026-01-05", "795.00", "Display stands");
    await payment("PAY-81", "2026-02-05", "241.00", "Valley order", "valley");
    await post("journal.post", {
      entry_id: "TX-MAY", date: "2026-05-09", memo: "Market proceeds",
      lines: [{ account: "1100", debit: "90.00" }, { account: "1137", credit: "90.00" }],
    });
    await post("statements.import", {
      account_code: "1137", format: "csv", source_label: "Market",
      raw_content: "Date,Description,Amount\n2026-05-04,Fern wholesale,-42.80\n",
    });
    const [line] = await server.apiFetch<{ line_id: string }[]>("/tenants/field/books/op/books.statements.list", {
      method: "POST", body: { account_code: "1137", company: "SHOP" },
    });

    await server.authenticatePage(page, "#tenants/field/books/banking/register/PAY-81");
    const inspector = page.getByTestId("properties-inspector");
    const bank = page.getByTestId("banking-account-select");
    await expect(inspector).toContainText("Ribbon order");
    await expect(inspector).toContainText("2024-02-05");
    await expect(inspector).toContainText("1137 — Farmers Market");
    await expect(inspector).not.toContainText("Display stands");
    await expect(bank).toHaveValue("1137");
    await expect(page).toHaveURL(/tenant=field#books\/banking\/register\/PAY-81\?account=1137$/);
    await inspector.locator("summary").last().click();
    const address = "bomcad://field/books/banking/register/PAY-81?account=1137";
    await expect(inspector.locator("code[title]").last()).toHaveText(address);

    const phone = await browser.newPage({ viewport: { width: 390, height: 844 } });
    try {
      await phone.context().addCookies(await page.context().cookies(server.url));
      await phone.goto(page.url());
      const entry = phone.getByTestId("properties-inspector");
      await expect(entry).toContainText("Ribbon order");
      await expect(entry).toContainText("$27.80");
      expect(await entry.evaluate(el => el.scrollWidth - el.clientWidth)).toBe(0);
      await entry.getByRole("button", { name: "Close Properties Inspector" }).click();
      await expect(phone.locator("tr.register-entry.selected")).toContainText("Ribbon order");
    } finally {
      await phone.close();
    }

    const native = (url: string) => page.evaluate(link =>
      window.dispatchEvent(new CustomEvent("bomcad:deep-link", { detail: link })), url);
    const lookups: string[] = [];
    page.on("request", request => {
      const url = new URL(request.url());
      if (url.pathname.endsWith("/finance/journal") && url.searchParams.has("q")) lookups.push(url.pathname);
    });
    await native(address.replace("://field/", "://valley/"));
    await expect(inspector).toContainText("Valley order");
    await expect(inspector).toContainText("1137 — Valley Savings");
    expect(lookups.length).toBeGreaterThan(0);
    expect(lookups.every(path => path.includes("/valley/"))).toBe(true);
    await native("bomcad://field/books/banking/register/PAY-8?account=1137");
    await expect(page.getByText("Transaction not found in this account")).toBeVisible();
    await expect(inspector).not.toBeVisible();

    await native("bomcad://field/books/banking/register/TX-MAY");
    await page.getByRole("button", { name: "Farmers Market (1137)" }).click();
    await expect(inspector).toContainText("1137 — Farmers Market");
    await native("bomcad://field/books/banking/register/TX-MAY?account=1100");
    await expect(inspector).toContainText("1100 — Business Checking");
    await native("bomcad://field/books/banking/" + encodeURIComponent(line.line_id));
    await expect(inspector).toContainText("Fern wholesale");
    await expect(bank).toHaveValue("1137");
    await page.reload();
    await expect(inspector).toContainText("Bank Statement Line");

    lookups.length = 0;
    await page.goto(server.url + "/?tenant=missing#books/banking/register/PAY-81?account=1137");
    await expect(page.getByText("The company in this link isn’t available")).toBeVisible();
    await expect(inspector).not.toBeVisible();
    expect(lookups).toEqual([]);
  } finally {
    await server.stop();
  }
});
