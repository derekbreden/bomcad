import { cleanup, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { afterEach, describe, expect, it, vi } from "vitest";
import { jsonResp, renderLive } from "../../../test/liveView";
import { ShopView } from "./ShopView";
import { buildShopWorkOrders, execKey } from "./shopTypes";

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("buildShopWorkOrders multi-op keying", () => {
  it("keeps concurrent operations on the same work order distinct instead of collapsing to one op", () => {
    const orders = buildShopWorkOrders({
      masterWos: [{
        id: "WO-104",
        data: { id: "WO-104", item_id: "BRK-104", status: "in_progress", qty_ordered: "10", plant_id: "RP01-01" },
      }],
      opsWos: [{
        id: "WO-104",
        operations: [
          {
            seq: 10, description: "Laser & Mill", work_center_id: "WC-LASER",
            setup_minutes: "20", run_minutes_per_unit: "8", confirmed_good_qty: "4",
            confirmed_scrap_qty: "0", released_to_next_qty: "4", unreleased_good_qty: "0",
            input_available_qty: "10", min_send_ahead: "4", auto_release_on_confirm: false,
          },
          {
            seq: 20, description: "Weld & Deburr", work_center_id: "WC-WELD",
            setup_minutes: "15", run_minutes_per_unit: "12", confirmed_good_qty: "2",
            confirmed_scrap_qty: "0", released_to_next_qty: "0", unreleased_good_qty: "2",
            input_available_qty: "4", min_send_ahead: "2", auto_release_on_confirm: false,
          },
        ],
      }],
      executions: [
        { execution_id: "WO-104:10", work_order_id: "WO-104", routing_step_seq: 10, status: "running", phase: "run", station_id: "ST-LASER-1", good_qty: "4" },
        { execution_id: "WO-104:20", work_order_id: "WO-104", routing_step_seq: 20, status: "paused", phase: "run", station_id: "ST-WELD-1", good_qty: "2" },
      ],
      gates: [],
      items: [],
      routings: [],
      ecos: [],
    });

    expect(orders).toHaveLength(1);
    expect(orders[0].operations).toHaveLength(2);
    expect(orders[0].operations[0].key).toBe(execKey("WO-104", 10, null));
    expect(orders[0].operations[1].key).toBe(execKey("WO-104", 20, null));
    expect(orders[0].operations[0].status).toBe("Running");
    expect(orders[0].operations[1].status).toBe("Paused");
    expect(orders[0].operations[1].unreleasedGood).toBe(2);
  });
});

describe("ShopView new MES routes", () => {
  it("supports structured pause with breakdown, partial transfer, QA unlock, genealogy, and OEE/outbox", async () => {
    const requests: Array<{ method: string; path: string; body?: Record<string, unknown> }> = [];

    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const body = typeof init?.body === "string" && init.body ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, body });

      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({
          ok: true,
          data: {
            items: [{
              id: "WO-200",
              version: 1,
              archived: false,
              data: {
                id: "WO-200",
                item_id: "BRK-104",
                description: "10 custom brackets",
                plant_id: "RP01-01",
                status: "in_progress",
                qty_ordered: "10",
                ownership: { ExternalErp: { system: "SAP", external_order_id: "SAP-9001", suppress_local_gl: true } },
              },
            }],
          },
        });
      }
      if (url.pathname.endsWith("/ops/work-orders")) {
        return jsonResp({
          ok: true,
          data: {
            work_orders: [{
              id: "WO-200",
              operations: [
                {
                  seq: 10, description: "Laser", work_center_id: "WC-LASER",
                  setup_minutes: "20", run_minutes_per_unit: "8", confirmed_good_qty: "5",
                  confirmed_scrap_qty: "0", released_to_next_qty: "0", unreleased_good_qty: "5",
                  input_available_qty: "10", min_send_ahead: "4", auto_release_on_confirm: false,
                },
                {
                  seq: 20, description: "Weld", work_center_id: "WC-WELD",
                  setup_minutes: "15", run_minutes_per_unit: "10", confirmed_good_qty: "0",
                  confirmed_scrap_qty: "0", released_to_next_qty: "0", unreleased_good_qty: "0",
                  input_available_qty: "0", min_send_ahead: null, auto_release_on_confirm: false,
                },
              ],
            }],
          },
        });
      }
      if (url.pathname.endsWith("/mes/executions")) {
        return jsonResp({
          ok: true,
          data: {
            executions: [{
              execution_id: "WO-200:10",
              work_order_id: "WO-200",
              routing_step_seq: 10,
              station_id: "ST-LASER-1",
              work_center_id: "WC-LASER",
              status: "running",
              phase: "run",
              good_qty: "5",
              released_to_next_qty: "0",
            }],
          },
        });
      }
      if (url.pathname.endsWith("/mes/gates")) {
        return jsonResp({
          ok: true,
          data: {
            gates: [{
              work_order_id: "WO-200",
              routing_step_seq: 20,
              blocked: true,
              blocking_ncr_id: "NCR-88",
              allows_downstream: false,
              gate: "blocked_by_ncr",
            }],
            quarantine_intents: [],
          },
        });
      }
      if (url.pathname.endsWith("/mes/stations")) {
        return jsonResp({
          ok: true,
          data: {
            stations: [{
              station_id: "ST-LASER-1",
              company: "RP01",
              plant: "RP01-01",
              work_center_id: "WC-LASER",
              display_name: "Fiber Laser 1",
              active_operator: null,
              touch_kiosk_mode: true,
              queue: [],
              next_ready: null,
            }],
          },
        });
      }
      if (url.pathname.endsWith("/mes/genealogy")) {
        return jsonResp({ ok: true, data: { links: [], frozen_as_built: [] } });
      }
      if (url.pathname.endsWith("/mes/oee")) {
        return jsonResp({
          ok: true,
          data: {
            report: {
              planned_production_minutes: "400",
              run_minutes: "340",
              ideal_run_minutes: "306",
              planned_downtime_minutes: "40",
              unplanned_downtime_minutes: "60",
              good_qty: "48",
              scrap_qty: "2",
              availability_pct: "85.0",
              performance_pct: "90.0",
              quality_pct: "96.0",
              oee_pct: "73.4",
              six_big_losses: [{ loss: "equipment_failure", label: "Equipment failure", lost_minutes: "40", share_pct: "66.7", occurrences: 1 }],
              downtime_pareto: [],
              scrap_pareto: [],
              by_work_center: [],
            },
          },
        });
      }
      if (url.pathname.endsWith("/mes/external/outbox")) {
        return jsonResp({
          ok: true,
          data: {
            events: [{
              event_id: "OUT-1",
              sequence: 1,
              company: "RP01",
              plant: "RP01-01",
              system: "SAP",
              external_order_id: "SAP-9001",
              work_order_id: "WO-200",
              kind: "confirmation",
              source_event_type: "wo.confirmed",
              occurred_at: "2026-12-19T12:00:00Z",
              payload: {},
              status: "pending",
              attempts: 0,
            }],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLive("redstone-precision", "cnc_job_shop", <ShopView />, {
      capabilities: { can_post_stock: true, can_release_production: true, can_manage_quality: true },
    });

    // 1. Partial transfer button releases confirmed good units from OP10 -> OP20
    const op10Row = await screen.findByTestId("shop-op-row-WO-200-10");
    fireEvent.click(within(op10Row).getByRole("button", { name: /Release 5/i }));
    await waitFor(() => {
      expect(requests.some(r => r.path.endsWith("/mes/transfers") && r.body?.from_seq === 10 && r.body?.to_seq === 20)).toBe(true);
    });

    // 2. Structured pause modal sends category + reason_code + report_breakdown
    fireEvent.click(within(op10Row).getByRole("button", { name: /Clock Out/i }));
    fireEvent.click(await screen.findByRole("button", { name: "Equipment breakdown" }));
    fireEvent.click(screen.getByTestId("confirm-pause-op-btn"));
    await waitFor(() => {
      const pauseReq = requests.find(r => r.path.endsWith("/mes/clock") && r.body?.action === "pause");
      expect(pauseReq?.body).toMatchObject({
        category: "equipment_breakdown",
        reason_code: "DT-BREAKDOWN",
        report_breakdown: true,
      });
    });

    // 3. Stations & Dispatch tab -> MRB Unlock QA gate
    fireEvent.click(screen.getByTestId("shop-tab-stations"));
    fireEvent.click(await screen.findByRole("button", { name: /MRB Unlock/i }));
    await waitFor(() => {
      expect(requests.some(r => r.path.endsWith("/mes/qa/unlock") && r.body?.ncr_id === "NCR-88")).toBe(true);
    });

    // 4. OEE & Downtime tab -> shows OEE + External-ERP Outbox Ack
    fireEvent.click(screen.getByTestId("shop-tab-oee"));
    expect(await screen.findByText("73.4%")).toBeTruthy();
    fireEvent.click(await screen.findByRole("button", { name: /^Ack$/i }));
    await waitFor(() => {
      expect(requests.some(r => r.path.endsWith("/mes/external/outbox/OUT-1/ack") && r.body?.ack === true)).toBe(true);
    });
  });

  it("separates Planner (Release / New WO) vs Operator (Clock / Kit) capabilities in Work Orders table", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              { id: "WO-PLAN-1", version: 1, archived: false, data: { id: "WO-PLAN-1", item_id: "PRT-HUB-01", plant_id: "US01-01", status: "planned", qty_ordered: "10", due_date: "2026-06-20" } },
              { id: "WO-REL-2", version: 1, archived: false, data: { id: "WO-REL-2", item_id: "PRT-HUB-02", plant_id: "US01-01", status: "released", qty_ordered: "5", due_date: "2026-06-21" } },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/mes/executions")) return jsonResp({ ok: true, data: { executions: [] } });
      if (url.pathname.endsWith("/costing")) {
        return jsonResp({
          ok: true,
          data: { quoted_revenue: "1200.00", actual_material_cost: "0.00", actual_total_labor_cost: "0.00", actual_machine_overhead_cost: "0.00", actual_gross_margin_pct: "100.00", qty_completed: "0" },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    const { unmount } = renderLive("ridgeway-cnc", "cnc_job_shop", <ShopView />, {
      capabilities: { can_post_stock: true, can_release_production: false },
    });
    fireEvent.click(screen.getByTestId("shop-tab-orders"));
    await waitFor(() => expect(screen.getByTestId("wo-table-row-WO-REL-2")).toBeInTheDocument());
    expect(screen.queryByTestId("new-work-order-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("wo-release-btn-WO-PLAN-1")).not.toBeInTheDocument();
    expect(screen.getByTestId("wo-clock-in-btn-WO-REL-2")).toBeInTheDocument();
    await waitFor(() => {
      const costingCard = screen.getByTestId("mes-job-costing-card");
      expect(costingCard.textContent).toContain("Gross margin: — (Not started)");
      expect(costingCard.textContent).not.toContain("100%");
    });
    unmount();

    renderLive("ridgeway-cnc", "cnc_job_shop", <ShopView />, {
      capabilities: { can_release_production: true, can_post_stock: false },
    });
    fireEvent.click(screen.getByTestId("shop-tab-orders"));
    await waitFor(() => expect(screen.getByTestId("wo-table-row-WO-PLAN-1")).toBeInTheDocument());
    expect(screen.getByTestId("new-work-order-btn")).toBeInTheDocument();
    expect(screen.getByTestId("wo-release-btn-WO-PLAN-1")).toBeInTheDocument();
    expect(screen.queryByTestId("wo-clock-in-btn-WO-REL-2")).not.toBeInTheDocument();
  });

  it("receives finished goods under one serial number per good unit", async () => {
    const completions: Array<Record<string, unknown>> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({ ok: true, data: { items: [{ id: "WO-SODA-7", version: 1, archived: false, data: { id: "WO-SODA-7", item_id: "SODA-MACHINE", plant_id: "US01-01", status: "released", qty_ordered: "3", due_date: "2026-12-20" } }] } });
      }
      if (url.pathname.endsWith("/ops/work-orders/WO-SODA-7/complete")) {
        completions.push(JSON.parse(String(init?.body)));
        return jsonResp({ ok: true, data: {} });
      }
      if (url.pathname.endsWith("/mes/executions")) return jsonResp({ ok: true, data: { executions: [] } });
      return jsonResp({ ok: true, data: {} });
    });
    renderLive("ridgeway-cnc", "cnc_job_shop", <ShopView />, { capabilities: { can_post_stock: true } });
    fireEvent.click(screen.getByTestId("shop-tab-orders"));

    fireEvent.click((await screen.findAllByRole("button", { name: "Actions for WO-SODA-7" }))[0]);
    fireEvent.click(screen.getByTestId("wo-complete-btn-WO-SODA-7"));
    const drawer = within(await screen.findByTestId("wo-complete-modal"));
    expect(drawer.getByLabelText("Good Quantity Completed")).toHaveValue("3");
    const serials = drawer.getByLabelText("Serial numbers (optional)");
    const receive = drawer.getByRole("button", { name: "Receive Finished Goods" });

    fireEvent.change(serials, { target: { value: "SM-0101\nSM-0102\n" } });
    fireEvent.click(receive);
    expect(await screen.findByText("2 serial numbers for 3 good units. Enter one per unit.")).toBeInTheDocument();
    fireEvent.change(serials, { target: { value: "SM-0101\nSM-0102\nSM-0101" } });
    fireEvent.click(receive);
    expect(await screen.findByText("Serial number SM-0101 is entered twice. Each unit needs its own.")).toBeInTheDocument();
    expect(completions).toHaveLength(0);

    fireEvent.change(serials, { target: { value: " SM-0101\nSM-0102\n\nSM-0103 " } });
    fireEvent.click(receive);
    await waitFor(() => expect(completions).toHaveLength(1));
    expect(completions[0]).toMatchObject({ good_qty: "3", serials: ["SM-0101", "SM-0102", "SM-0103"] });
  });
});
