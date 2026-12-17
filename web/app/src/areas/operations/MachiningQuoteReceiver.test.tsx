import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { expect, it, vi } from "vitest";
import presets from "../../../../../crates/issues/workflows.json";
import type { IssueDetail, IssueProject } from "../../api/issuesClient";
import { newWork } from "../../kept/work";
import { peekNavHint } from "../../lib/navHints";
import { FrameContext } from "../../receive/frame";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity } from "../issues/engineeringReview";
import { MachiningQuoteReceiver } from "./MachiningQuoteReceiver";
import { machiningQuotes, type SampleQuote } from "./machiningQuotes";
import { quoteRequest, reviewDecisions, reviewStudy } from "./quoteArrival";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({ activeTenant: "shop", activeTenantObj: { companies: ["WEST"] }, liveAuthenticated: true, navigate }),
  useCapabilities: () => ({ can_write_sales: true, is_agent: false }),
}));

const plate = {
  units: "mm" as const, name: "Pump adapter", revision: "B", material: "6061-T6", width: 160, height: 100, thickness: 8, minWall: 5,
  holes: [[16, 16], [144, 16], [144, 84], [16, 84]].map(([x, y], index) => ({ id: "H" + (index + 1), x, y, diameter: 6.6 })),
};

function study(quantity: number): QuoteStudy {
  return {
    tenant: "sunpulse-telemetry", company: "SP01", bomId: "BOM-SP-WP-MOUNT", plant: "SP-US01", effectiveDate: "2026-12-17",
    components: [{ part_id: "SP-WP-BLANK", qty_required: String(quantity), unit: "ea" }], partId: "SP-WP-MOUNT",
    partName: "Pump adapter plate", unit: "ea", fromRevision: "A", toRevision: "B", quantity, change: "Machine SP-WP-BLANK · Pump adapter · Rev B",
    description: "Pump adapter plate · Rev B", currentMaterialCost: 10 * quantity, materialCost: 10 * quantity, targetMargin: 30, unitPrice: "20.00",
    evidence: { basis: "per assembly", currentPart: "SP-WP-BLANK", proposedPart: "SP-WP-BLANK", currentQty: "1", proposedQty: "1", unit: "ea",
      effectiveDate: "2026-12-17", reason: "Fit the four pump flange pins at 90°.", measurement: "", plate, shortages: "", orderImpact: "",
      workOrders: ["WO-SAMPLE-1"], salesOrders: [] },
  };
}

function option(qty: number, price: string, total: string, machining: string, selected = false) {
  return {
    option_id: "QTY-" + qty, label: qty + " ea", qty: String(qty), setup_fee: "0.00", unit_price: price, total_price: total, selected,
    batch: { line_no: 10, item_id: "SP-WP-MOUNT", description: "Pump adapter plate · Rev B", qty: String(qty), unit: "ea", unit_price: price,
      line_total: total, is_configured_mto: true, configured_routing_json: { plant: "SP-US01" },
      configured_bom_json: { lines: study(qty).components },
      configuration_json: { machine_time: { setupMinutes: "24", cycleMinutes: "2", hourlyRate: "60.00", fixedCost: "0.00" },
        additional_batch_cost: machining, study: study(qty) } },
  };
}

const accepted = option(12, "20.00", "240.00", "48.00", true);
const quote: SampleQuote = {
  company: "SP01", id: "QT-582905", customer_id: "C-RANCH", title: "Pump adapter plate · Rev B", quote_date: "2026-12-17",
  valid_until: "2027-01-16", mode: "mutually_exclusive_qty_breaks", status: "approved", lines: [accepted.batch],
  qty_options: [option(1, "51.43", "51.43", "26.00"), accepted, option(50, "17.83", "891.50", "124.00")],
};
const address = { street: "1902 Loop 289 W", city: "Lubbock", state: "TX", postal_code: "79416", country_iso2: "US" };
const customer = { company: "SP01", id: "C-RANCH", code: "C-RANCH", name: "High Plains Ranch Supply", payment_terms_days: 30,
  billing_address: address, shipping_address: address };
const project = { key: "ENG", name: "Engineering changes", company: "SP01", workflow: presets.engineering_quality, next_issue_number: 2 } as unknown as IssueProject;
const detail = { issue: { key: "ENG-1", project_key: "ENG", company: "SP01", status: "done", resolution: "approved",
  custom_fields: { change_study: study(12), review_log: [
    { action: "Record verification", by: "You", actorId: "you", at: "2026-12-17T08:00:00.000Z", note: "Matched the four pump flange pins." },
    { action: "Approve revision", by: "You", actorId: "you", at: "2026-12-17T08:05:00.000Z", note: "Machine the twelve plates from stock." },
  ] } }, links: [], comments: [], activity: [] } as unknown as IssueDetail;
const at = { tenant: "shop", company: "WEST", plant: "WEST-01" };

it("saves the quote as a draft in the company's plant, every quantity still a choice", () => {
  const request = quoteRequest({ quote, customer, review: { project, detail } }, { ...at, customer: "CUST-HIGH-PLAINS" });
  expect(request).toMatchObject({ id: "QT-582905", company: "WEST", customer_id: "CUST-HIGH-PLAINS", mode: "mutually_exclusive_qty_breaks", lines: [] });
  expect(request.qty_options.map(row => [row.batch.qty, row.selected, row.batch.configured_routing_json?.plant])).toEqual([
    ["1", false, "WEST-01"], ["12", false, "WEST-01"], ["50", false, "WEST-01"],
  ]);
  const moved = request.qty_options[1].batch.configuration_json?.study as QuoteStudy;
  expect(moved).toMatchObject({ tenant: "shop", company: "WEST", plant: "WEST-01", evidence: { workOrders: [], plate } });
  const asked = reviewStudy({ quote, customer, review: { project, detail } }, at)!;
  expect(changeIdentity(asked)).toBe(changeIdentity(moved));
  expect(reviewDecisions({ quote, customer, review: { project, detail } })).toBe(
    "Record verification · You · Dec 17, 2026: Matched the four pump flange pins.\n"
    + "Approve revision · You · Dec 17, 2026: Machine the twelve plates from stock.");
});

it("brings the quote in with its customer, drawing and review, and opens it", async () => {
  const work = newWork(machiningQuotes, { quote, customer, review: { project, detail } });
  const posted: { path: string; body: Record<string, unknown> }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0].replace(/^.*\/api/, "");
    const body = options?.body ? JSON.parse(String(options.body)) : undefined;
    if (options?.method === "POST") posted.push({ path, body });
    const data = path.endsWith("/master/plants") ? { items: [{ id: "WEST-01", version: 1, archived: false, data: { plant_id: "WEST-01", company: "WEST" } }] }
      : path.endsWith("/issues/projects") && options?.method === "POST" ? { ...project, company: "WEST", next_issue_number: 1 }
      : path.endsWith("/issues/projects") ? []
      : path.endsWith("/issues") ? { issue: { key: "ENG-1" }, comments: [], links: [], activity: [] }
      : options?.method === "POST" ? { id: "x" } : { items: [] };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a quote", subtitle: "West Machine", close: vi.fn(), chooser: null }}>
      <MachiningQuoteReceiver work={work} files={[]} tenant="shop" company={{ code: "WEST", name: "West Machine", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  expect(await screen.findByText(/High Plains Ranch Supply · New customer/)).toBeVisible();
  fireEvent.click(screen.getByRole("button", { name: "Save quote" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());

  expect(posted.map(request => request.path)).toEqual([
    "/tenants/shop/master/customers", "/tenants/shop/files", "/tenants/shop/sales/quotes",
    "/tenants/shop/issues/projects", "/tenants/shop/issues", "/tenants/shop/issues/ENG-1/comments",
  ]);
  expect(posted[0].body).toMatchObject({ id: "CUST-HIGH-PLAINS-RANCH-SUPPLY", name: "High Plains Ranch Supply", company: "WEST",
    billing_address: { city: "Lubbock" } });
  expect(posted[1].body).toMatchObject({ filename: "Pump-adapter-B.bomcad.json", linked_entity_kind: "drawing", revision: "B", company: "WEST" });
  expect(posted[2].body).toMatchObject({ id: "QT-582905", customer_id: "CUST-HIGH-PLAINS-RANCH-SUPPLY", company: "WEST" });
  expect(posted[4].body).toMatchObject({ project_key: "ENG", issue_type: "change_request",
    custom_fields: { change_study: { company: "WEST", tenant: "shop", plant: "WEST-01", quantity: 12 } } });
  expect(String(posted[5].body.body)).toContain("Approve revision · You");
  expect(peekNavHint("bomcad.sales.focusQuoteId")).toBe("QT-582905");
  expect(navigate).toHaveBeenCalledWith("ops.quotes");
  vi.unstubAllGlobals();
});
