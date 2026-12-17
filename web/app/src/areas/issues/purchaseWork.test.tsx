import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { workLink } from "../../kept/link";
import { readWorkInput } from "../../kept/open";
import { sheetPdf } from "../../kept/sheet";
import { keptWorkOf } from "../../kept/store";
import { newWork, reviseWork, workAt } from "../../kept/work";
import { FrameContext } from "../../receive/frame";
import { LocalPurchaseDecision } from "./LocalPurchaseDecision";
import { PurchaseReceiver } from "./PurchaseReceiver";
import { blankDecision, decisionSheet, purchaseDecisions, type PurchaseDecision } from "./purchaseWork";
import workflows from "../../../../../crates/issues/workflows.json";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({ navigate, authUser: { email: "owner@example.com" } }),
}));

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

beforeEach(async () => {
  window.history.replaceState(null, "", "/capital-requests/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

const lift: PurchaseDecision = {
  ...blankDecision(), title: "Replace the lift on truck 6", supplier: "Cedar Fleet Equipment", quote: "CF-1048",
  price: "4,800.00", extras: "250", available: "5000", decision: "Approve", reason: "The old lift failed inspection.",
};

function fill(label: string, value: string) {
  fireEvent.change(screen.getByLabelText(label), { target: { value } });
}

it("keeps the decision, brings it back after the tab closes and saves it as paper with its code", async () => {
  const first = render(<LocalPurchaseDecision />);
  await screen.findByLabelText("Purchase");
  fill("Purchase", lift.title);
  fill("Supplier", lift.supplier);
  fill("Quote reference", lift.quote);
  fill("Quoted price", lift.price);
  fill("Additional costs", lift.extras);
  fill("Available budget", lift.available);
  fill("Decision", lift.decision);
  fill("Reason", lift.reason);
  expect(screen.getByText("$50.00 over budget")).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Save decision" }));
  const paper = await screen.findByRole("article", { name: "purchase decision" });
  expect(paper).toHaveTextContent("Over budget$50.00");
  await waitFor(() => expect(paper.querySelector(".work-code")).not.toBeNull());
  expect(screen.getByText("Open in your workspace")).toBeVisible();
  expect(await screen.findByRole("button", { name: "Download PDF" }, { timeout: 20_000 })).toBeEnabled();
  first.unmount();

  render(<LocalPurchaseDecision />);
  expect(await screen.findByRole("article", { name: "purchase decision" })).toHaveTextContent("Replace the lift on truck 6");
  const [kept] = await keptWorkOf(purchaseDecisions);
  expect(kept.revisions).toHaveLength(1);
  expect(kept.draft).toMatchObject({ ...lift, price: "4,800.00" });
});

it("opens a decision again from its PDF and from its link, the history with it", async () => {
  const first = reviseWork(purchaseDecisions, newWork(purchaseDecisions, lift));
  const second = reviseWork(purchaseDecisions, { ...first, draft: { ...first.draft, quote: "CF-1057", price: "4675.50" } });
  const link = await workLink(purchaseDecisions, second);
  expect(await readWorkInput(link, [purchaseDecisions])).toEqual(second);
  const pdf = await sheetPdf(decisionSheet(second, second.revisions[1]), purchaseDecisions, second, link);
  expect(await readWorkInput(new File([pdf], "Purchase decision - CF-1057.pdf", { type: "application/pdf" }), [purchaseDecisions]))
    .toEqual(second);
  const earlier = await sheetPdf(decisionSheet(second, second.revisions[0]), purchaseDecisions, workAt(second, 1));
  expect(await readWorkInput(new File([earlier], "earlier.pdf"), [purchaseDecisions])).toEqual(workAt(second, 1));
}, 30_000);

it("puts the decision on the capital requests board and submits it with the reason", async () => {
  const decision = reviseWork(purchaseDecisions, newWork(purchaseDecisions, lift));
  const calls: { path: string; body: unknown }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    const body = options?.body ? JSON.parse(String(options.body)) : undefined;
    calls.push({ path, body });
    const issue = { key: "CAP-4", project_key: "CAP", version: 1, status: "draft", title: lift.title, custom_fields: {} };
    const data = path.endsWith("/issues/projects") ? [{ key: "CAP", name: "Capital requests", company: "WEST", archived: false,
      workflow: workflows.capex }]
      : path.endsWith("/budgets") ? []
      : { issue, comments: [], links: [], attachments: [], children: [], activity: [], allowed_transitions: [] };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a purchase decision", subtitle: "Marigold", close: vi.fn(), chooser: null }}>
      <PurchaseReceiver work={decision} files={[]} tenant="shop" company={{ code: "WEST", name: "Marigold", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  const submit = await screen.findByRole("button", { name: "Submit request" });
  expect(submit).toBeDisabled();
  fill("Quoted terms", "Installed, two-year warranty");
  fill("Budget", "Fleet equipment");
  fireEvent.click(submit);
  await waitFor(() => expect(finish).toHaveBeenCalled());
  expect(calls.find(call => call.path.endsWith("/issues"))?.body).toMatchObject({
    project_key: "CAP", title: lift.title, description: lift.reason,
    custom_fields: { purchase: { supplier: lift.supplier, quote: lift.quote, account: "Fleet equipment", price_cents: 480000, extras_cents: 25000 } },
  });
  expect(calls.find(call => call.path.endsWith("/CAP-4/transition"))?.body).toMatchObject({
    action: "Submit request", comment: "Approve: " + lift.reason,
  });
  expect(navigate).toHaveBeenCalledWith("work.issues");
});
