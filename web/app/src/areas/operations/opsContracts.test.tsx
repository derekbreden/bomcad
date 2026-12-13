import React, { useEffect, useState } from "react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import {
  AppStateProvider,
  buildHanaMetaFromCoverage,
  useAppState,
} from "../../state/AppStateContext";
import { ToastStack } from "../../components/ToastStack";
import { PlanningApsView } from "./PlanningApsView";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { ShopFloorMesView } from "./ShopFloorMesView";
import { PendingReviewView } from "./PendingReviewView";
import { IntegrationsImportView } from "./IntegrationsImportView";
import type { BusinessProfile, TenantSummary } from "../../types/domain";

interface CapturedRequest {
  method: string;
  path: string;
  search: string;
  body: unknown;
}

function jsonResp(data: unknown, status = 200) {
  return new Response(JSON.stringify(data), {
    status,
    headers: { "Content-Type": "application/json" },
  });
}

function makeTenant(slug: string, profile: BusinessProfile, companies = ["US01"]): TenantSummary {
  return {
    slug,
    legal_name: `${slug} Industrial`,
    business_profile: profile,
    schema_version: 2,
    last_seq: 42,
    event_count: 42,
    companies,
    wal_mode: true,
    reader_pool_size: 4,
  };
}

function LiveOpsBoot({
  tenant,
  tenants,
  hanaCoverage,
  children,
}: {
  tenant: string;
  tenants: TenantSummary[];
  hanaCoverage?: Record<string, unknown>;
  children: React.ReactNode;
}) {
  const {
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    setLiveHanaMetaForTenant,
  } = useAppState();
  const [ready, setReady] = useState(false);

  useEffect(() => {
    setTenants(tenants);
    setActiveTenant(tenant);
    setIsLiveServerConnected(true);
    setAuthUser({ email: "ops@bomcad.test", display_name: "Ops Manager" });
    if (hanaCoverage) {
      setLiveHanaMetaForTenant(
        tenant,
        buildHanaMetaFromCoverage(hanaCoverage, tenant, tenants[0]?.companies ?? []),
      );
    } else {
      setLiveHanaMetaForTenant(tenant, null);
    }
    setReady(true);
  }, [
    tenant,
    tenants,
    hanaCoverage,
    setTenants,
    setActiveTenant,
    setIsLiveServerConnected,
    setAuthUser,
    setLiveHanaMetaForTenant,
  ]);

  if (!ready) return null;
  return (
    <>
      {children}
      <ToastStack />
    </>
  );
}

function renderLiveOps(
  tenant: string,
  profile: BusinessProfile,
  node: React.ReactNode,
  opts?: { companies?: string[]; hanaCoverage?: Record<string, unknown> },
) {
  const qc = new QueryClient({
    defaultOptions: { queries: { retry: false } },
  });
  const tenants = [makeTenant(tenant, profile, opts?.companies ?? ["US01"])];
  return render(
    <QueryClientProvider client={qc}>
      <AppStateProvider>
        <LiveOpsBoot tenant={tenant} tenants={tenants} hanaCoverage={opts?.hanaCoverage}>
          {node}
        </LiveOpsBoot>
      </AppStateProvider>
    </QueryClientProvider>,
  );
}

describe("Operations Area Live HTTP Wire-Contract Suite", () => {
  afterEach(() => {
    vi.restoreAllMocks();
    localStorage.clear();
  });

  it("PlanningApsView renders ekbe_timeline object array & subcontract_summary object safely (no React crash, no [object Object])", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/hana/mrp/plan")) {
        return jsonResp({
          ok: true,
          data: {
            as_of_date: "2026-06-15",
            phantom_planned_order_count: 0,
            explosions: [],
          },
        });
      }
      if (url.pathname.endsWith("/hana/procure/orders")) {
        return jsonResp({
          ok: true,
          data: {
            orders: [
              {
                ebeln: "4500999001",
                plant: "DE11",
                company: "DE10",
                currency: "EUR",
                vendor_id: "V-NORD-SUB",
                vendor_name: "Nordic Heat Treat GmbH",
                material: "NH-SHAFT-316",
                pstyp: "Subcontract (L)",
                ordered_qty: "100",
                unit_price: { amount: "250.00", currency: "EUR" },
                po_total: { amount: "25000.00", currency: "EUR" },
                net_received_qty: "60",
                open_gr_qty: "40",
                invoiced_qty: "60",
                gr_ir_imbalance_qty: "0",
                gr_ir_imbalance_value: { amount: "0.00", currency: "EUR" },
                eord_blocked: false,
                eord_note: "EORD Active",
                ekbe_timeline: [
                  {
                    posting_date: "2026-05-10",
                    doc_number: "500001234",
                    bwart: "101",
                    hist_type: "goods_receipt",
                    signed_qty: "60",
                    signed_amount: { amount: "15000.00", currency: "EUR" },
                  },
                  {
                    posting_date: "2026-05-12",
                    doc_number: "510560099",
                    hist_type: "invoice_receipt",
                    signed_qty: "60",
                    signed_amount: "15000.00",
                    currency: "EUR",
                  },
                ],
                subcontract_summary: {
                  component_matnr: "NH-FORGING-316",
                  issued_541_qty: "100",
                  consumed_543_qty: "60",
                  finished_101_qty: "60",
                  remaining_po_mslb_qty: "40",
                  gl_1315_delta: "0.00",
                  is_reconciled: true,
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/hana/ops/wm-pm-qm")) {
        return jsonResp({ ok: true, data: { warehouse_bins: [], maintenance_orders: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("nordhavn-hana", "enterprise_mfg", <PlanningApsView />, {
      companies: ["DE10"],
      hanaCoverage: {
        sid: "NHP",
        mandt: "300",
        schema: "SAPHANADB",
        tables_discovered: 98,
        tables_imported: 98,
        companies: ["DE10"],
        plants: ["DE11"],
      },
    });

    const poCard = await screen.findByTestId("hana-po-4500999001");
    expect(poCard.textContent).toContain("BWART 101");
    expect(poCard.textContent).toContain("#500001234");
    expect(poCard.textContent).toContain("#510560099");
    expect(poCard.textContent).toContain("Comp NH-FORGING-316");
    expect(poCard.textContent).toContain("541 Issued 100");
    expect(poCard.textContent).toContain("543 Consumed 60");
    expect(poCard.textContent).toContain("MSLB Rem 40");
    expect(document.body.textContent).not.toContain("[object Object]");
  });

  it("PlanningApsView maps Md07Row plant_id/action_priority/planned_orders_count and sends real non-empty deltas to /mrp/what-if", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/master/plants")) {
        return jsonResp({ ok: true, data: { items: [{ id: "RW-01", data: { plant_id: "RW-01" } }] } });
      }
      if (url.pathname.endsWith("/mrp/md04")) {
        return jsonResp({ ok: true, data: { mrp: { planned_orders: [], exceptions: [] } } });
      }
      if (url.pathname.endsWith("/mrp/md07")) {
        return jsonResp({
          ok: true,
          data: {
            cockpit: {
              planning_date: "2026-06-15",
              critical_count: 1,
              warning_count: 0,
              healthy_count: 0,
              rows: [
                {
                  part_id: "PRT-SHAFT-90",
                  plant_id: "RW-01",
                  mrp_controller: "MC1",
                  llc: 0,
                  on_hand: "4",
                  safety_stock: "10",
                  total_demand: "30",
                  total_scheduled_receipts: "0",
                  total_planned_order_qty: "36",
                  planned_orders_count: 3,
                  firmed_orders_count: 1,
                  action_priority: "critical",
                  exception_group_counts: { "7": 2 },
                  total_exceptions: 2,
                  convertible_pr_order_ids: [],
                  convertible_wo_order_ids: ["PLO-9001"],
                },
              ],
            },
          },
        });
      }
      if (url.pathname.endsWith("/mrp/cm25")) {
        return jsonResp({
          ok: true,
          data: {
            work_centers: [{ work_center_id: "WC-VF4", name: "Haas VF-4", plant_id: "RW-01", utilization_pct: 82 }],
            scheduled_operations: [],
            pm_outages: [],
            bottleneck_work_centers: [],
          },
        });
      }
      if (url.pathname.endsWith("/mrp/what-if")) {
        return jsonResp({
          ok: true,
          data: {
            summary: {
              baseline_planned_orders: 3,
              scenario_planned_orders: 5,
              baseline_exceptions: 2,
              scenario_exceptions: 4,
              estimated_spend_delta: "1450.00",
            },
            scenario_aps: { peak_utilization_pct: 94 },
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <PlanningApsView />);

    // MD07 cockpit maps plant_id, action_priority, planned_orders_count
    fireEvent.click(screen.getByRole("button", { name: /MD07 Exceptions/i }));
    await waitFor(() => {
      expect(screen.getByText("PRT-SHAFT-90")).toBeInTheDocument();
    });
    const row = screen.getByText("PRT-SHAFT-90").closest("tr")!;
    expect(row.textContent).toContain("RW-01");
    expect(row.textContent).toMatch(/CRITICAL/i);
    expect(row.textContent).toContain("3");

    // What-If simulator sends real non-empty `deltas[]`
    fireEvent.click(screen.getByRole("button", { name: /^What-If$/i }));
    fireEvent.click(await screen.findByTestId("run-whatif-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/mrp/what-if"))).toBe(true);
    });
    const whatIfReq = requests.find((r) => r.path.endsWith("/mrp/what-if"))!;
    const whatIfBody = whatIfReq.body as {
      include_aps: boolean;
      deltas: Array<Record<string, unknown>>;
    };
    expect(whatIfBody.include_aps).toBe(true);
    expect(Array.isArray(whatIfBody.deltas)).toBe(true);
    expect(whatIfBody.deltas.length).toBeGreaterThanOrEqual(2);
    expect(whatIfBody.deltas.some((d) => "add_rush_order" in d)).toBe(true);
    expect(whatIfBody.deltas.some((d) => "work_center_outage" in d)).toBe(true);
  });

  it("InventoryRemnantsView decodes restricted StockBucket { kind } variants honestly, flags Missing MTR, and sends order_id + saw_kerf_override_in on Cut", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({
          ok: true,
          data: {
            positions: [
              {
                part_id: "PART-QUAR-1",
                plant: "US-01",
                storage_location: "QA-HOLD",
                bucket: { kind: "Quarantine" },
                lot_id: "LOT-Q1",
                on_hand: "12.000000",
                available: "0.000000",
                total_value: "960.00",
              },
              {
                part_id: "PART-ESTOCK-2",
                plant: "US-01",
                storage_location: "MTO",
                bucket: { kind: "SalesOrderEStock", sales_order_id: "SO-7788" },
                lot_id: "LOT-E2",
                on_hand: "8.000000",
                available: "8.000000",
                total_value: "1200.00",
              },
              {
                part_id: "PART-SUBCON-3",
                plant: "US-01",
                storage_location: "EXT",
                bucket: { kind: "AtSubcontractor", vendor_id: "V-ANODIZE" },
                lot_id: "LOT-O3",
                on_hand: "25.000000",
                available: "25.000000",
                total_value: "2500.00",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/remnants")) {
        return jsonResp({
          ok: true,
          data: {
            remnants: [
              {
                remnant_id: "REM-NO-MTR",
                alloy: "6061-T6",
                cross_section: { shape: "round", diameter_in: "2.000" },
                heat_number: "HT-991",
                mtr_attachment_id: null,
                remaining_length_in: "48.000000",
                original_length_in: "144.000000",
                saw_kerf_in: "0.125000",
                rack_location: "RACK-A2",
                status: "available",
              },
              {
                remnant_id: "REM-WITH-MTR",
                alloy: "17-4PH",
                cross_section: { shape: "round", diameter_in: "1.500" },
                heat_number: "HT-992",
                mtr_attachment_id: "MTR-2026-88",
                remaining_length_in: "72.000000",
                original_length_in: "144.000000",
                saw_kerf_in: "0.125000",
                rack_location: "RACK-B1",
                status: "available",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/remnants/cut")) {
        return jsonResp({
          ok: true,
          data: { remnant: { remnant_id: "REM-NO-MTR", remaining_length_in: "30.625000" } },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <InventoryRemnantsView />);

    // Screen 1 is now plain "Parts & Stock on Shelf" with honest non-lying restricted bucket badges
    const shelfPanel = await screen.findByTestId("inv-shelf-panel");
    await waitFor(() => {
      expect(within(shelfPanel).getByTestId("shelf-row-PART-QUAR-1")).toBeInTheDocument();
    });

    // Every restricted bucket decodes accurately and is NEVER mislabeled "Unrestricted"
    const quarRow = within(shelfPanel).getByTestId("shelf-row-PART-QUAR-1");
    expect(quarRow.textContent).toContain("Quarantine");
    expect(quarRow.textContent).not.toContain("Unrestricted");

    const estockRow = within(shelfPanel).getByTestId("shelf-row-PART-ESTOCK-2");
    expect(estockRow.textContent).toContain("Sales Order E-Stock");
    expect(estockRow.textContent).toContain("SO-7788");
    expect(estockRow.textContent).not.toContain("Unrestricted");

    const subconRow = within(shelfPanel).getByTestId("shelf-row-PART-SUBCON-3");
    expect(subconRow.textContent).toContain("At Subcontractor (O)");
    expect(subconRow.textContent).toContain("V-ANODIZE");
    expect(subconRow.textContent).not.toContain("Unrestricted");

    // Switch to Bar Remnants tab to verify honest Missing MTR badge & saw-cut wire contract
    fireEvent.click(screen.getByTestId("inv-tab-remnants"));
    const remnantsPanel = await screen.findByTestId("inv-remnants-panel");
    const noMtrRow = (await within(remnantsPanel).findByText("REM-NO-MTR")).closest("tr")!;
    expect(noMtrRow.textContent).toContain("Missing MTR");

    const withMtrRow = within(remnantsPanel).getByText("REM-WITH-MTR").closest("tr")!;
    expect(withMtrRow.textContent).toContain("MTR-2026-88");
    expect(withMtrRow.textContent).not.toContain("Missing MTR");

    // Cut remnant sends `order_id` and `saw_kerf_override_in`
    fireEvent.change(screen.getByLabelText(/Work Order ID for saw cut/i), {
      target: { value: "WO-9901" },
    });
    fireEvent.change(screen.getByLabelText(/Blank count/i), { target: { value: "2" } });
    fireEvent.change(screen.getByLabelText(/Cut length inches/i), {
      target: { value: "8.500000" },
    });
    fireEvent.change(screen.getByLabelText(/Saw kerf override inches/i), {
      target: { value: "0.187500" },
    });

    fireEvent.click(within(noMtrRow).getByRole("button", { name: /Cut/i }));

    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/ledger/remnants/cut"))).toBe(true);
    });
    const cutReq = requests.find((r) => r.path.endsWith("/ledger/remnants/cut"))!;
    expect(cutReq.body).toEqual({
      company: "US01",
      remnant_id: "REM-NO-MTR",
      order_id: "WO-9901",
      blank_count: 2,
      blank_length_in: "8.500000",
      saw_kerf_override_in: "0.187500",
    });
  });

  it("ShopFloorMesView sends exact C8 ClockAction variants and ScrapAndRemakeInput { seq, scrap_qty, scrap_date, reason }", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "WO-501",
                version: 1,
                archived: false,
                data: {
                  id: "WO-501",
                  item_id: "PRT-10",
                  plant_id: "RW-01",
                  status: "in_progress",
                  qty_ordered: "20",
                  qty_completed: "5",
                },
              },
              {
                id: "WO-502",
                version: 1,
                archived: false,
                data: {
                  id: "WO-502",
                  item_id: "PRT-20",
                  plant_id: "RW-01",
                  status: "released",
                  qty_ordered: "10",
                  qty_completed: "0",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/mes/executions")) {
        return jsonResp({
          ok: true,
          data: {
            executions: [
              {
                work_order_id: "WO-501",
                routing_step_seq: 10,
                station_id: "WC-VF4",
                status: "running",
                phase: "run",
                good_qty: "5",
                scrap_qty: "0",
              },
              {
                work_order_id: "WO-502",
                routing_step_seq: 20,
                station_id: "WC-NLX",
                status: "paused",
                phase: "setup",
                good_qty: "0",
                scrap_qty: "0",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ops/work-orders")) {
        return jsonResp({ ok: true, data: { work_orders: [] } });
      }
      if (url.pathname.endsWith("/mes/clock")) {
        return jsonResp({ ok: true, data: { recorded: true } });
      }
      if (url.pathname.endsWith("/ops/scrap-remake")) {
        return jsonResp({ ok: true, data: { remake_queued: true } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />);

    await waitFor(() => {
      expect(screen.getByRole("group", { name: "Clock phase for WO-501" })).toBeInTheDocument();
      expect(screen.getByRole("group", { name: "Clock phase for WO-502" })).toBeInTheDocument();
    });

    const wo501Card = screen
      .getByRole("group", { name: "Clock phase for WO-501" })
      .closest(".card") as HTMLElement;
    const wo502Card = screen
      .getByRole("group", { name: "Clock phase for WO-502" })
      .closest(".card") as HTMLElement;

    // 1. start_setup
    fireEvent.click(within(wo501Card).getByRole("button", { name: /^Setup$/i }));
    // 2. start_run
    fireEvent.click(within(wo501Card).getByRole("button", { name: /^Run$/i }));
    // 3. start_unattended_spindle (NO station_id!)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Unattended Spindle/i }));
    // 4. pause (paused_at + reason, NO started_at!)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Clock Out/i }));
    // 5. resume on paused WO-502 (resumed_at!)
    fireEvent.click(within(wo502Card).getByRole("button", { name: /Clock In/i }));
    // 6. complete_operation (completed_at + good_qty + scrap_qty strings!)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Complete Op/i }));
    const confirmComplete = await screen.findByRole("button", { name: /Confirm Completion/i });
    fireEvent.click(confirmComplete);
    // 7. scrap-remake (seq, scrap_qty, scrap_date, reason)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Scrap \+ Remake/i }));

    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/mes/clock"))).toHaveLength(6);
      expect(requests.some((r) => r.path.endsWith("/ops/scrap-remake"))).toBe(true);
    });

    const clockBodies = requests
      .filter((r) => r.path.endsWith("/mes/clock"))
      .map((r) => r.body as Record<string, unknown>);

    expect(clockBodies[0]).toMatchObject({
      action: "start_setup",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      station_id: "WC-VF4",
      started_at: expect.any(String),
    });
    expect(clockBodies[0]).not.toHaveProperty("operator_id");

    expect(clockBodies[1]).toMatchObject({
      action: "start_run",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      station_id: "WC-VF4",
      started_at: expect.any(String),
    });

    // C8: StartUnattendedSpindle takes NO station_id
    expect(clockBodies[2]).toMatchObject({
      action: "start_unattended_spindle",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      started_at: expect.any(String),
    });
    expect(clockBodies[2]).not.toHaveProperty("station_id");

    // C8: Pause requires paused_at + reason (NOT started_at)
    expect(clockBodies[3]).toMatchObject({
      action: "pause",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      paused_at: expect.any(String),
      reason: expect.any(String),
    });
    expect(clockBodies[3]).not.toHaveProperty("started_at");

    // C8: Resume requires resumed_at
    expect(clockBodies[4]).toMatchObject({
      action: "resume",
      work_order_id: "WO-502",
      routing_step_seq: 20,
      resumed_at: expect.any(String),
    });

    // C8: CompleteOperation requires completed_at + string good_qty & scrap_qty
    expect(clockBodies[5]).toMatchObject({
      action: "complete_operation",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      completed_at: expect.any(String),
      good_qty: expect.any(String),
      scrap_qty: "0",
    });

    // ScrapAndRemakeInput exact contract
    const scrapReq = requests.find((r) => r.path.endsWith("/ops/scrap-remake"))!;
    expect(scrapReq.body).toEqual({
      company: "US01",
      work_order_id: "WO-501",
      seq: 10,
      scrap_qty: "1",
      scrap_date: expect.stringMatching(/^\d{4}-\d{2}-\d{2}$/),
      reason: expect.any(String),
    });
  });

  it("PendingReviewView renders 4 honest states, calls batch-approve THEN execute, and wires all 3 deterministic analyzers with zero chatbot UI", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/proposals") && method === "GET") {
        return jsonResp({
          ok: true,
          data: {
            proposals: [
              {
                id: "PROP-PEND",
                area: "operations",
                kind: "po_draft",
                title: "Expedite 304SS Bar PO",
                summary: "Clear shortage on WO-1",
                status: "verified",
                proposed_by: "shortage-analyzer",
                verification: { passed: true, checks: [{ code: "PO_OK", passed: true, message: "Valid" }] },
              },
              {
                id: "PROP-APPR",
                area: "books",
                kind: "journal_post",
                title: "Post Accrued Utilities JE",
                summary: "Approved, awaiting execution",
                status: "approved",
                approved_by: "controller@bomcad.test",
                verification: { passed: true, checks: [{ code: "GL_BAL", passed: true, message: "Balanced" }] },
              },
              {
                id: "PROP-EXEC",
                area: "engineering",
                kind: "eco_draft",
                title: "Release Rev C Drawing",
                summary: "Executed cleanly",
                status: "executed",
                executed_at: "2026-06-14T12:00:00Z",
                verification: { passed: true, checks: [{ code: "CAD_OK", passed: true, message: "Verified" }] },
              },
              {
                id: "PROP-REJ",
                area: "operations",
                kind: "po_draft",
                title: "Duplicate Freight PO",
                summary: "Rejected duplicate",
                status: "rejected",
                rejection_reason: "Duplicate of PO-4418",
                verification: { passed: true, checks: [] },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/proposals/batch-approve")) {
        return jsonResp({ ok: true, data: { proposals: [{ id: "PROP-PEND", status: "approved" }] } });
      }
      if (url.pathname.endsWith("/proposals/PROP-PEND/execute")) {
        return jsonResp({ ok: true, data: { id: "PROP-PEND", status: "executed" } });
      }
      if (url.pathname.endsWith("/analyzers/shortage")) {
        return jsonResp({ ok: true, data: { report: { recommendations: [{ id: "R1" }] }, staged_proposals: [] } });
      }
      if (url.pathname.endsWith("/analyzers/invoice-match")) {
        return jsonResp({ ok: true, data: { invoices_analyzed: 1, matched_count: 1, blocked_count: 0, staged_proposals: [] } });
      }
      if (url.pathname.endsWith("/analyzers/sap-audit")) {
        return jsonResp({ ok: true, data: { anomalies_count: 2, staged_proposals: [] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <PendingReviewView />);

    await waitFor(() => {
      expect(screen.getByTestId("proposal-status-PROP-PEND")).toBeInTheDocument();
    });

    // 4 honest lifecycle states — NEVER mislabel unexecuted `approved` as "Approved & Executed"!
    expect(screen.getByTestId("proposal-status-PROP-PEND")).toHaveTextContent(
      "Verified",
    );
    const approvedBadge = screen.getByTestId("proposal-status-PROP-APPR");
    expect(approvedBadge).toHaveTextContent("Approved — Ready to Execute");
    expect(approvedBadge.textContent).not.toContain("Approved & Executed");
    expect(screen.getByTestId("execute-now-btn-PROP-APPR")).toBeInTheDocument();

    expect(screen.getByTestId("proposal-status-PROP-EXEC")).toHaveTextContent("Executed");
    expect(screen.getByTestId("proposal-status-PROP-REJ")).toHaveTextContent("Rejected");

    // Zero chatbot / AI-crutch UI anywhere in DOM
    expect(document.body.textContent).not.toMatch(/Ask your agent|Copy Pick|Revision requests|Chat with AI/i);

    // Batch Approve calls `/proposals/batch-approve` FIRST, then `/proposals/{id}/execute` SECOND
    fireEvent.click(screen.getByTestId("batch-approve-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/proposals/PROP-PEND/execute"))).toBe(true);
    });
    const approveIdx = requests.findIndex((r) => r.path.endsWith("/proposals/batch-approve"));
    const executeIdx = requests.findIndex((r) => r.path.endsWith("/proposals/PROP-PEND/execute"));
    expect(approveIdx).toBeGreaterThanOrEqual(0);
    expect(executeIdx).toBeGreaterThan(approveIdx);
    expect(requests[approveIdx].body).toEqual({ proposal_ids: ["PROP-PEND"] });

    // All 3 deterministic analyzer buttons wired cleanly
    fireEvent.click(screen.getByTestId("run-shortage-analyzer-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/analyzers/shortage"))).toBe(true);
    });

    fireEvent.click(screen.getByTestId("run-sap-audit-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/analyzers/sap-audit"))).toBe(true);
    });

    fireEvent.click(screen.getByTestId("run-invoice-match-btn"));
    const invModal = await screen.findByTestId("invoice-match-modal");
    fireEvent.change(within(invModal).getByLabelText(/Raw XML \/ EDI \/ IDoc Payload/i), {
      target: { value: "<Invoice><ID>INV-99</ID></Invoice>" },
    });
    fireEvent.click(within(invModal).getByTestId("submit-invoice-match-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/analyzers/invoice-match"))).toBe(true);
    });
  });

  it("IntegrationsImportView enforces C10 (zero 'hdb' in HANA source dropdown) and 2-step Dry-Run -> Commit (commit: true)", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });

      if (url.pathname.endsWith("/integrations/status")) {
        return jsonResp({ ok: true, data: { adapters: [] } });
      }
      if (url.pathname.endsWith("/integrations/credentials")) {
        return jsonResp({ ok: true, data: { credentials: [] } });
      }
      if (url.pathname.endsWith("/migrations/quickbooks")) {
        const committed = Boolean((parsedBody as Record<string, unknown>)?.commit);
        return jsonResp({
          ok: true,
          data: {
            balanced: true,
            trial_balance_debits: "12500.00",
            trial_balance_credits: "12500.00",
            accounts_persisted: 18,
            committed,
          },
        });
      }
      if (url.pathname.endsWith("/migrations/sap")) {
        const committed = Boolean((parsedBody as Record<string, unknown>)?.commit);
        return jsonResp({ ok: true, data: { blocked: false, items_persisted: 4, committed } });
      }
      if (url.pathname.endsWith("/hana/coverage")) {
        return jsonResp({ ok: true, data: {} });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const { container } = renderLiveOps("nordhavn-ent", "enterprise_mfg", <IntegrationsImportView />);

    // 1. 2-step QuickBooks Dry-Run (commit: false) -> Commit (commit: true)
    const qbCsv = "Date,Account,Debit,Credit\n2026-06-01,1100,12500.00,0.00\n";
    const fileInputs = container.querySelectorAll('input[type="file"]');
    const qbInput = fileInputs[0] as HTMLInputElement;
    const qbFile = new File([qbCsv], "qbo-gl-2026.csv", { type: "text/csv" });
    Object.defineProperty(qbFile, "text", { value: async () => qbCsv });
    fireEvent.change(qbInput, { target: { files: [qbFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("migration-dry-run-panel")).toBeInTheDocument();
    });
    const qbCallsAfterDryRun = requests.filter((r) => r.path.endsWith("/migrations/quickbooks"));
    expect(qbCallsAfterDryRun).toHaveLength(1);
    expect((qbCallsAfterDryRun[0].body as Record<string, unknown>).commit).toBe(false);

    fireEvent.click(screen.getByTestId("commit-migration-btn"));
    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/migrations/quickbooks"))).toHaveLength(2);
    });
    const qbCallsAfterCommit = requests.filter((r) => r.path.endsWith("/migrations/quickbooks"));
    expect((qbCallsAfterCommit[1].body as Record<string, unknown>).commit).toBe(true);

    // 2. SAP LTMC preserves T10 text on dry-run AND commits with commit: true
    const maraCsv = "MATNR,MAKTX\nP-100,Valve Housing\n";
    const sapInput = fileInputs[1] as HTMLInputElement;
    const sapFile = new File([maraCsv], "MARA.csv", { type: "text/csv" });
    Object.defineProperty(sapFile, "text", { value: async () => maraCsv });
    fireEvent.change(sapInput, { target: { files: [sapFile] } });

    await waitFor(() => {
      expect(screen.getByTestId("migration-import-log")).toHaveTextContent(
        /SAP LTMC pre-check completed for MARA\.csv/i,
      );
    });
    fireEvent.click(screen.getByTestId("commit-migration-btn"));
    await waitFor(() => {
      const sapCalls = requests.filter((r) => r.path.endsWith("/migrations/sap"));
      expect(sapCalls).toHaveLength(2);
      expect((sapCalls[0].body as Record<string, unknown>).commit).toBe(false);
      expect((sapCalls[1].body as Record<string, unknown>).commit).toBe(true);
    });

    // 3. C10: HANA Source dropdown has ZERO "hdb" option and exposes all 6 supported source kinds
    fireEvent.click(screen.getByTestId("hana-sandbox-tab"));
    fireEvent.click(await screen.findByTestId("hana-connect-open-btn"));
    const sourceSelect = await screen.findByTestId("hana-source-kind-select");
    const optionValues = Array.from(sourceSelect.querySelectorAll("option")).map((o) => o.value);
    expect(optionValues).not.toContain("hdb");
    expect(optionValues).toEqual([
      "http_sql",
      "postgres",
      "sqlite",
      "csv_dir",
      "csv_tables",
      "bkq_fixture",
    ]);
  });
});
