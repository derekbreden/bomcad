import { describe, expect, it } from "vitest";
import type { IssueRecord } from "../../api/issuesClient";
import { cents, purchase, sharingBudget, signedSteps, supplierRevision } from "./purchase";
import { purchaseCopy } from "./purchaseCopy";
import { sampleIssues } from "./sampleIssues";
import { purchaseDraft, purchaseFields } from "./PurchaseFields";

const tenant = "sparkline-exterior";

describe("Capital purchases", () => {
  it("keeps cents exact and treats the all-in amount as the request", () => {
    expect(cents("4,800.09")).toBe(480009);
    expect(cents("00.1")).toBe(10);
    for (const value of ["", "-40", "2.009", "1e4", "3,42", "1000000000000"]) expect(cents(value)).toBeNull();
    const draft = { ...purchaseDraft(), title: "Lift", purpose: "Replace unit", account: "Fleet", supplier: "Cedar",
      quote: "A123", terms: "Installed", price: "4200.05", extras: "599.95" };
    expect(purchaseFields(draft)?.custom_fields.purchase).toMatchObject({ price_cents: 420005, extras_cents: 59995 });
    expect(purchaseFields({ ...draft, purpose: "" })).toBeNull();
    expect(purchaseFields({ ...draft, extras: "-38" })).toBeNull();
    expect(purchaseFields({ ...draft, price: "999999999999.99" })).toBeNull();
  });

  it("compares only other submitted offers against the same company, board, budget and currency", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const lift = (await issues.getIssue(tenant, "CAP-1")).issue;
    const trailer = (await issues.getIssue(tenant, "CAP-2")).issue;
    const other = (patch: Partial<IssueRecord>): IssueRecord => ({ ...trailer, key: "OTHER-1", ...patch });
    expect(sharingBudget(lift, [
      lift, trailer, trailer, other({ company: "US01" }), other({ project_key: "OTHER" }),
      other({ status: "draft" }), other({ status: "decided" }),
      other({ custom_fields: { purchase: { ...purchase(trailer), account: "Equipment" } } }),
      other({ custom_fields: { purchase: { ...purchase(trailer), currency: "GBP" } } }),
    ])).toEqual([{ key: "CAP-2", title: trailer.title, amount: 230000 }]);
  });

  it("binds exact terms to each decision, signs a new budget after revisions and withholds stale copies", async () => {
    const { issues } = sampleIssues("2026-12-15");
    let { issue } = await issues.getIssue(tenant, "CAP-1");
    const step = async (action: string, budget_available_cents?: number) => {
      const result = await issues.transitionIssue(tenant, issue.key, {
        expected_version: issue.version, action, comment: "Private decision", budget_available_cents,
      });
      issue = result.issue;
    };
    const edit = (fields: IssueRecord["custom_fields"]) =>
      issues.updateIssue(tenant, issue.key, { expected_version: issue.version, custom_fields: fields });
    expect(signedSteps(issue).map(entry => entry.by)).toEqual(["Lena Ford", "Sam Bell"]);
    await step("Recheck budget");
    await expect(step("Approve purchase")).rejects.toThrow();
    for (const invalid of [undefined, 479999, -25, 480000.5]) await expect(step("Verify budget", invalid)).rejects.toThrow();
    await step("Verify budget", 480000);
    await step("Approve purchase");
    const original = issue;
    const proposal = supplierRevision(original)!;
    expect(proposal.quote).toBe("CF-1057");
    expect(purchaseCopy(original, original, true)).not.toContain("CF-1057");
    await expect(edit({ ...issue.custom_fields, purchase: { ...purchase(issue), quote: "Another bill" } })).rejects.toThrow();
    await step("Reopen");
    expect(purchaseCopy(issue, original, false)).toBeNull();
    await expect(edit(original.custom_fields)).rejects.toThrow();
    const fields = structuredClone(issue.custom_fields);
    fields.purchase = { ...proposal, terms: "2 years <script>test()</script>" };
    issue = (await edit(fields)).issue;
    await step("Submit request");
    await expect(step("Approve purchase")).rejects.toThrow();
    await step("Verify budget", 500000);
    await step("Approve purchase");
    expect(purchaseCopy(issue, { ...issue, company: "OTHER" }, false)).toBeNull();
    expect(supplierRevision(issue)).toBeUndefined();
    const exported = purchaseCopy(issue, issue, true);
    expect(exported).toContain("CF-1057");
    expect(exported).toContain("$4,925.50");
    expect(exported).toContain("Request 2");
    expect(exported).toContain("&lt;script&gt;");
    expect(exported).not.toMatch(/<script>|Private|4,800|5,000|CF-1048|rental|Fleet equipment/);
    expect(signedSteps(issue).filter(s => s.action === "Approve purchase").map(s => s.offer.quote)).toEqual(["CF-1048", "CF-1057"]);
    for (const text of ["Cedar Fleet Equipment", "CF-1057", "CF-1048"]) {
      expect((await issues.listIssues(tenant, { text })).items.map(i => i.key)).toEqual(["CAP-1"]);
    }
  });

  it("prevents forged and reassigned approvals from being imported into a browser company", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const { issue } = await issues.getIssue(tenant, "CAP-1");
    const { title, description, project_key, custom_fields } = issue;
    await expect(issues.createIssue(tenant, { title, description, project_key, custom_fields })).rejects.toThrow();
    await expect(issues.createIssue(tenant, { title, description, project_key })).rejects.toThrow();
    await expect(issues.createIssue(tenant, {
      title, description, project_key: "APP", custom_fields: { purchase: purchase(issue) },
    })).rejects.toThrow();
    const project = (await issues.listProjects(tenant)).find(p => p.key === project_key)!;
    const workflow = structuredClone(project.workflow);
    workflow.transitions.forEach(tr => tr.lead_only = false);
    await expect(issues.updateProject(tenant, project.key, { expected_version: project.version, workflow })).rejects.toThrow();
  });
});
