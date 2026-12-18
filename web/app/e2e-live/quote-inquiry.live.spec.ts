import { expect, test } from "@playwright/test";
import { startLiveBomcadServer } from "./helpers/liveServer";
import { quoteText } from "./helpers/quoteText";

test("a first inquiry reaches its own customer on the quote, PDF and email draft", async ({ page }, info) => {
  const server = await startLiveBomcadServer();
  try {
    const tenant = "spring-electric";
    await server.createTenant({
      slug: tenant, company_code: "US01", legal_name: "Spring Electric", business_profile: "enterprise_mfg",
    });
    await server.apiFetch("/tenants/" + tenant + "/master/customers", {
      method: "POST", body: {
        id: "NORTHSTAR", code: "NORTHSTAR", company: "US01", name: "Northstar", email: "orders@northstar.example",
      },
    });
    await server.authenticatePage(page, "#" + tenant + "/operations/quotes");
    const button = (name: string) => page.getByRole("button", { name, exact: true });
    const field = (name: string) => page.getByLabel(name, { exact: true });
    const current = page.getByTestId("std-quote-customer-select");
    await page.setViewportSize({ width: 390, height: 844 });
    await page.getByTestId("quote-from-inquiry").click();
    await page.getByTestId("quote-paste").fill(
      "Ray, can you price out lights and 4 outlets for the garage workshop while you're here? Thanks, June Moreno (817 Orchard St, Cedarville).",
    );
    await button("Review items").click();
    await expect(current).toHaveValue("");
    await button("+ New customer").click();
    await expect(field("Customer name")).toHaveValue("June Moreno");
    await field("Email").fill("june@example.com");
    await page.getByText("Billing and delivery details", { exact: true }).click();
    await field("Payment terms (days)").fill("0");
    await page.screenshot({ path: info.outputPath("customer.png") });
    await button("Save customer").click();
    await expect(current.locator("option:checked")).toContainText("June Moreno");
    await field("Subject").fill("Garage lighting and outlets");
    await field("Description 1").fill("Lights, outlets and materials");
    await page.getByTestId("quote-price-0").fill("625");
    await field("Private cost per ea for line 1").fill("220");
    await button("Add item").click();
    await field("Description 2").fill("Installation labor");
    await field("Unit for line 2").selectOption("hr");
    await page.getByTestId("quote-qty-1").fill("8");
    await page.getByTestId("quote-price-1").fill("95");
    await field("Private cost per hr for line 2").fill("42");
    await page.getByTestId("save-standard-quote-btn").click();
    const preview = page.locator(".sq-paper");
    await expect(preview).toContainText("June Moreno");
    await expect(preview).toContainText("1,385");
    const privateFacts = /Northstar|Orchard|Cedarville|Ray,|220\.00|42\.00|private cost/i;
    await expect(preview).not.toContainText(privateFacts);
    await page.setViewportSize({ width: 1320, height: 920 });
    await preview.screenshot({ path: info.outputPath("proposal.png") });
    const download = async (name: string, file: string) => {
      const [item] = await Promise.all([page.waitForEvent("download"), button(name).click()]);
      await item.saveAs(info.outputPath(file));
      return info.outputPath(file);
    };
    const pdf = await quoteText(await download("Download PDF", "proposal.pdf"));
    expect(pdf).toContain("June Moreno");
    expect(pdf).toContain("1,385");
    expect(pdf).not.toMatch(privateFacts);
    const draft = await download("Save email draft with PDF", "proposal.eml");
    const { readFile } = await import("node:fs/promises");
    const message = await readFile(draft, "utf8");
    expect(message).toMatch(/^To: .*june@example\.com/im);
    expect(message).not.toMatch(/orders@northstar\.example/i);
  } finally {
    await server.stop();
  }
});
