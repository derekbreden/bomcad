import { afterEach, describe, expect, it, vi } from "vitest";
import { act, fireEvent, screen, waitFor, within } from "@testing-library/react";
import { OpenEscalationsChip } from "../../components/OpenEscalationsChip";
import { BOMCAD_NAV_HINT_EVENT, queueNavHints } from "../../lib/navHints";
import { PlanningApsView } from "./PlanningApsView";
import { poDelivery } from "./PoExpediteDrawer";
import { InventoryRemnantsView } from "./InventoryRemnantsView";
import { ShopFloorMesView } from "./ShopFloorMesView";
import { QualityCertsView } from "./QualityCertsView";
import { SalesCpqView } from "./SalesCpqView";
import { SalesPriceListsDrawer } from "./SalesPriceListsDrawer";
import { MasterDataView } from "./MasterDataView";
import { OpsOverviewView } from "./OpsOverviewView";
import { PoNewRequisitionModal } from "./PoNewRequisitionModal";
import { PendingReviewView } from "./PendingReviewView";
import { IntegrationsImportView } from "./IntegrationsImportView";
import { setShowSapCodes } from "../../lib/preferences";
import { jsonResp, renderLive as renderLiveOps, type CapturedRequest } from "../../test/liveView";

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

    expect(screen.getByRole("heading", { name: /^Planning$/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^Exceptions/i })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: /^Supply & demand$/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^Capacity$/i })).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByText("PRT-SHAFT-90")).toBeInTheDocument();
    });
    const row = screen.getByText("PRT-SHAFT-90").closest("tr")!;
    expect(row.textContent).toContain("RW-01");
    expect(row.previousElementSibling?.textContent).toContain("Critical · 1 part");
    expect(row.textContent).not.toMatch(/Critical/i);
    expect(row.textContent).toContain("3 orders · 36 ea");
    expect(row.textContent).toContain("Short ×2");
    expect(row.textContent).not.toContain("G7");

    fireEvent.click(screen.getByRole("tab", { name: /^What-if$/i }));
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

  it("keeps a purchase request separate from a supplier’s confirmation", () => {
    const line = {
      line_no: 1, item_id: "CAST", description: "Casting", unit_cost: "48", unit: "ea",
      qty_ordered: "40", vendor_promise_date: "2026-12-22",
    };
    const po = {
      id: "PO-5001", company: "MH01", plant_id: "P200", vendor_id: "FORGE", currency: "USD",
      order_date: "2026-12-12", required_date: "2026-12-18", expected_date: "2026-12-22",
      vendor_ack_status: "expedite_requested",
      lines: [{ ...line, line_no: 2, qty_received: "40", vendor_confirmed_date: "2026-12-15" }, line],
    };
    expect(poDelivery(po)).toMatchObject({
      requiredDate: "2026-12-18", confirmedDate: undefined, delta: { label: "Expedite requested" },
    });
    const confirmed = { ...po, vendor_ack_status: "confirmed", vendor_confirmed_date: "2026-12-20" };
    expect(poDelivery(confirmed).delta).toMatchObject({ daysDiff: 2, label: "2 days late" });
    expect(poDelivery({ ...po, vendor_ack_status: "confirmed", lines: [{ ...line, vendor_confirmed_date: "2026-12-19" }] }).confirmedDate)
      .toBe("2026-12-19");
  });

  it("InventoryRemnantsView names held stock by where it is, flags a missing MTR, and sends order_id + saw_kerf_override_in on Cut", async () => {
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

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <InventoryRemnantsView section="stock" />);

    const shelfPanel = await screen.findByTestId("inv-shelf-panel");
    await waitFor(() => {
      expect(within(shelfPanel).getByTestId("shelf-row-PART-QUAR-1")).toBeInTheDocument();
    });

    // Stock that is held somewhere says where, and never reads as on the shelf.
    const quarRow = within(shelfPanel).getByTestId("shelf-row-PART-QUAR-1");
    expect(quarRow.textContent).toContain("12 in quarantine");
    expect(quarRow.textContent).not.toContain("On the shelf");

    const estockRow = within(shelfPanel).getByTestId("shelf-row-PART-ESTOCK-2");
    expect(estockRow.textContent).toContain("Reserved for a customer order");
    expect(estockRow.textContent).toContain("SO-7788");

    const subconRow = within(shelfPanel).getByTestId("shelf-row-PART-SUBCON-3");
    expect(subconRow.textContent).toContain("At a subcontractor");
    expect(subconRow.textContent).toContain("V-ANODIZE");

    // Bar remnants: a missing mill test report is flagged, and a cut sends what the server reads.
    fireEvent.click(screen.getByTestId("inv-tab-remnants"));
    const remnantsPanel = await screen.findByTestId("inv-remnants-panel");
    const noMtrRow = (await within(remnantsPanel).findByText("REM-NO-MTR")).closest("tr")!;
    expect(noMtrRow.textContent).toContain("Missing MTR");

    const withMtrRow = within(remnantsPanel).getByText("REM-WITH-MTR").closest("tr")!;
    expect(withMtrRow.textContent).toContain("MTR-2026-88");
    expect(withMtrRow.textContent).not.toContain("Missing MTR");

    expect(screen.getByLabelText(/Work Order ID for saw cut/i)).toHaveValue("");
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

  it("ShopFloorMesView sends each ClockAction variant and ScrapAndRemakeInput { seq, scrap_qty, scrap_date, reason } as the server reads them", async () => {
    const requests: CapturedRequest[] = [];
    const clocks = new Map([["WO-501", "running"], ["WO-502", "paused"]]);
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
                status: clocks.get("WO-501"),
                phase: "run",
                good_qty: "5",
                scrap_qty: "0",
              },
              {
                work_order_id: "WO-502",
                routing_step_seq: 20,
                station_id: "WC-NLX",
                status: clocks.get("WO-502"),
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
        const { work_order_id, action } = parsedBody;
        clocks.set(work_order_id, action === "pause" ? "paused" : action === "complete_operation" ? "completed" : "running");
        return jsonResp({ ok: true, data: { recorded: true } });
      }
      if (url.pathname.endsWith("/WO-501/costing")) {
        return jsonResp({ ok: true, data: {
          actual_material_cost: "41.25",
          actual_total_labor_cost: "11.00",
          scrap_cost: "7.25",
          actual_total_cost: "52.25",
        } });
      }
      if (url.pathname.endsWith("/ops/scrap-remake")) {
        return jsonResp({ ok: true, data: { remake_queued: true } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />);

    expect(screen.getByRole("tab", { name: /^Work Orders/i })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: /^Cards$/i })).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId("wo-cohv-table")).toBeInTheDocument();
      expect(screen.getByTestId("wo-table-row-WO-501")).toBeInTheDocument();
    });
    expect(screen.getByTestId("wo-table-row-WO-501")).not.toHaveClass("selected");

    expect(screen.getByTestId("wo-table-row-WO-502")).toHaveTextContent("Paused");
    fireEvent.click(screen.getByTestId("wo-view-cards-btn"));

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

    await within(wo501Card).findByText("$52.25");
    expect(wo501Card).toHaveTextContent("Mat $41.25 · Lab $11.00");
    expect(wo502Card).toHaveTextContent("View job cost");
    expect(requests.some(r => r.path.endsWith("/WO-502/costing"))).toBe(false);
    // 1. start_setup
    fireEvent.click(within(wo501Card).getByRole("button", { name: /^Setup$/i }));
    // 2. start_run
    fireEvent.click(within(wo501Card).getByRole("button", { name: /^Run$/i }));
    // 3. start_unattended_spindle (NO station_id!)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Unattended Spindle/i }));
    // 4. pause (paused_at + reason, NO started_at!)
    fireEvent.click(within(wo501Card).getByRole("button", { name: /Clock Out/i }));
    await within(wo501Card).findByText("Paused");
    // 5. resume on paused WO-502 (resumed_at!)
    fireEvent.click(within(wo502Card).getByRole("button", { name: /Clock In/i }));
    await within(wo502Card).findByText("Running");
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

    // StartUnattendedSpindle takes no station_id.
    expect(clockBodies[2]).toMatchObject({
      action: "start_unattended_spindle",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      started_at: expect.any(String),
    });
    expect(clockBodies[2]).not.toHaveProperty("station_id");

    // Pause takes paused_at and a reason.
    expect(clockBodies[3]).toMatchObject({
      action: "pause",
      work_order_id: "WO-501",
      routing_step_seq: 10,
      paused_at: expect.any(String),
      reason: expect.any(String),
    });
    expect(clockBodies[3]).not.toHaveProperty("started_at");

    // Resume takes resumed_at.
    expect(clockBodies[4]).toMatchObject({
      action: "resume",
      work_order_id: "WO-502",
      routing_step_seq: 20,
      resumed_at: expect.any(String),
    });

    // CompleteOperation takes completed_at and good_qty and scrap_qty as strings.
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

  it("PendingReviewView shows four states, approves a batch before applying it, and runs each of the three checks", async () => {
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

    // Four states; an approved request that has not been applied does not read as applied.
    expect(screen.getByTestId("proposal-status-PROP-PEND")).toHaveTextContent("Checks passed");
    const approvedBadge = screen.getByTestId("proposal-status-PROP-APPR");
    expect(approvedBadge).toHaveTextContent("Approved, not applied");
    expect(screen.getByTestId("execute-now-btn-PROP-APPR")).toHaveTextContent("Apply");

    expect(screen.getByTestId("proposal-status-PROP-EXEC")).toHaveTextContent("Applied");
    expect(screen.getByTestId("proposal-status-PROP-REJ")).toHaveTextContent("Rejected");

    // No chat panel on the page.
    expect(document.body.textContent).not.toMatch(/Ask your agent|Copy Pick|Revision requests|Chat with AI/i);

    // Approving a batch calls /proposals/batch-approve, then /proposals/{id}/execute.
    fireEvent.click(screen.getByTestId("batch-approve-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.path.endsWith("/proposals/PROP-PEND/execute"))).toBe(true);
    });
    const approveIdx = requests.findIndex((r) => r.path.endsWith("/proposals/batch-approve"));
    const executeIdx = requests.findIndex((r) => r.path.endsWith("/proposals/PROP-PEND/execute"));
    expect(approveIdx).toBeGreaterThanOrEqual(0);
    expect(executeIdx).toBeGreaterThan(approveIdx);
    expect(requests[approveIdx].body).toEqual({ proposal_ids: ["PROP-PEND"] });

    // Each check calls its own route.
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

  it("IntegrationsImportView checks a migration before committing it, and offers only the SAP sources the server reads", async () => {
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
            accounts_mapped: 18,
            accounts_persisted: 0,
            transactions: 6,
            journals_persisted: committed ? 5 : 0,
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
    const preview = within(screen.getByTestId("migration-dry-run-panel"));
    expect(preview.getByText("Transactions in file").nextElementSibling).toHaveTextContent("6");
    expect(preview.getByText("Accounts matched").nextElementSibling).toHaveTextContent("18");
    const qbCallsAfterDryRun = requests.filter((r) => r.path.endsWith("/migrations/quickbooks"));
    expect(qbCallsAfterDryRun).toHaveLength(1);
    expect((qbCallsAfterDryRun[0].body as Record<string, unknown>).commit).toBe(false);

    fireEvent.click(screen.getByTestId("commit-migration-btn"));
    await waitFor(() => {
      expect(requests.filter((r) => r.path.endsWith("/migrations/quickbooks"))).toHaveLength(2);
    });
    const qbCallsAfterCommit = requests.filter((r) => r.path.endsWith("/migrations/quickbooks"));
    expect((qbCallsAfterCommit[1].body as Record<string, unknown>).commit).toBe(true);

    expect((await preview.findByText("Transactions posted")).nextElementSibling).toHaveTextContent("5");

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

    // 3. The SAP connection offers the six sources the server reads, and no "hdb" driver.
    fireEvent.click(screen.getByTestId("hana-sandbox-tab"));
    fireEvent.click(await screen.findByRole("button", { name: "More SAP actions" }));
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

  it("PlanningApsView shows the load the server reports (0% when idle) on a calendar, and an expedite as requested until the supplier confirms", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/mrp/md07")) {
        return jsonResp({
          ok: true,
          data: {
            cockpit: {
              rows: [
                {
                  part_id: "PRT-GEAR-01",
                  plant_id: "US01-01",
                  mrp_controller: "P01",
                  llc: 0,
                  on_hand: "2",
                  safety_stock: "5",
                  total_demand: "10",
                  total_scheduled_receipts: "8",
                  total_planned_order_qty: "0",
                  planned_orders_count: 0,
                  firmed_orders_count: 0,
                  action_priority: "critical",
                  exception_group_counts: { "3": 1 },
                  total_exceptions: 1,
                  convertible_pr_order_ids: [],
                  convertible_wo_order_ids: [],
                },
              ],
            },
          },
        });
      }
      if (url.pathname.endsWith("/mrp/md04")) {
        return jsonResp({
          ok: true,
          data: {
            mrp: {
              exceptions: [
                {
                  part_id: "PRT-GEAR-01",
                  plant: "US01-01",
                  kind: "reschedule_in",
                  sap_group: 3,
                  reference_id: "PO-2026-0099",
                  date: "2026-06-15",
                  recommended_date: "2026-06-10",
                  qty: "8",
                  message: "Reschedule PO in by 5 days",
                },
              ],
            },
          },
        });
      }
      if (url.pathname.endsWith("/mrp/exceptions/execute")) {
        return jsonResp({
          ok: true,
          data: {
            vendor_ack_status: "expedite_requested",
            document: { id: "PO-2026-0099", vendor_ack_status: "expedite_requested" },
          },
        });
      }
      if (url.pathname.endsWith("/mrp/cm25")) {
        return jsonResp({
          ok: true,
          data: {
            work_centers: [
              {
                work_center_id: "WC-MILL-01",
                name: "Haas VF-2",
                plant_id: "US01-01",
                peak_finite_load_pct: "0",
                avg_finite_utilization_pct: "0",
                peak_unconstrained_load_pct: "0",
              },
              {
                work_center_id: "WC-LATHE-01",
                name: "DMG NLX",
                plant_id: "US01-01",
                peak_finite_load_pct: "74.4",
                avg_finite_utilization_pct: "41.2",
              },
            ],
            scheduled_operations: [
              {
                work_center_id: "WC-MILL-01",
                work_order_id: "WO-701",
                op_seq: 10,
                part_id: "PRT-GEAR-01",
                start_date: "2026-06-10",
                due_date: "2026-06-12",
                duration_minutes: 60,
              },
              {
                work_center_id: "WC-LATHE-01",
                work_order_id: "WO-702",
                op_seq: 20,
                part_id: "PRT-GEAR-01",
                start_date: "2026-06-12",
                due_date: "2026-06-16",
                duration_minutes: 240,
              },
            ],
            pm_outages: [],
            bottleneck_work_centers: [],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <PlanningApsView />, {
      capabilities: { can_edit_planning_params: true },
    });

    // 1. An expedite reads "Expedite requested" until the supplier confirms it.
    const expBtn = await screen.findByTestId("omdu-expedite-PO-2026-0099");
    fireEvent.click(expBtn);
    await waitFor(() => {
      expect(screen.getByTestId("omdu-status-PO-2026-0099")).toHaveTextContent(/Expedite requested/i);
    });

    // 2. CM25 Capacity binds real backend peak_finite_load_pct (0% stays 0%) + calendar axis
    fireEvent.click(screen.getByTestId("planning-tab-cm25"));
    await waitFor(() => {
      expect(screen.getByTestId("cm25-calendar-axis")).toBeInTheDocument();
      expect(screen.getByTestId("cm25-util-WC-MILL-01")).toHaveTextContent("0%");
      expect(screen.getByTestId("cm25-util-WC-MILL-01")).not.toHaveTextContent("53%");
      expect(screen.getByTestId("cm25-util-WC-LATHE-01")).toHaveTextContent("74%");
    });
  });

  it("ShopFloorMesView separates Planner (Release / New WO) vs Operator (Clock / Kit) capabilities in COHV table", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "WO-PLAN-1",
                version: 1,
                archived: false,
                data: {
                  id: "WO-PLAN-1",
                  item_id: "PRT-HUB-01",
                  plant_id: "US01-01",
                  status: "planned",
                  qty_ordered: "10",
                  due_date: "2026-06-20",
                },
              },
              {
                id: "WO-REL-2",
                version: 1,
                archived: false,
                data: {
                  id: "WO-REL-2",
                  item_id: "PRT-HUB-02",
                  plant_id: "US01-01",
                  status: "released",
                  qty_ordered: "5",
                  due_date: "2026-06-21",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/mes/executions")) {
        return jsonResp({ ok: true, data: { executions: [] } });
      }
      if (url.pathname.endsWith("/costing")) {
        return jsonResp({
          ok: true,
          data: {
            quoted_revenue: "1200.00",
            actual_material_cost: "0.00",
            actual_total_labor_cost: "0.00",
            actual_machine_overhead_cost: "0.00",
            actual_gross_margin_pct: "100.00",
            qty_completed: "0",
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    // Operator only (can_post_stock = true, can_release_production = false)
    const { unmount } = renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />, {
      capabilities: { can_post_stock: true, can_release_production: false },
    });
    await waitFor(() => {
      expect(screen.getByTestId("wo-table-row-WO-REL-2")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("new-work-order-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("wo-release-btn-WO-PLAN-1")).not.toBeInTheDocument();
    expect(screen.getByTestId("wo-clock-in-btn-WO-REL-2")).toBeInTheDocument();
    await waitFor(() => {
      const costingCard = screen.getByTestId("mes-job-costing-card");
      expect(costingCard.textContent).toContain("Job costing");
      expect(costingCard.textContent).toContain("Gross margin: — (Not started)");
      expect(costingCard.textContent).not.toContain("100%");
    });
    unmount();

    // Planner only (can_release_production = true, can_post_stock = false)
    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />, {
      capabilities: { can_release_production: true, can_post_stock: false },
    });
    await waitFor(() => {
      expect(screen.getByTestId("wo-table-row-WO-PLAN-1")).toBeInTheDocument();
    });
    expect(screen.getByTestId("new-work-order-btn")).toBeInTheDocument();
    expect(screen.getByTestId("wo-release-btn-WO-PLAN-1")).toBeInTheDocument();
    expect(screen.queryByTestId("wo-clock-in-btn-WO-REL-2")).not.toBeInTheDocument();
  });

  it("ShopFloorMesView receives finished goods under one serial number per good unit", async () => {
    const completions: Array<Record<string, unknown>> = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({ ok: true, data: { items: [{ id: "WO-SODA-7", version: 1, archived: false, data: {
          id: "WO-SODA-7", item_id: "SODA-MACHINE", plant_id: "US01-01", status: "released", qty_ordered: "3", due_date: "2026-12-20",
        } }] } });
      }
      if (url.pathname.endsWith("/ops/work-orders/WO-SODA-7/complete")) {
        completions.push(JSON.parse(String(init?.body)));
        return jsonResp({ ok: true, data: {} });
      }
      if (url.pathname.endsWith("/mes/executions")) return jsonResp({ ok: true, data: { executions: [] } });
      return jsonResp({ ok: true, data: {} });
    });
    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />, { capabilities: { can_post_stock: true } });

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

  it("InventoryRemnantsView filters stock per plant, offers Build on made parts, and routes a planner's draft PO to POST /procure/purchase-orders with status draft", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({
        method: init?.method ?? "GET",
        path: url.pathname,
        search: url.search,
        body: parsedBody,
      });
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-MAKE-1",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-MAKE-1",
                  sku: "PRT-MAKE-1",
                  name: "Machined Manifold",
                  kind: "manufactured",
                  base_unit: "ea",
                  standard_unit_cost_6dp: "120.00",
                },
              },
              {
                id: "PRT-BUY-2",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-BUY-2",
                  sku: "PRT-BUY-2",
                  name: "Viton O-Ring",
                  kind: "purchased",
                  base_unit: "ea",
                  standard_unit_cost_6dp: "4.50",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/plants")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              { id: "US01-01", version: 1, archived: false, data: { plant_id: "US01-01", name: "Austin" } },
              { id: "US01-02", version: 1, archived: false, data: { plant_id: "US01-02", name: "Wichita" } },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/vendors")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              { id: "VEND-SEAL", version: 1, archived: false, data: { id: "VEND-SEAL", name: "SealCo", currency: "USD" } },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ledger/stock")) {
        return jsonResp({
          ok: true,
          data: {
            positions: [
              {
                part_id: "PRT-MAKE-1",
                plant: "US01-01",
                storage_location: "MAIN",
                bucket: "Unrestricted",
                on_hand: "12",
                available: "12",
                unit: "ea",
              },
              {
                part_id: "PRT-MAKE-1",
                plant: "US01-02",
                storage_location: "MAIN",
                bucket: "Unrestricted",
                on_hand: "5",
                available: "5",
                unit: "ea",
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/procure/purchase-orders")) {
        return jsonResp({ ok: true, data: { record: { ...parsedBody, id: "PO-DRAFT-1" } } });
      }
      if (url.pathname.endsWith("/ecm/ecos")) {
        return jsonResp({ ok: true, data: { ecos: [] } });
      }
      return jsonResp({ ok: true, data: { items: [] } });
    });

    // Planner capabilities: can_create_draft_po + can_release_production, but NOT can_approve_po / can_manage_procurement
    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <InventoryRemnantsView section="stock" />, {
      capabilities: {
        can_create_draft_po: true,
        can_release_production: true,
        can_approve_po: false,
        can_manage_procurement: false,
        can_post_stock: false,
      },
    });

    await waitFor(() => {
      expect(screen.getByTestId("shelf-plant-breakdown-PRT-MAKE-1")).toHaveTextContent(
        "US01-01 12 · US01-02 5",
      );
    });
    expect(screen.getByTestId("shelf-build-wo-PRT-MAKE-1")).toHaveTextContent(/^Build$/);

    // Filtering to US01-02 shows 5 rather than 17.
    fireEvent.change(screen.getByTestId("shelf-plant-filter"), { target: { value: "US01-02" } });
    await waitFor(() => {
      expect(screen.getByTestId("shelf-row-PRT-MAKE-1")).toHaveTextContent("5 ea");
    });

    // Planner Draft PO submission routes to POST /procure/purchase-orders with status: "draft"
    fireEvent.click(screen.getByTestId("shelf-order-more-PRT-BUY-2"));
    await waitFor(() => {
      expect(screen.getByTestId("new-po-status-readonly")).toBeInTheDocument();
    });
    fireEvent.change(screen.getByLabelText("Supplier"), { target: { value: "SealCo" } });
    fireEvent.click(screen.getByTestId("submit-new-po-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.method === "POST" && r.path.endsWith("/procure/purchase-orders"))).toBe(true);
    });
    const draftPoReq = requests.find((r) => r.method === "POST" && r.path.endsWith("/procure/purchase-orders"))!;
    expect(draftPoReq.body).toMatchObject({ status: "draft", vendor_id: "VEND-SEAL" });
    expect(requests.some((r) => r.method === "POST" && r.path.endsWith("/master/purchase-orders"))).toBe(false);
  });

  it("Purchasing orders missing parts from their usual supplier at catalog cost and receives a delivery line by line", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const body = typeof init?.body === "string" && init.body ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body });
      const list = (items: Array<{ id: string; [key: string]: unknown }>) =>
        jsonResp({ ok: true, data: { items: items.map((data) => ({ id: data.id, version: 1, archived: false, data })), total: items.length } });
      if (url.pathname.endsWith("/master/items")) {
        return list([{
          id: "BRKT-30", company: "US01", sku: "BRKT-30", name: "Steel bracket", kind: "purchased", base_unit: "ea",
          standard_unit_cost_6dp: "12.500000", default_sell_price: "20.00",
          plant_mrp: { "US01-01": { preferred_vendor_id: "V-BRKT" } },
        }]);
      }
      if (url.pathname.endsWith("/master/vendors")) {
        return list([
          { id: "V-ACME", company: "US01", code: "ACME", name: "Acme Fasteners", currency: "USD" },
          { id: "V-BRKT", company: "US01", code: "BRKT", name: "Bracketworks Supply", currency: "USD" },
        ]);
      }
      if (url.pathname.endsWith("/master/plants")) {
        return list([{ id: "US01-01", plant_id: "US01-01", company: "US01", name: "Austin", country_iso2: "US", timezone: "America/Chicago", calendar_code: "US_STD" }]);
      }
      if (url.pathname.endsWith("/master/purchase-orders")) {
        return list([{
          id: "PO-903", company: "US01", plant_id: "US01-01", vendor_id: "V-BRKT", order_date: "2026-12-01", currency: "USD", status: "issued",
          lines: [
            { line_no: 10, item_id: "BRKT-30", description: "Steel bracket", unit: "ea", unit_cost: "12.50", qty_ordered: "25", qty_received: "5" },
            { line_no: 20, item_id: "BRKT-31", description: "Bracket gusset", unit: "ea", unit_cost: "4.00", qty_ordered: "10", qty_received: "10" },
          ],
        }]);
      }
      if (url.pathname.endsWith("/procure/purchase-orders/PO-903/receive")) {
        return jsonResp({ ok: true, data: { gr_id: "GR-931" } });
      }
      if (url.pathname.endsWith("/procure/purchase-orders")) {
        return jsonResp({ ok: true, data: { record: { ...body, id: "PO-2026-0904" } } });
      }
      return jsonResp({ ok: true, data: { items: [] } });
    });
    queueNavHints({
      "bomcad.purchasing.orderMissingParts": JSON.stringify([
        { part_id: "BRKT-30", shortfall: "7", unit: "EA", required_date: "2026-12-30" },
      ]),
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <InventoryRemnantsView section="purchasing" />, {
      capabilities: { can_approve_po: true, can_manage_procurement: true, can_post_stock: true },
    });

    const drawer = within(await screen.findByTestId("new-po-modal"));
    await waitFor(() => expect(drawer.getByLabelText("Supplier")).toHaveValue("Bracketworks Supply"));
    expect(drawer.getByLabelText(/^Unit Cost/)).toHaveValue("12.50");
    expect(drawer.getByLabelText("Needed By")).toHaveValue("2026-12-30");
    fireEvent.click(drawer.getByTestId("submit-new-po-btn"));
    await waitFor(() => expect(screen.queryByTestId("new-po-modal")).toBeNull());
    expect(requests.find((r) => r.method === "POST" && r.path.endsWith("/procure/purchase-orders"))!.body).toMatchObject({
      vendor_id: "V-BRKT",
      plant_id: "US01-01",
      status: "issued",
      expected_date: "2026-12-30", required_date: "2026-12-30",
      lines: [{ item_id: "BRKT-30", description: "Steel bracket", qty_ordered: "7", unit: "ea", unit_cost: "12.50", required_date: "2026-12-30" }],
    });

    fireEvent.click(await screen.findByTestId("po-receive-btn-PO-903"));
    const receive = within(await screen.findByTestId("receive-po-modal"));
    expect(receive.getByText("Receive Delivery · PO-903")).toBeInTheDocument();
    expect(receive.getByLabelText("Receive now: Steel bracket")).toHaveValue("20");
    expect(receive.getByLabelText("Receive now: Bracket gusset")).toHaveValue("0");
    fireEvent.change(receive.getByLabelText("Storage Location"), { target: { value: "DOCK-2" } });
    fireEvent.click(receive.getByTestId("confirm-receive-po-btn"));
    await waitFor(() => expect(screen.queryByTestId("receive-po-modal")).toBeNull());
    expect(requests.find((r) => r.path.endsWith("/procure/purchase-orders/PO-903/receive"))!.body).toMatchObject({
      storage_location: "DOCK-2",
      lines: [{ po_line_no: 10, quantity_received: "20" }],
    });
    expect(await screen.findByText("Received PO-903 into shelf stock")).toBeInTheDocument();
  });

  it("QualityCertsView suppresses fake WO-8824 demo alarm on live server, captures full NCR quarantine payload, wires 8D CAPA patch & ECO closure hard-gate, and exports PDFs", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({
        method: init?.method ?? "GET",
        path: url.pathname,
        search: url.search,
        body: parsedBody,
      });
      if (url.pathname.endsWith("/quality/ncrs") && (init?.method ?? "GET") === "GET") {
        return jsonResp({
          ok: true,
          data: {
            ncrs: [
              {
                ncr_id: "NCR-2026-001",
                part_id: "PRT-SHAFT-1",
                work_order_id: "WO-100",
                severity: "major",
                description: "OD oversize",
                affected_qty: { value: "3", unit: "ea" },
                lot_id: "LOT-42",
                defect_codes: ["DIM-OOT"],
                status: "open",
                quarantined_in_stock_ledger: true,
                quarantined_value: "360.00",
                work_order_quality_hold_placed: true,
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/quality/ncrs") && init?.method === "POST") {
        return jsonResp({
          ok: true,
          data: {
            ncr: {
              ncr_id: "NCR-2026-002",
              quarantined_in_stock_ledger: true,
              work_order_quality_hold_placed: true,
            },
          },
        });
      }
      if (url.pathname.endsWith("/quality/capas")) {
        return jsonResp({
          ok: true,
          data: {
            capas: [
              {
                capa_id: "CAPA-2026-001",
                ncr_ids: ["NCR-2026-001"],
                root_cause: "Worn boring bar insert",
                corrective_action: "Replace insert every 25 parts",
                status: "open",
                linked_eco_id: "ECO-2026-009",
                disciplines_8d: { d1_team: "QA + CNC" },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/quality/capas/CAPA-2026-001/8d")) {
        return jsonResp({ ok: true, data: { capa: { capa_id: "CAPA-2026-001" } } });
      }
      if (url.pathname.endsWith("/quality/capas/CAPA-2026-001/verify-close")) {
        return jsonResp(
          {
            ok: false,
            error: {
              code: "CAPA_LINKED_ECO_NOT_IMPLEMENTED",
              message: "Cannot close CAPA 'CAPA-2026-001': linked ECO 'ECO-2026-009' is currently 'approved' and must be Implemented before CAPA closure",
            },
          },
          409,
        );
      }
      if (url.pathname.endsWith("/report.pdf") || url.pathname.endsWith("/8d.pdf")) {
        return new Response(new Blob(["%PDF-1.4"], { type: "application/pdf" }), {
          status: 200,
          headers: { "Content-Type": "application/pdf" },
        });
      }
      if (url.pathname.endsWith("/quality/gauges")) return jsonResp({ ok: true, data: { gauges: [] } });
      if (url.pathname.endsWith("/quality/plans")) return jsonResp({ ok: true, data: { plans: [] } });
      if (url.pathname.endsWith("/quality/inspections")) return jsonResp({ ok: true, data: { inspections: [] } });
      if (url.pathname.endsWith("/files")) return jsonResp({ ok: true, data: { files: [] } });
      if (url.pathname.endsWith("/master/work-orders")) {
        return jsonResp({ ok: true, data: { items: [{ data: { id: "WO-205", item_id: "PRT-BRK-05" } }] } });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <QualityCertsView />, {
      capabilities: { can_manage_quality: true },
    });

    expect(screen.getByRole("tab", { name: /^Non-conformances/i })).toHaveAttribute("aria-selected", "true");
    expect(screen.getByRole("tab", { name: /^Corrective actions/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^Certificates & FAI$/i })).toBeInTheDocument();
    expect(screen.getByRole("tab", { name: /^Plans and gauges$/i })).toBeInTheDocument();
    await waitFor(() => {
      expect(screen.getByTestId("ncr-row-NCR-2026-001")).toBeInTheDocument();
    });
    expect(screen.queryByText(/WO-8824/i)).not.toBeInTheDocument();
    const quarantineBadge = screen.getByTestId("ncr-quarantine-badge-NCR-2026-001");
    expect(quarantineBadge).toHaveTextContent(/in quarantine/i);
    expect(quarantineBadge.textContent).not.toContain("SAP 322");
    act(() => setShowSapCodes(true));
    expect(screen.getByTestId("ncr-quarantine-badge-NCR-2026-001")).toHaveTextContent(/SAP 322/i);
    act(() => setShowSapCodes(false));
    expect(screen.getByTestId("ncr-wo-hold-badge-NCR-2026-001")).toHaveTextContent(/Quality hold/i);

    // 2. NCR creation sends affected_qty, lot_id, serial_no, unit_cost, defect_codes, work_order_id
    fireEvent.click(screen.getByTestId("create-ncr-btn"));
    const hold = await screen.findByTestId("ncr-wo-input");
    expect(hold).toHaveValue("");
    expect(screen.getByTestId("ncr-part-input")).toHaveValue("");
    fireEvent.change(hold, { target: { value: "WO-205" } });
    expect(screen.getByTestId("ncr-part-input")).toHaveValue("PRT-BRK-05");
    expect(screen.getByTestId("ncr-create-submit-btn")).toHaveTextContent("hold WO-205");
    fireEvent.change(screen.getByTestId("ncr-affected-qty-input"), { target: { value: "4" } });
    fireEvent.change(screen.getByTestId("ncr-lot-input"), { target: { value: "LOT-99" } });
    fireEvent.change(screen.getByTestId("ncr-serial-input"), { target: { value: "SN-404" } });
    fireEvent.change(screen.getByTestId("ncr-unit-cost-input"), { target: { value: "75.50" } });
    fireEvent.change(screen.getByTestId("ncr-defect-codes-input"), { target: { value: "DIM-OOT, BURR" } });
    fireEvent.change(screen.getByTestId("ncr-description-input"), { target: { value: "Bore oversize +0.04mm" } });
    fireEvent.click(screen.getByTestId("ncr-create-submit-btn"));

    await waitFor(() => {
      expect(requests.some((r) => r.method === "POST" && r.path.endsWith("/quality/ncrs"))).toBe(true);
    });
    const postNcr = requests.find((r) => r.method === "POST" && r.path.endsWith("/quality/ncrs"))!;
    expect(postNcr.body).toMatchObject({
      work_order_id: "WO-205",
      part_id: "PRT-BRK-05",
      affected_qty: "4",
      lot_id: "LOT-99",
      serial_no: "SN-404",
      unit_cost: "75.50",
      defect_codes: ["DIM-OOT", "BURR"],
    });

    // 3. Switch to CAPAs / 8D -> Edit 8D calls PATCH /quality/capas/{id}/8d
    fireEvent.click(screen.getByTestId("quality-tab-capas"));
    fireEvent.click(await screen.findByRole("button", { name: "More for CAPA-2026-001" }));
    fireEvent.click(await screen.findByTestId("capa-edit-8d-btn-CAPA-2026-001"));
    fireEvent.change(await screen.findByTestId("capa-8d-d2-input"), {
      target: { value: "Bore diameter drifted out of tolerance on Op20" },
    });
    fireEvent.click(screen.getByTestId("capa-8d-save-btn"));
    await waitFor(() => {
      expect(requests.some((r) => r.method === "PATCH" && r.path.endsWith("/quality/capas/CAPA-2026-001/8d"))).toBe(true);
    });

    // 4. Verify & Close CAPA checkbox starts unchecked and surfaces 409 CAPA_LINKED_ECO_NOT_IMPLEMENTED
    fireEvent.click(screen.getByTestId("capa-verify-close-btn-CAPA-2026-001"));
    const effectiveBox = await screen.findByTestId("capa-verify-effective-checkbox");
    expect(effectiveBox).not.toBeChecked();
    fireEvent.click(effectiveBox);
    fireEvent.click(screen.getByTestId("capa-verify-close-submit-btn"));
    await waitFor(() => {
      expect(screen.getByTestId("capa-eco-gate-error")).toHaveTextContent(/ECO-2026-009/i);
    });
  });

  it("MasterDataView opens on parts, leaves Books records to Books, and creates in a modal", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonResp({ ok: true, data: { items: [] } }));

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <MasterDataView />, {
      capabilities: { can_edit_engineering_master: true },
    });

    const picker = screen.getByTestId("md-record-picker") as HTMLSelectElement;
    expect(picker.value).toBe("items");
    const offered = Array.from(picker.options).map((o) => o.value);
    for (const booksRecord of ["fixed-assets", "loans", "tax-profiles", "bank-connections", "accounts"]) {
      expect(offered).not.toContain(booksRecord);
    }

    fireEvent.change(picker, { target: { value: "customers" } });
    expect(screen.queryByTestId("md-create-modal")).not.toBeInTheDocument();
  });

  it("MasterDataView offers a planner only what the server lets a planner change, groups records apart from orders, and shows no record version", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PRT-100",
                version: 1,
                archived: false,
                data: {
                  id: "PRT-100",
                  sku: "PRT-100",
                  name: "Hydraulic Manifold",
                  kind: "manufactured",
                  base_unit: "ea",
                  revision: "B",
                },
              },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/master/purchase-orders")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "PO-DRAFT-10",
                version: 1,
                archived: false,
                data: { id: "PO-DRAFT-10", vendor_id: "VEND-1", status: "draft" },
              },
              {
                id: "PO-ISSUED-11",
                version: 2,
                archived: false,
                data: { id: "PO-ISSUED-11", vendor_id: "VEND-1", status: "issued" },
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: { items: [] } });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <MasterDataView />, {
      capabilities: {
        can_edit_planning_params: true,
        can_release_production: true,
        can_create_draft_po: true,
        can_create_requisition: true,
        can_edit_engineering_master: false,
        can_approve_po: false,
        can_manage_procurement: false,
        can_write_sales: false,
        can_manage_finance_master: false,
      },
    });

    const picker = screen.getByTestId("md-record-picker") as HTMLSelectElement;
    expect(Array.from(picker.querySelectorAll("optgroup")).map((g) => g.label)).toEqual([
      "Records you keep",
      "Orders and documents",
    ]);

    await waitFor(() => {
      expect(screen.getByTestId("md-edit-btn-PRT-100")).toBeInTheDocument();
    });
    expect(screen.queryByTestId("md-new-item-mm02-btn")).not.toBeInTheDocument();
    expect(screen.queryByTestId("md-archive-btn-PRT-100")).not.toBeInTheDocument();
    expect(screen.queryByRole("columnheader", { name: /^Version$/i })).not.toBeInTheDocument();

    fireEvent.change(picker, { target: { value: "boms" } });
    expect(screen.queryByTestId("md-new-record-btn")).not.toBeInTheDocument();

    fireEvent.change(picker, { target: { value: "plants" } });
    expect(screen.queryByTestId("md-new-record-btn")).not.toBeInTheDocument();

    fireEvent.change(picker, { target: { value: "customers" } });
    expect(screen.queryByTestId("md-new-record-btn")).not.toBeInTheDocument();

    fireEvent.change(picker, { target: { value: "requisitions" } });
    expect(screen.getByTestId("md-new-record-btn")).toBeInTheDocument();

    fireEvent.change(picker, { target: { value: "purchase-orders" } });
    expect(await screen.findByTestId("md-open-po-btn-PO-DRAFT-10")).toHaveTextContent("Open in Purchasing");
    expect(screen.getByTestId("md-open-po-btn-PO-ISSUED-11")).toBeInTheDocument();
    expect(screen.queryByTestId("md-archive-btn-PO-DRAFT-10")).not.toBeInTheDocument();
    fireEvent.click(screen.getByTestId("md-new-record-btn"));
    expect(screen.getByTestId("md-new-record-btn")).toHaveTextContent(/New Draft PO/i);
    expect(within(await screen.findByTestId("new-po-modal")).getByTestId("new-po-status-readonly")).toBeInTheDocument();
  });

  it("PlanningApsView hides PO cancel actions for Planner while preserving WO cancel actions", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/mrp/md07")) {
        return jsonResp({
          ok: true,
          data: {
            cockpit: {
              planning_date: "2026-12-14",
              critical_count: 1,
              warning_count: 1,
              healthy_count: 0,
              rows: [
                {
                  part_id: "MHC-COMP-020",
                  plant_id: "P100",
                  mrp_controller: "M01",
                  on_hand: "10",
                  safety_stock: "20",
                  total_demand: "30",
                  total_planned_order_qty: "20",
                  planned_orders_count: 1,
                  action_priority: "critical",
                  exception_group_counts: { "6": 1 },
                },
              ],
            },
          },
        });
      }
      if (url.pathname.endsWith("/mrp/md04")) {
        return jsonResp({
          ok: true,
          data: {
            mrp: {
              exceptions: [
                {
                  part_id: "MHC-COMP-020",
                  plant: "P100",
                  kind: "cancel",
                  sap_exception_group: 6,
                  reference_id: "PO-5001",
                  date: "2026-12-20",
                  qty: "15",
                  message: "Cancel PO-5001",
                },
                {
                  part_id: "MHC-COMP-020",
                  plant: "P100",
                  kind: "cancel",
                  sap_exception_group: 6,
                  reference_id: "WO-9001",
                  date: "2026-12-22",
                  qty: "10",
                  message: "Cancel WO-9001",
                },
              ],
              md04_by_key: [],
            },
          },
        });
      }
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({
          ok: true,
          data: {
            items: [
              {
                id: "MHC-COMP-020",
                version: 1,
                archived: false,
                data: { id: "MHC-COMP-020", name: "Relief Valve Spool" },
              },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: { items: [], triage: [] } });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <PlanningApsView />, {
      capabilities: {
        can_edit_planning_params: true,
        can_release_production: true,
        can_create_draft_po: true,
        can_create_requisition: true,
        can_approve_po: false,
        can_manage_procurement: false,
      },
    });

    await waitFor(() => {
      expect(screen.getByText("Relief Valve Spool")).toBeInTheDocument();
      expect(screen.getByTestId("omdu-expedite-WO-9001")).toHaveTextContent(/Cancel order/i);
    });
    expect(screen.queryByTestId("omdu-expedite-PO-5001")).not.toBeInTheDocument();
    expect(screen.queryByTestId("omdu-cancel-PO-5001")).not.toBeInTheDocument();
  });

  it("ShopFloorMesView offers a planner Reschedule and Rush, shows the sales order, priority and revision, rushes in bulk, and takes a new work order's revision from the part", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({
        method: init?.method ?? "GET",
        path: url.pathname,
        search: url.search,
        body: parsedBody,
      });
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({ ok: true, data: { items: [
          { id: "PRT-REV-C", version: 1, archived: false, data: { id: "PRT-REV-C", sku: "PRT-REV-C", name: "Valve Body", current_revision: "C", base_unit: "ea" } },
          { id: "PRT-REV-D", version: 1, archived: false, data: { id: "PRT-REV-D", sku: "PRT-REV-D", name: "Shaft Assembly", revision: "D", base_unit: "ea" } },
        ] } });
      }
      if (url.pathname.endsWith("/master/work-orders") || url.pathname.endsWith("/ops/work-orders")) {
        if ((init?.method ?? "GET") === "POST") return jsonResp({ ok: true, data: { work_order: { id: "WO-NEW-99" } } });
        return jsonResp({ ok: true, data: {
          items: [{ id: "WO-REL-20", version: 1, archived: false, data: { id: "WO-REL-20", item_id: "PRT-REV-C", revision: "C", sales_order_id: "SO-2026-088", priority: "high", is_rush: false, plant_id: "US01-01", qty_ordered: "10", qty_completed: "2", status: "released", due_date: "2026-12-30", components: [] } }],
          work_orders: [],
        } });
      }
      if (url.pathname.endsWith("/components") && init?.method === "PUT") {
        return jsonResp({ ok: true, data: { id: "WO-REL-20", is_rush: true, priority: "rush" } });
      }
      return jsonResp({ ok: true, data: { items: [], executions: [], ecos: [] } });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <ShopFloorMesView />, {
      capabilities: {
        can_release_production: true,
        can_edit_planning_params: true,
        can_post_stock: false,
      },
    });

    const row = await screen.findByTestId("wo-table-row-WO-REL-20");
    expect(within(row).getByText("SO-2026-088")).toBeInTheDocument();
    expect(within(row).getByText("Rev C")).toBeInTheDocument();
    expect(within(row).getByText("High priority")).toBeInTheDocument();
    expect(screen.getByTestId("wo-reschedule-btn-WO-REL-20")).toBeInTheDocument();
    expect(screen.getByTestId("wo-rush-toggle-WO-REL-20")).toBeInTheDocument();

    fireEvent.click(screen.getByTestId("wo-select-WO-REL-20"));
    expect(screen.getByTestId("wo-bulk-rush-btn")).toBeInTheDocument();
    expect(screen.getByTestId("wo-bulk-reschedule-btn")).toBeInTheDocument();
    fireEvent.click(screen.getByTestId("wo-bulk-rush-btn"));
    await waitFor(() => {
      expect(
        requests.some(
          (r) =>
            r.method === "PUT" &&
            r.path.endsWith("/ops/work-orders/WO-REL-20/components") &&
            (r.body as Record<string, unknown>)?.is_rush === true,
        ),
      ).toBe(true);
    });

    fireEvent.click(screen.getByTestId("new-work-order-btn"));
    const revInput = await screen.findByTestId("new-wo-revision-input");
    expect(revInput).toHaveValue("C");
    fireEvent.change(screen.getByTestId("new-wo-part-input"), { target: { value: "PRT-REV-D" } });
    expect(revInput).toHaveValue("D");
    fireEvent.click(screen.getByTestId("submit-new-wo-btn"));
    await waitFor(() => {
      const postWo = requests.find((r) => r.method === "POST" && r.path.endsWith("/ops/work-orders"));
      expect(postWo).toBeDefined();
      expect((postWo!.body as Record<string, unknown>).revision).toBe("D");
    });
  });

  it("InventoryRemnantsView uses natural sort, omits stray separator dot, and derives Build WO revision", async () => {
    const requests: CapturedRequest[] = [];
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const parsedBody =
        typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method: init?.method ?? "GET", path: url.pathname, search: url.search, body: parsedBody });
      if (url.pathname.endsWith("/master/items")) {
        return jsonResp({ ok: true, data: { items: [
          { id: "VAR-10", version: 1, archived: false, data: { id: "VAR-10", sku: "Variant 10", name: "Variant 10", kind: "manufactured", base_unit: "ea", revision: "C", standard_unit_cost_6dp: "25.00" } },
          { id: "VAR-2", version: 1, archived: false, data: { id: "VAR-2", sku: "Variant 2", name: "Variant 2", kind: "manufactured", base_unit: "ea", revision: "B", standard_unit_cost_6dp: "25.00" } },
        ] } });
      }
      if (url.pathname.endsWith("/ops/work-orders") && init?.method === "POST") {
        return jsonResp({ ok: true, data: { id: "WO-BUILD-10" } });
      }
      return jsonResp({ ok: true, data: { items: [], positions: [], ecos: [] } });
    });

    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <InventoryRemnantsView section="stock" />, {
      capabilities: {
        can_release_production: true,
        can_create_requisition: true,
        can_create_draft_po: true,
      },
    });

    await waitFor(() => {
      expect(screen.getByTestId("shelf-row-VAR-2")).toBeInTheDocument();
      expect(screen.getByTestId("shelf-row-VAR-10")).toBeInTheDocument();
    });

    const rows = screen.getAllByTestId(/^shelf-row-VAR-/);
    expect(rows[0]).toHaveAttribute("data-testid", "shelf-row-VAR-2");
    expect(rows[1]).toHaveAttribute("data-testid", "shelf-row-VAR-10");
    expect(rows[0].textContent).not.toContain("· Manufactured");

    fireEvent.click(screen.getByTestId("shelf-build-wo-VAR-10"));
    const submitBuildBtn = await screen.findByRole("button", { name: /Create Work Order/i });
    fireEvent.click(submitBuildBtn);
    await waitFor(() => {
      const postWo = requests.find((r) => r.method === "POST" && r.path.endsWith("/ops/work-orders"));
      expect(postWo).toBeDefined();
      expect((postWo!.body as Record<string, unknown>).revision).toBe("C");
    });
  });

  it("PoNewRequisitionModal mounts tenant CoA datalist directly and derives default expense account dynamically", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/accounts")) {
        return jsonResp({
          ok: true,
          data: {
            accounts: [
              { code: "1100", name: "Operating Checking", account_type: "asset", role: "bank", is_active: true },
              { code: "6410", name: "Machine Maintenance", account_type: "expense", role: "maintenance", is_active: true },
              { code: "6280", name: "Shop Supplies & Consumables", account_type: "expense", role: "supplies", is_active: true },
            ],
          },
        });
      }
      return jsonResp({ ok: true, data: {} });
    });

    renderLiveOps(
      "ridgeway-cnc",
      "cnc_job_shop",
      <PoNewRequisitionModal
        open
        onClose={() => {}}
        activeTenant="ridgeway-cnc"
        activeCompany="US01"
        defaultPlantId="US01-01"
        initialMode="non_stock"
        isLiveServerConnected
        itemsList={[]}
        vendorsList={[]}
        plantsList={[]}
        openWorkOrders={[]}
        onCreatedPreview={() => {}}
        onInvalidate={async () => {}}
        pushToast={() => {}}
        reportApiError={() => {}}
      />,
      { capabilities: { can_create_requisition: true } },
    );

    const datalist = await screen.findByTestId("new-req-expense-datalist");
    await waitFor(() => {
      const optionValues = Array.from(datalist.querySelectorAll("option")).map((o) =>
        o.getAttribute("value"),
      );
      expect(optionValues).toEqual(["6280", "6410"]);
    });

    const expenseInput = screen.getByTestId("new-req-expense-account") as HTMLInputElement;
    expect(expenseInput.getAttribute("list")).toBe("req-expense-account-options");
    await waitFor(() => {
      expect(expenseInput.value).toBe("6280");
    });
    expect(expenseInput.value).not.toBe("6320");
  });

  it("OpsOverviewView displays company legal name and plain-English labels without raw tenant slug or SAP t-codes", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/overview")) {
        return jsonResp({ ok: true, data: { alerts: [] } });
      }
      return jsonResp({ ok: true, data: { items: [] } });
    });

    renderLiveOps("blank-mfg", "cnc_job_shop", <OpsOverviewView />);

    await waitFor(() => {
      expect(screen.getByText(/blank-mfg Industrial/i)).toBeInTheDocument();
    });
    const text = document.body.textContent ?? "";
    expect(text).not.toContain("MD07");
    expect(text).not.toContain("CM25");
    expect(text).not.toContain("COHV");
    expect(text).not.toContain("ME51N");
    expect(text).not.toContain("VA01");
  });

  it("SalesPriceListsDrawer hides (VK11) by default and shows it when SAP codes preference is enabled", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async () => jsonResp({ ok: true, data: { price_lists: [] } }));
    renderLiveOps(
      "ridgeway-cnc",
      "cnc_job_shop",
      <SalesPriceListsDrawer open onClose={() => {}} tenant="ridgeway-cnc" company="US01" isLiveServerConnected customers={[]} items={[]} onToast={() => {}} onError={() => {}} />,
      { capabilities: { can_manage_finance_master: true } },
    );
    const drawer = await screen.findByTestId("sales-price-lists-drawer");
    expect(drawer.textContent).toContain("Sales Price Lists & Margin Floors");
    expect(drawer.textContent).not.toContain("VK11");
    act(() => setShowSapCodes(true));
    expect(drawer.textContent).toContain("(VK11)");
    act(() => setShowSapCodes(false));
    expect(drawer.textContent).not.toContain("VK11");
    fireEvent.click(await screen.findByTestId("price-lists-empty-create-btn"));
    expect(await screen.findByTestId("vk11-price-list-editor")).toBeInTheDocument();
  });

  it("keeps order resolution separate from the quote configurator", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/master/sales-orders")) return jsonResp({ ok: true, data: { items: [{ id: "SO-2026-104", version: 1, archived: false, data: { id: "SO-2026-104", customer_id: "CUST-1", plant_id: "US01-01", order_date: "2026-06-10", requested_date: "2026-06-20", currency: "USD", status: "open", delivery_block: "credit_hold", lines: [{ line_no: 1, item_id: "PRT-1", description: "Valve", qty_ordered: "10", unit_price: "250.00", unit: "ea" }] } }] } });
      if (url.pathname.endsWith("/master/customers")) return jsonResp({ ok: true, data: { items: [{ id: "CUST-1", version: 1, archived: false, data: { id: "CUST-1", name: "Acme Robotics", currency: "USD" } }] } });
      if (url.pathname.endsWith("/sales/orders/readiness-summary")) return jsonResp({ ok: true, data: { company: "US01", orders: [{ order_id: "SO-2026-104", status: "open", ready_to_ship: false, blocker_error_count: 1, blocker_warning_count: 0, total_net_short_qty: "0", top_blocker_title: "Credit hold active", top_blocker_department: "Finance" }] } });
      if (url.pathname.endsWith("/escalations")) return jsonResp({ ok: true, data: { company: "US01", total: 0, overdue_count: 0, pre_order_count: 0, department_counts: {}, escalations: [] } });
      if (url.pathname.endsWith("/diagnostics")) return jsonResp({ ok: true, data: { order_id: "SO-2026-104", ready_to_ship: false, blockers: [{ code: "CREDIT_HOLD", severity: "error", title: "Credit hold active", detail: "Requires Finance release", department: "Finance" }], line_availability: [] } });
      if (url.pathname.endsWith("/configurator/families")) return jsonResp({ ok: true, data: { families: [{ family_id: "MHC-VLV-CFG", name: "Modular Valve", description: "Valve", revision: "A", base_price: "520.00", currency: "USD", super_bom_items: 5, super_routing_ops: 3, characteristics: [{ name: "body", label: "Body", characteristic: { type: "enum", domain: ["316SS", "Brass", "Ti"] }, default: "316SS" }, { name: "port", label: "Port", characteristic: { type: "enum", domain: ["P1", "P2", "P3", "P4", "P5", "P6"] }, default: "P1" }] }] } });
      if (url.pathname.endsWith("/configurator/configure")) return jsonResp({ ok: true, data: { status: "verified", family_id: "MHC-VLV-CFG", configured_sku: "MHC-VLV-CFG-316", solid_count: 5, triangle_count: 312, qty: 1, currency: "USD", unit_price: "520.00", mesh_url: "/api/tenants/ridgeway-cnc/cad/models/m1" } });
      return jsonResp({ ok: true, data: { items: [], quotes: [], families: [], positions: [], members: [], pruned: [] } });
    });
    const orders = renderLiveOps("ridgeway-cnc", "cnc_job_shop", <SalesCpqView workspace="orders" />, { capabilities: { can_write_sales: true, can_configure_quote: true } });
    const mobileCards = await screen.findByTestId("sales-orders-mobile-cards");
    const card = within(mobileCards).getByTestId("so-mobile-card-SO-2026-104");
    expect(card.textContent).toMatch(/SO-2026-104.*Blocked.*Acme Robotics.*\$2,500\.00/s);
    const resolveBtn = within(card).getByTestId("so-mobile-action-SO-2026-104");
    expect(resolveBtn).toHaveTextContent(/^Resolve$/);
    fireEvent.click(resolveBtn);
    expect(await screen.findByTestId("so-escalations-section")).toBeInTheDocument();
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Orders");
    expect(screen.getByTestId("sales-tab-price-lists")).toBeInTheDocument();
    expect(screen.queryByTestId("sales-tab-configurator")).not.toBeInTheDocument();
    orders.unmount();
    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <SalesCpqView workspace="quotes" />, { capabilities: { can_write_sales: true, can_configure_quote: true } });
    fireEvent.click(screen.getByTestId("sales-tab-configurator"));
    expect((await screen.findByTestId("cfg-opt-body")).tagName).toBe("DIV");
    expect(screen.getByTestId("cfg-pill-body-316SS")).toBeInTheDocument();
    expect(screen.getByTestId("cfg-opt-port").tagName).toBe("SELECT");
    expect(screen.queryByTestId("cfg-pill-port-P1")).not.toBeInTheDocument();
    const statusPill = await screen.findByTestId("configurator-viewer-status-pill");
    await waitFor(() => expect(statusPill.textContent).toContain("MHC-VLV-CFG-316 · Ready"));
    expect(statusPill.textContent).not.toContain("tris");
    expect(screen.queryByTestId("sales-tab-escalations")).not.toBeInTheDocument();
  });

  it("SalesPriceListsDrawer shows read-only View sheet and short placeholder for SalesRep; OpenEscalationsChip emits escalations nav hint", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/sales/price-lists")) return jsonResp({ ok: true, data: { company: "US01", count: 1, price_lists: [{ id: "PL-STD", name: "Standard Commercial", currency: "USD", valid_from: "2026-01-01", entries: { "MHC-VLV": { part_id: "MHC-VLV", description: "Check Valve", base_unit_price: "600.00", max_discount_pct: "10", volume_tiers: [{ min_qty: "25", unit_price: "540.00" }] } }, discount_rules: [{ name: "Gold Tier", customer_tier: "Gold", min_qty: "10", discount_pct: "5" }] }] } });
      if (url.pathname.endsWith("/escalations")) return jsonResp({ ok: true, data: { escalations: [{ id: "ESC-1", status: "open", department: "engineering" }] } });
      return jsonResp({ ok: true, data: {} });
    });
    const navEvents: Array<Record<string, string>> = [];
    const onHint = (e: Event) => navEvents.push((e as CustomEvent<Record<string, string>>).detail);
    window.addEventListener(BOMCAD_NAV_HINT_EVENT, onHint);
    renderLiveOps("ridgeway-cnc", "cnc_job_shop", <><OpenEscalationsChip departments={["engineering"]} defaultFilterDepartment="engineering" /><SalesPriceListsDrawer open onClose={() => {}} tenant="ridgeway-cnc" company="US01" isLiveServerConnected customers={[]} items={[]} onToast={() => {}} onError={() => {}} /></>, { capabilities: { can_write_sales: true, can_manage_finance_master: false } });
    expect(screen.getByPlaceholderText("e.g. 540.00")).toBeInTheDocument();
    expect(screen.queryByTestId("vk11-new-price-list-btn")).not.toBeInTheDocument();
    fireEvent.click(await screen.findByTestId("price-list-view-PL-STD"));
    const sheet = await screen.findByTestId("price-list-sheet-PL-STD");
    expect(sheet.textContent).toMatch(/MHC-VLV.*\$600\.00.*25\+ → \$540\.00.*10\.0%.*Gold Tier/s);
    fireEvent.click(await screen.findByTestId("open-escalations-chip"));
    window.removeEventListener(BOMCAD_NAV_HINT_EVENT, onHint);
    expect(navEvents.some((d) => d["bomcad.escalations.department"] === "engineering")).toBe(true);
  });
});
