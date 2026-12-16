import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { useQueryClient } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { peekNavHint } from "../../lib/navHints";
import { sampleCompanies } from "../../lib/studios";
import { useAppState } from "../../state/AppStateContext";
import { renderLive } from "../../test/liveView";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { EngineeringDecision } from "./EngineeringDecision";
import { IssueDetailDrawer } from "./IssueDetailDrawer";
import { changeIdentity, requestReview, reviewForStudy, reviewSourceKey } from "./StudyReview";
import { reviewEntries, reviewSnapshot } from "./engineeringReview";
import { sampleIssues } from "./sampleIssues";
import { workBoard } from "./work";

const { code: company, slug: tenant } = sampleCompanies.hardware_d2c;
const study: QuoteStudy = {
  tenant, company, plant: "A1", effectiveDate: "2026-12-15",
  bomId: "AX-10", partId: "SENSOR", partName: "Rain gauge", unit: "ea",
  fromRevision: "B", toRevision: "C", change: "Double the bracket count", quantity: 10,
  currentMaterialCost: 50, materialCost: 75, unitPrice: "12.00", targetMargin: 30, description: "Customer wording", additionalBatchCost: "38.00",
  machineTime: { setupMinutes: "10", cycleMinutes: "2", hourlyRate: "84.00", fixedCost: "0.00" },
  components: [{ part_id: "BRACKET", qty_required: "20", unit: "ea" }],
  evidence: {
    effectiveDate: "2026-12-15", currentPart: "BRACKET", proposedPart: "BRACKET",
    currentQty: "1", proposedQty: "2", unit: "ea", basis: "per assembly",
    reason: "Spread the load", measurement: "2 mm clearance", shortages: "",
    orderImpact: "1 work order", workOrders: ["WO-250"], salesOrders: [],
  },
};

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

async function submit() {
  const { issues } = sampleIssues(study.effectiveDate, "hardware_d2c");
  vi.spyOn(workBoard, "listProjects").mockImplementation(issues.listProjects);
  vi.spyOn(workBoard, "listIssues").mockImplementation(issues.listIssues);
  vi.spyOn(workBoard, "getIssue").mockImplementation(issues.getIssue);
  vi.spyOn(workBoard, "createIssue").mockImplementation(issues.createIssue);
  vi.spyOn(workBoard, "transitionIssue").mockImplementation(issues.transitionIssue);
  const [project] = await issues.listProjects(tenant);
  const detail = await requestReview(study, study.evidence!.reason);
  return { issues, project, detail };
}

it("binds the Sunpulse proposal to its exact components, preserves decisions and separates orders from revisions", async () => {
  const { detail, issues } = await submit();
  expect(detail.issue.key).toBe("ENG-1");
  const fields = detail.issue.custom_fields;
  expect(fields.change_study).toEqual(reviewSnapshot(study));
  expect(fields.change_study).not.toHaveProperty("unitPrice");
  expect(fields.change_study).not.toHaveProperty("targetMargin");
  expect(fields.change_study).not.toHaveProperty("additionalBatchCost");
  expect(fields.change_study).not.toHaveProperty("machineTime");
  expect(fields.change_study).not.toHaveProperty("description");
  expect(detail.links.map(l => l.target)).toContainEqual({ kind: "domain_entity", entity_kind: "work_order", entity_id: "WO-250" });
  await expect(requestReview(study, "Same request")).rejects.toThrow("ENG-1");
  await expect(issues.updateIssue(tenant, "ENG-1", { expected_version: 1, custom_fields: {} })).rejects.toThrow(/revision/);
  const act = (expected_version: number, action: string, comment: string) =>
    issues.transitionIssue(tenant, "ENG-1", { expected_version, action, comment });
  await expect(act(1, "Approve revision", "Yes")).rejects.toThrow();
  await expect(act(1, "Record verification", " ")).rejects.toThrow();
  await act(1, "Record verification", "Physical clearance confirmed");
  await expect(act(2, "Approve one order", "WO-11\nTrial")).rejects.toThrow(/affected order/);
  const limited = await act(2, "Approve one order", "WO-250\nTrial");
  expect(limited.issue.resolution).toBe("limited_approval");
  await act(3, "Reopen", "Full build requested");
  await act(4, "Record verification", "Passed temperature cycle");
  const approved = await act(5, "Approve revision", "Clear for the complete batch");
  expect(reviewEntries(approved.issue).map(e => e.action)).toEqual([
    "Record verification", "Approve one order", "Reopen", "Record verification", "Approve revision",
  ]);
  const priced = { ...study, unitPrice: "20", targetMargin: 70, description: "Reworded" };
  expect(changeIdentity(priced)).toBe(changeIdentity(study));
  expect((await reviewForStudy(tenant, priced))?.issue.resolution).toBe("approved");
  expect((await reviewForStudy(tenant, { ...priced, ticketId: "ENG-1" }))?.issue.resolution).toBe("approved");
  expect(await reviewForStudy("other", priced)).toBeUndefined();
  expect(await reviewForStudy(tenant, { ...priced, ticketId: "ENG-1", quantity: 5 })).toBeUndefined();
  expect(await reviewForStudy(tenant, { ...priced, components: [] })).toBeUndefined();
  const changed = { ...priced, evidence: { ...study.evidence!, measurement: "3 mm clearance" } };
  expect(await reviewForStudy(tenant, changed)).toBeUndefined();
  await act(6, "Reopen", "New drawing");
  await act(7, "Return for revision", "Use a different bracket");
  const revised = await requestReview(changed, "New clearance", undefined, "ENG-1");
  expect(revised.links.map(l => l.target)).toContainEqual({ kind: "issue", relation: "caused_by", target_key: "ENG-1" });
  expect((await reviewForStudy(tenant, study))?.issue.status).toBe("returned");
  expect((await reviewForStudy(tenant, changed))?.issue.key).toBe("ENG-2");
});

it("shows the verification before the lead signs, and names the specific order for an exception", async () => {
  const { project, detail, issues } = await submit();
  renderLive(tenant, "hardware_d2c", <IssueDetailDrawer tenant={tenant} issueKey={detail.issue.key}
    project={project} members={[]} sprints={[]} canWrite onClose={vi.fn()} onMutated={vi.fn()} onSelectIssue={vi.fn()} />,
    { companies: [company], capabilities: { can_write_sales: false } });
  const button = (name: string) => screen.findByRole("button", { name });
  expect(await screen.findByText("2 mm clearance")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Approve revision" })).toBeNull();
  fireEvent.click(await button("Record verification"));
  const confirm = await button("Confirm");
  expect(confirm).toBeDisabled();
  fireEvent.change(screen.getByRole("textbox", { name: /What did you check/ }), { target: { value: "Checked the second bracket" } });
  fireEvent.click(confirm);
  fireEvent.click(await button("Approve one order"));
  expect(screen.getByText("Checked the second bracket")).toBeVisible();
  fireEvent.change(screen.getByRole("textbox", { name: "Reason for this exception" }), { target: { value: "First article only" } });
  expect(await button("Confirm")).toBeDisabled();
  fireEvent.change(screen.getByLabelText("Exception applies to"), { target: { value: "WO-250" } });
  fireEvent.click(await button("Confirm"));
  expect(await screen.findByText("One order only")).toBeVisible();
  const final = await issues.getIssue(tenant, "ENG-1");
  expect(reviewEntries(final.issue).at(-1)).toMatchObject({ by: "You", note: "WO-250\nFirst article only" });
});

const quote = (id: string, saved = study) =>
  ({ id, company, lines: [{ configuration_json: { study: saved } }] });

it("recovers exact saved quotes on a fresh client and returns to the selected Sales record", async () => {
  const { detail } = await submit();
  const list = vi.spyOn(bomcadApi, "listSalesQuotes").mockResolvedValue({ quotes: [
    quote("Q-10"), quote("Q-11", { ...study, unitPrice: "15.00", ticketId: "ENG-1" }),
    quote("Q-12", { ...study, ticketId: "ENG-5" }), quote("Q-13", { ...study, tenant: "another" }),
    quote("Q-14", { ...study, quantity: 5 }), { ...quote("Q-15"), company: "OTHER" },
  ] });
  renderLive(tenant, "hardware_d2c", <EngineeringDecision detail={detail} study={study} lead="Sally" onSelect={vi.fn()} />,
    { companies: [company], capabilities: { can_write_sales: true } });
  const choice = await screen.findByRole("combobox", { name: "Linked quote" });
  expect(list).toHaveBeenCalledWith(tenant, { company });
  expect(screen.getAllByRole("option").map(o => o.textContent)).toEqual(["Q-10", "Q-11"]);
  fireEvent.change(choice, { target: { value: "Q-11" } });
  fireEvent.click(screen.getByRole("button", { name: "Return to quote" }));
  expect(window.location.hash).toBe("#operations/quotes/Q-11");
  await waitFor(() => expect(peekNavHint("bomcad.sales.focusQuoteId")).toBe("Q-11"));
});

it("keeps cached sales data out of an engineer’s ticket without Sales access", async () => {
  const { detail } = await submit();
  const list = vi.spyOn(bomcadApi, "listSalesQuotes");
  function FromCache() {
    const client = useQueryClient();
    const { authUser } = useAppState();
    if (!client.getQueryData(["sales-quotes", tenant, company])) {
      client.setQueryData(["sales-quotes", tenant, company], { quotes: [quote("Q-10")] });
      client.setQueryData(reviewSourceKey(tenant, "ENG-1", authUser!.email), { study, quoteId: "Q-10" });
    }
    return <EngineeringDecision detail={detail} study={study} lead="Sally" onSelect={vi.fn()} />;
  }
  renderLive(tenant, "hardware_d2c", <FromCache />, {
    companies: [company], capabilities: { can_write_sales: false, can_configure_quote: true },
  });
  expect(await screen.findByText("2 mm clearance")).toBeVisible();
  expect(screen.queryByRole("button", { name: "Return to quote" })).toBeNull();
  expect(screen.queryByText(/Q-10|Customer wording/)).toBeNull();
  expect(list).not.toHaveBeenCalled();
});
