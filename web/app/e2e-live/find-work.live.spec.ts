import { test, expect } from "@playwright/test";
import type { IssueDetail } from "../src/api/issuesClient";
import { attachLiveAuditor, startLiveBomcadServer } from "./helpers/liveServer";

test.use({ timezoneId: "America/Chicago" });

test("find a customer report across projects, link a duplicate, and return to its evidence", async ({ page }, info) => {
  const server = await startLiveBomcadServer({ webDir: process.env.BOMCAD_TEST_WEB, ownerDisplayName: "Nia Porter" });
  try {
    const auditor = attachLiveAuditor(page);
    const today = "2026-12-15";
    await page.clock.setFixedTime(new Date("2026-12-16T02:15:00Z"));
    await server.createTenant({ slug: "aster", legal_name: "Aster Analytics", business_profile: "smb_general" });
    await server.createTenant({ slug: "elm", legal_name: "Elm Electric", business_profile: "local_service" });
    const post = <T,>(path: string, body: unknown) => server.apiFetch<T>("/tenants/aster" + path, { method: "POST", body });
    for (const [key, name] of [["API", "Partner integrations"], ["MOB", "Aster Mobile"]]) {
      await post("/issues/projects", { key, name, company: "US01", board_kind: "scrum", workflow_preset: "software" });
    }
    const url = "https://logs.aster.example/export?trace=955";
    const ticket = await post<IssueDetail>("/issues", {
      project_key: "MOB", title: "Retry exports the same CSV twice", description: "Northstar gets two exports on a slow connection.",
      issue_type: "bug", priority: "highest", due_date: today,
      initial_links: [{ kind: "domain_entity", entity_kind: "url", entity_id: url, label: "Northstar reproduction" }],
    });
    await post("/issues/MOB-1/comments", { body: "Atlas saw the same retry behavior on iOS.", internal_only: true });
    await post("/issues/MOB-1/attachments", {
      filename: "retry-matrix.csv", content_type: "text/csv", content_base64: Buffer.from("attempt,rows\n2,50").toString("base64"),
    });
    await post("/books/op/books.invoices.create", {
      invoice_id: "INV-204", customer_id: "NORTH", customer_name: "Northstar", date: today, due_date: today,
      lines: [{ description: "Mobile support", quantity: "1", unit_price: "240.00", is_service: true }], confirmed: true,
    });
    for (const [vendor, amount] of [["Fern Studio", "130.00"], ["Harbor Design", "245.00"]]) {
      await post("/books/op/books.bills.record", {
        bill_id: "BAL-101", printed_reference: "STMT-208", vendor_id: vendor.split(" ")[0], vendor_name: vendor,
        date: today, due_date: today, offset_account: "6320", amount, description: "Artwork", confirmed: true,
      });
    }
    await server.apiFetch("/tenants/elm/books/op/books.service.visits.schedule", { method: "POST", body: {
      source: "job", customer: "Birch House", location: "21 Sample St", name: "Kitchen lights",
      price: "95.00", crew_id: "East", start_time: "08:30:00", visit_date: today,
    } });
    await server.authenticatePage(page, "#aster/work/issues");
    const palette = page.getByRole("dialog", { name: "Command Palette" });
    const input = palette.getByRole("textbox");
    const settled = () => expect(palette.getByText("Searching…")).not.toBeVisible();
    const search = async (text: string) => {
      await page.getByRole("button", { name: "Open Command Palette" }).click();
      await input.fill(text);
    };
    const first = palette.getByRole("button", { name: /MOB-1 · Retry exports/ });
    const drawer = page.getByTestId("issue-detail-drawer");
    const close = drawer.getByRole("button", { name: "Close", exact: true });
    await expect(page.getByTestId("issues-project-select")).toHaveValue("API");
    await search("MOB-1");
    await expect(first).toBeVisible();
    await settled();
    await page.screenshot({ path: info.outputPath("ticket-number.png") });
    await input.press("Enter");
    await expect(drawer).toContainText("Atlas saw the same");
    await expect(page).toHaveURL(/work\/issues\/MOB-1\?project=MOB/);
    await expect(page.getByTestId("issues-project-select")).toHaveValue("MOB");
    await page.reload();
    await expect(drawer).toContainText("retry-matrix.csv");
    const date = new Intl.DateTimeFormat("en-US", { timeZone: "America/Chicago", month: "short", day: "numeric" });
    await expect(drawer).toContainText(date.format(new Date(ticket.issue.created_at)));
    await close.click();
    await page.getByRole("tab", { name: "Metrics" }).click();
    await expect(page.getByText("None overdue")).toBeVisible();
    await page.getByRole("tab", { name: "List & Query" }).click();
    const listSearch = page.getByRole("searchbox", { name: "Search or filter tickets" });
    for (const [text, source] of [["Atlas", "Comment"], ["matrix.csv", "File name"], [url, "Link"], ["Northstar", "Description"]]) {
      await listSearch.fill(text);
      await expect(page.getByRole("row", { name: /MOB-1/ })).toContainText(source);
    }
    await listSearch.fill("Atlas");
    await expect(page.getByText("1 matching ticket")).toBeVisible();
    await page.screenshot({ path: info.outputPath("ticket-list.png") });
    await page.getByRole("button", { name: "Overdue", exact: true }).click();
    await expect(page.getByText("0 matching tickets")).toBeVisible();
    await page.getByRole("button", { name: "Clear", exact: true }).click();
    await page.getByTestId("issues-new-issue-btn").click();
    await page.getByTestId("issue-title-input").fill("Repeat download after retry on iOS");
    await page.getByRole("button", { name: "Link another ticket" }).click();
    await page.getByLabel("Ticket link relation").selectOption("duplicates");
    await page.getByLabel("Ticket key or title").fill("Atlas");
    const candidate = page.getByRole("button", { name: /MOB-1.*Comment.*Retry exports/ });
    await expect(candidate).toBeVisible();
    await page.screenshot({ path: info.outputPath("duplicate.png") });
    await candidate.click();
    const saved = page.waitForResponse((response) => response.url().endsWith("/aster/issues") && response.request().method() === "POST");
    await page.getByTestId("submit-create-issue-btn").click();
    expect((await saved).ok()).toBe(true);
    await expect(page.getByTestId("create-issue-modal")).not.toBeVisible();
    const detail = await server.apiFetch<IssueDetail>("/tenants/aster/issues/MOB-1");
    expect(detail.links.some(({ target }) => target.kind === "issue" && target.target_key === "MOB-2" && target.relation === "duplicated_by")).toBe(true);
    await post("/issues", {
      project_key: "MOB", parent_key: "MOB-1", issue_type: "subtask", title: "Check retry on iOS with a slow connection",
    });
    await search("Northstar");
    await expect(first).toContainText("Description");
    const invoice = palette.getByRole("button", { name: /INV-204/ });
    await expect(invoice).toContainText("Open");
    await settled();
    await page.screenshot({ path: info.outputPath("customer.png") });
    await invoice.click();
    await expect(page.getByTestId("properties-inspector")).toContainText("INV-204");
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await search("STMT-208");
    await expect(palette.getByRole("button", { name: /Fern Studio · STMT-208/ })).toContainText("Open");
    const otherBill = palette.getByRole("button", { name: /Harbor Design · STMT-208/ });
    await expect(otherBill).toContainText("$245.00");
    await settled();
    await page.screenshot({ path: info.outputPath("same-reference.png") });
    await otherBill.click();
    await expect(page.getByTestId("properties-inspector")).toContainText("Harbor Design");
    await expect(page.getByTestId("properties-inspector")).toContainText("$245.00");
    await expect(page).toHaveURL(/books\/bills\/[^/]*BAL-101/);
    await page.reload();
    await expect(page.getByTestId("properties-inspector")).toContainText("Harbor Design");
    await expect(page.getByTestId("properties-inspector")).toContainText("$245.00");
    await page.screenshot({ path: info.outputPath("selected-bill.png") });
    await page.getByRole("button", { name: "Close Properties Inspector" }).click();
    await page.getByPlaceholder("Search vendor bills…").fill("STMT-208");
    await expect(page.getByRole("row", { name: /STMT-208/ })).toHaveCount(2);
    await search("Atlas");
    await expect(first).toContainText("Comment");
    await settled();
    await page.screenshot({ path: info.outputPath("comment.png") });
    await input.fill("retry-matrix.csv");
    await expect(first).toContainText("File name");
    await settled();
    await page.setViewportSize({ width: 390, height: 844 });
    await page.screenshot({ path: info.outputPath("filename-phone.png") });
    await first.click();
    await expect(drawer.getByRole("link", { name: url })).toBeVisible();
    await expect(drawer).toContainText("retry-matrix.csv");
    await expect(drawer.getByTestId("issue-subtasks-section")).toContainText("MOB-3");
    await page.screenshot({ path: info.outputPath("evidence-phone.png") });
    await close.click();
    await page.setViewportSize({ width: 1440, height: 900 });
    for (let i = 0; i < 13; i++) {
      await post("/issues", {
        project_key: i % 2 ? "MOB" : "API", issue_type: "task", title: "Check snapshot " + (i + 1),
      });
    }
    await page.getByTestId("theme-toggle-btn").click();
    await search("Check snapshot");
    await palette.getByRole("button", { name: /See all 13 matching tickets/ }).click();
    await expect(listSearch).toHaveValue("Check snapshot");
    await expect(page.getByText("13 matching tickets")).toBeVisible();
    await page.screenshot({ path: info.outputPath("all-projects.png") });
    await page.getByRole("button", { name: "API-1", exact: true }).click();
    await expect(drawer.getByRole("textbox", { name: "Ticket title" })).toHaveValue("Check snapshot 1");
    await expect(page.getByTestId("issues-project-select")).toHaveValue("API");
    await close.click();
    await page.getByTestId("theme-toggle-btn").click();
    await page.getByRole("combobox", { name: "Company scope selector" }).selectOption("elm");
    await search("MOB-1");
    await expect(palette).toContainText("No matching views or records.");
    await input.fill("Birch House");
    await palette.getByRole("button", { name: /Kitchen lights.*Birch House/ }).click();
    await expect(page.locator(".work-detail")).toContainText("Birch House");
    await auditor.assertClean(page);
  } finally {
    await server.stop();
  }
});
