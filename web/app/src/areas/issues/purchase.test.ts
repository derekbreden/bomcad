import { describe, expect, it } from "vitest";
import type { IssueRecord } from "../../api/issuesClient";
import { cents, currencies, purchase, signedSteps, supplierRevision } from "./purchase";
import { localPurchaseCopy, localPurchaseFilename, purchaseCopy, purchaseDecisionMaxBytes, readLocalPurchaseCopy } from "./purchaseCopy";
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

  it.each(["Approve", "Hold for review", "Decline"])("records %s and the budget overage in a phone-readable file", (decision) => {
    const offer = { supplier: "Cedar", quote: "MK-402", currency: "USD", terms: "", account: "",
      price_cents: 975000, extras_cents: 50000 };
    const reason = "Delivery & setup exceed the budget. Request a revised quote.";
    const html = localPurchaseCopy("Replace the lift", offer, 1000000, decision, reason);
    const page = new DOMParser().parseFromString(html, "text/html");
    expect(page.head.querySelector('meta[name="viewport"]')?.getAttribute("content")).toContain("width=device-width");
    expect(page.head.querySelector("style")?.textContent).toMatch(/section strong\{[^}]*white-space:nowrap/);
    for (const fact of ["MK-402", "$9,750.00", "$500.00", "$10,250.00", "$10,000.00", "Over budget", "$250.00", decision, reason]) {
      expect(page.body.textContent).toContain(fact);
    }
    expect(readLocalPurchaseCopy(html)).toEqual({
      title: "Replace the lift", supplier: "Cedar", quote: "MK-402", currency: "USD", available: "10000.00",
    });
  });

  it.each(currencies)("starts a new decision from a %s copy and retains the earlier reference", (currency) => {
    const title = "Lift <north> & accessories";
    const supplier = "Cedar · Equipment";
    const quote = "Rev & 318";
    const offer = {supplier, quote, currency, terms: "", account: "", price_cents: 1240000, extras_cents: 7500};
    const bytes = localPurchaseCopy(title, offer, 1250000, "Approve", "Delivery brings the quote within budget.", "Rev & 314");
    expect(readLocalPurchaseCopy(bytes)).toEqual({title, supplier, quote, currency, available: "12500.00"});
    const page = new DOMParser().parseFromString(bytes, "text/html");
    expect(page.body.querySelector("h2")?.textContent).toBe("Cedar · Equipment · Rev & 318");
    expect(page.body.querySelector("footer")?.textContent).toBe("Revises quote · Rev & 314");
  });

  it("names a revised file separately when its quote reference or filename is reused", () => {
    const previous = {quote: "PW-314", filename: "Purchase decision - PW-314.html"};
    expect(localPurchaseFilename("PW-314", null)).toBe(previous.filename);
    expect(localPurchaseFilename("PW-318", previous)).toBe("Purchase decision - PW-318.html");
    expect(localPurchaseFilename("PW-314", previous)).toBe("Purchase decision - PW-314 - revised.html");
    expect(localPurchaseFilename("pw-314", {...previous, filename: "Purchase decision - PW-314 - revised.html"}))
      .toBe("Purchase decision - pw-314 - revised 2.html");
    expect(localPurchaseFilename("PW-314", {...previous, filename: "Purchase decision - PW-314 - revised 2.html"}))
      .toBe("Purchase decision - PW-314 - revised 3.html");
    expect(localPurchaseFilename("PW/314", previous)).toBe("Purchase decision - PW-314 - revised.html");
  });

  it("reads an earlier decision with no extra charge and no prior quote reference", () => {
    const archived = `<!doctype html><html lang="en"><head><meta charset="utf-8"><title>PW-314 · Internal purchase decision</title>
      <meta name="viewport" content="width=device-width, initial-scale=1"><style></style></head><body>
      <header>Internal purchase decision · 12/16/2026</header><h1>Shop lift</h1><h2>Plumwheel Equipment · PW-314</h2>
      <section><span>Quoted price</span><strong>$12,400.00</strong></section>
      <section><span>Quote total · USD</span><strong>$12,400.00</strong></section>
      <h2>Budget</h2><section><span>Available before purchase</span><strong>$0.00</strong></section>
      <section><span>Over budget</span><strong>$12,400.00</strong></section>
      <h2>Hold for review</h2><p>Wait for a budget.</p></body></html>`;
    expect(readLocalPurchaseCopy(archived)).toEqual({
      title: "Shop lift", supplier: "Plumwheel Equipment", quote: "PW-314", currency: "USD", available: "0.00",
    });
  });

  it("rejects inconsistent figures and documents outside the personal decision format", () => {
    const offer = {supplier: "Cedar", quote: "MK-402", currency: "USD", terms: "", account: "",
      price_cents: 975000, extras_cents: 50000};
    const valid = localPurchaseCopy("Lift", offer, 1000000, "Hold for review", "Request a revised quote.");
    for (const incompatible of [
      "<title>Quote MK-402</title><h1>Lift</h1>",
      valid.replace("<h2>Cedar · MK-402</h2>", "<h2>Cedar · MK-403</h2>"),
      valid.replace("Quote total · USD", "Quote total · JPY"),
      valid.replace("$10,250.00", "$10,249.00"),
      valid.replace("$250.00", "$25.00"),
      valid.replace("<h1>Lift</h1>", "<h1><em>Lift</em></h1>"),
      valid.padEnd(purchaseDecisionMaxBytes + 1),
    ]) expect(readLocalPurchaseCopy(incompatible)).toBeNull();
  });

  it("commits the winning request only, releases it once and signs a separate budget change", async () => {
    const { issues } = sampleIssues("2026-12-15");
    const book = async () => (await issues.purchaseBudgets(tenant, "CAP"))[0];
    const action = async (key: string, action: string, balance?: number) => {
      const { issue } = await issues.getIssue(tenant, key);
      return issues.transitionIssue(tenant, key, { expected_version: issue.version, action, comment: "Fleet",
        budget_available_cents: balance });
    };
    const adjust = (stamp: string, limit_cents: number) =>
      issues.adjustPurchaseBudget(tenant, "CAP", { stamp, limit_cents, reason: "Additional allocation" });
    const initial = await book();
    expect(initial).toMatchObject({ limit_cents: 500000, available_cents: 500000, committed_cents: 0 });
    expect(initial.history).toMatchObject([{ action: "opening", amount_cents: 500000, by: "Sam Bell", key: "CAP-1" }]);
    expect(initial.requests.map(r => r.amount_cents)).toEqual([480000, 230000]);
    await expect(action("CAP-2", "Verify budget", 700000)).rejects.toThrow();
    await action("CAP-2", "Verify budget", 500000);
    const candidates = await book();
    const results = await Promise.allSettled(["CAP-1", "CAP-2"].map(key => action(key, "Approve purchase")));
    expect(results.map(r => r.status)).toEqual(["fulfilled", "rejected"]);
    expect(await book()).toMatchObject({ committed_cents: 480000, available_cents: 20000 });
    await expect(adjust(candidates.stamp, 710000)).rejects.toThrow();
    await expect(adjust((await book()).stamp, 479999)).rejects.toThrow();
    await action("CAP-1", "Reopen");
    expect(await book()).toMatchObject({ committed_cents: 0, available_cents: 500000 });
    await action("CAP-2", "Approve purchase");
    await action("CAP-1", "Submit request");
    await expect(action("CAP-1", "Verify budget", 500000)).rejects.toThrow();
    const latest = await book();
    expect(latest.available_cents).toEqual(270000);
    await adjust(latest.stamp, 710000);
    await expect(adjust(latest.stamp, 720000)).rejects.toThrow();
    await action("CAP-1", "Verify budget", 480000);
    await action("CAP-1", "Approve purchase", 480000);
    const final = await book();
    expect(final.available_cents).toBe(0);
    expect(final.history.filter(h => h.action === "release").map(h => h.amount_cents)).toEqual([480000]);
    expect(final.history.filter(h => h.action === "limit")).toHaveLength(1);
  });

  it("shares the amount across boards without disclosing other requests, signatures or notes", async () => {
    const { issues, addProject } = sampleIssues("2026-12-15");
    const { issue } = await issues.getIssue(tenant, "CAP-1");
    await issues.transitionIssue(tenant, issue.key, {
      expected_version: issue.version, action: "Approve purchase", comment: "Confidential approval",
    });
    addProject({ key: "OPS", name: "Operations", workflow_preset: "capex" });
    for (const currency of ["USD", "CAD"]) {
      await issues.createIssue(tenant, {
        title: "Safety inspection", project_key: "OPS", description: "Keep equipment in service.",
        custom_fields: { purchase: { ...purchase(issue), currency, account: " fleet   EQUIPMENT ", quote: "OP-20" } },
      });
    }
    const [original] = await issues.purchaseBudgets(tenant, "CAP");
    await issues.adjustPurchaseBudget(tenant, "CAP", { stamp: original.stamp, limit_cents: 510000, reason: "Confidential review" });
    const other = await issues.purchaseBudgets(tenant, "OPS");
    const shared = other.find(b => b.currency === "USD")!;
    expect(shared).toMatchObject({ available_cents: 30000, elsewhere_cents: 480000, requests: [] });
    expect(shared.history.map(h => h.action).sort()).toEqual(["limit", "opening"]);
    expect(JSON.stringify(other)).not.toMatch(/CF-1048|Confidential|CAP-1|Sam Bell|truck 6/i);
    expect(other.find(b => b.currency === "CAD")).toMatchObject({ available_cents: null, committed_cents: 0, history: [] });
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
    await step("Verify budget", 500000);
    await step("Approve purchase");
    const original = issue;
    const proposal = supplierRevision(original)!;
    expect(proposal.quote).toBe("CF-1057");
    const supplierCopy = purchaseCopy(original, original, true)!;
    expect(supplierCopy).not.toMatch(/CF-1057|Private decision|Available before approval|Available after approval/);
    expect(supplierCopy).not.toContain("white-space:nowrap");
    const internalCopy = purchaseCopy(original, original, true, "internal")!;
    expect(readLocalPurchaseCopy(supplierCopy)).toBeNull();
    expect(readLocalPurchaseCopy(internalCopy)).toBeNull();
    for (const fact of ["CF-1048", "Private decision", "Fleet equipment", "$5,000.00", "$200.00"]) {
      expect(internalCopy).toContain(fact);
    }
    await expect(edit({ ...issue.custom_fields, purchase: { ...purchase(issue), quote: "Another bill" } })).rejects.toThrow();
    await step("Reopen");
    expect(purchaseCopy(issue, original, false)).toBeNull();
    expect(purchaseCopy(issue, original, false, "internal")).toBeNull();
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
