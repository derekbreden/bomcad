import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { PlanningApsView } from "./PlanningApsView";
import * as csv from "../books/components/booksExportUtils";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

function openPlanning(lateShipment = false) {
  const submitted: Record<string, unknown>[] = [];
  const date = "2028-02-15";
  const transfer = { id: "PLO-A", plant: "A", part_id: "SPOOL", qty: "20", start_date: date,
    due_date: "2028-02-21", kind: { transfer: { source_plant: "B" } } };
  const make = { id: "PLO-B", plant: "B", part_id: "SPOOL", kind: "make", qty: "10", due_date: "2028-02-16" };
  const buy = { id: "PLO-C", plant: "A", part_id: "COIL", kind: "buy", qty: "50", due_date: "2028-02-20" };
  const planned = (order: typeof transfer | typeof make, balance: string) => ({
    date: order.due_date, kind: { planned_order: order.kind }, reference_id: order.id,
    change_qty: order.qty, available_qty: balance,
  });
  const exceptions = [
    ...(lateShipment ? [{ plant: "B", part_id: "SPOOL", reference_id: "STO-EXP-0001", kind: "past_due",
      qty: "13", sap_exception_group: 2, message: "Transfer STO-EXP-0001 was due to ship 2028-02-15." }] : []),
    { plant: "A", part_id: "SPOOL", reference_id: transfer.id, kind: "safety_stock_breach", qty: "9", sap_exception_group: 8 },
    { plant: "B", part_id: "SPOOL", reference_id: transfer.id, kind: "past_due", qty: "20", sap_exception_group: 2 },
    { plant: "B", part_id: "SPOOL", reference_id: make.id, kind: "past_due", qty: "10", sap_exception_group: 2 },
    { plant: "B", part_id: "SPOOL", reference_id: make.id, kind: "shortage", qty: "10", sap_exception_group: 7,
      recommended_date: "2028-02-22" },
    { plant: "B", part_id: "CAST", reference_id: make.id, kind: "past_due", qty: "10", sap_exception_group: 2 },
    { plant: "B", part_id: "CAST", reference_id: "PO-12-L1", kind: "cancel", qty: "40", sap_exception_group: 6 },
  ];
  const rows = [
    { plant_id: "A", part_id: "SPOOL", on_hand: "18", safety_stock: "15", action_priority: "critical", exception_group_counts: { 8: 1 } },
    { plant_id: "B", part_id: "SPOOL", action_priority: "critical", exception_group_counts: { 2: 2, 7: 1 } },
    { plant_id: "B", part_id: "CAST", action_priority: "critical", exception_group_counts: { 2: 1, 6: 1 } },
    { plant_id: "A", part_id: "COIL", action_priority: "healthy" },
  ];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const { pathname: path, searchParams } = new URL(String(input), "http://localhost");
    if (init?.method === "POST") {
      submitted.push(JSON.parse(String(init.body)));
      return jsonResp({ ok: true, data: {} });
    }
    if (path.endsWith("/mrp/md07")) {
      const plant = searchParams.get("plant");
      return jsonResp({ ok: true, data: { cockpit: { rows: rows.filter((r) => !plant || r.plant_id === plant) } } });
    }
    if (path.endsWith("/mrp/md04")) return jsonResp({ ok: true, data: { mrp: {
      planned_orders: [make, buy, transfer],
      exceptions: exceptions.map((e) => ({ ...e, date })),
      md04_by_key: [
        { value: { plant: "A", part_id: "SPOOL", safety_stock: "15", rows: [
          ...(lateShipment ? [{ date: "2028-02-22", kind: { scheduled_receipt: "stock_transfer_order" },
            reference_id: "STO-EXP-0001", change_qty: "13", available_qty: "39" }] : []),
          { date, kind: "dependent_demand", reference_id: "RESB:WO-12:1", change_qty: "-12", available_qty: "6" },
          planned(transfer, "26"),
        ] } },
        { value: { plant: "B", part_id: "SPOOL", rows: [
          ...(lateShipment ? [{ date, kind: "dependent_demand", reference_id: "STO-EXP-0001", change_qty: "-13", available_qty: "-5" }] : []),
          { date, kind: "dependent_demand", reference_id: transfer.id, change_qty: "-20", available_qty: "5" },
          planned(make, "15"),
        ] } },
        { value: { plant: "A", part_id: "COIL", rows: [planned(buy, "50")] } },
      ],
    } } });
    if (path.endsWith("/master/work-orders")) return jsonResp({ ok: true, data: {
      items: [{ id: "WO-12", data: { priority: "rush" } }],
    } });
    if (path.endsWith("/mrp/exceptions/triage")) return jsonResp({ ok: true, data: {
      triage: [{ exception_key: "B:past_due:PLO-B", status: "acknowledged" }],
    } });
    return jsonResp({ ok: true, data: { items: [] } });
  });
  renderLive("valves", "enterprise_mfg", <PlanningApsView />, {
    capabilities: { can_edit_planning_params: true, can_release_production: true, can_approve_po: true },
  });
  return submitted;
}

it("counts orders once even when they have several exceptions or none, and exports just the visible exceptions", async () => {
  const exportRows = vi.spyOn(csv, "exportRowsToCsv").mockImplementation(() => {});
  openPlanning();
  await screen.findByText(/18 − 12 reserved for WO-12 leaves 6/);
  expect(screen.getByTestId("planning-tab-md07")).toHaveTextContent("Exceptions6");
  expect(screen.getByTestId("planning-tab-orders")).toHaveTextContent("Planned orders3");
  fireEvent.click(screen.getByTestId("planning-tab-orders"));
  expect(screen.getAllByTestId(/^planned-order-/)).toHaveLength(3);
  expect(screen.getByTestId("planned-order-PLO-C")).toHaveTextContent("Request 50");
  expect(screen.getByTestId("planned-order-PLO-A")).toHaveTextContent("B → A");
  expect(screen.getByTestId("planned-order-PLO-B")).toHaveTextContent("Earliest Feb 22");
  fireEvent.click(screen.getByTestId("planning-tab-md07"));
  fireEvent.change(screen.getByLabelText("Plant"), { target: { value: "B" } });
  fireEvent.click(await screen.findByText("Export CSV"));
  expect(exportRows.mock.calls[0][2].map((row) => row[0])).toEqual(["B", "B", "B", "B", "B"]);
  expect(screen.getByTestId("planning-tab-orders")).toHaveTextContent("Planned orders1");
  fireEvent.click(screen.getByText("Review transfer"));
  expect(screen.getAllByTestId(/^planned-order-/)).toHaveLength(1);
  expect(screen.getByTestId("planned-order-PLO-A")).toHaveTextContent("Transfer 20");
  fireEvent.click(screen.getByText("Back to B planned orders"));
  expect(screen.getByTestId("planned-order-PLO-B")).toHaveTextContent("Build 10");
});

it("keeps a component’s triage separate from its parent and confirms the scope of a PO cancellation", async () => {
  const submitted = openPlanning();
  const component = (await screen.findByText("Review build")).closest("tr")!;
  const status = within(component).getByRole("combobox");
  expect(status).toHaveValue("open");
  expect(within(component).queryByText("Reschedule")).toBeNull();
  expect(within(screen.getByText("Reschedule").closest("tr")!).getByRole("combobox")).toHaveValue("acknowledged");
  fireEvent.change(status, { target: { value: "deferred" } });
  await waitFor(() => expect(submitted[0]).toMatchObject({ exception_key: "B:past_due:PLO-B:demand:CAST", status: "deferred" }));
  fireEvent.click(screen.getByText("Cancel order"));
  const dialog = screen.getByRole("dialog");
  expect(dialog).toHaveTextContent("This cancels every line of PO-12");
  fireEvent.click(within(dialog).getByText("Keep order"));
  expect(submitted).toHaveLength(1);
});

it("follows the reservation to the work order with its rush priority", async () => {
  openPlanning();
  fireEvent.click((await screen.findAllByText("Inspect"))[0]);
  expect(await screen.findByText("Rush")).toBeInTheDocument();
  expect(screen.getByRole("button", { name: "WO-12" })).toHaveAttribute("title", "Open work order WO-12");
});

it("moves a late shipment from the sending plant and checks both sides before cancelling it", async () => {
  const submitted = openPlanning(true);
  const row = (await screen.findByText("STO-EXP-0001")).closest("tr")!;
  expect(row).toHaveTextContent("B → A");
  fireEvent.click(within(row).getByRole("button", { name: "Reschedule" }));
  const source = { reference_id: "STO-EXP-0001", plant: "B", part_id: "SPOOL" };
  await waitFor(() => expect(submitted[0]).toMatchObject({ ...source, action: "reschedule" }));
  fireEvent.click(within(row).getByRole("button", { name: /Actions for/ }));
  fireEvent.click(await screen.findByText("Cancel transfer"));
  const dialog = screen.getByRole("dialog");
  expect(dialog).toHaveTextContent("releases the stock at B and removes the expected delivery at A");
  expect(submitted).toHaveLength(1);
  fireEvent.click(within(dialog).getByRole("button", { name: "Cancel STO-EXP-0001" }));
  await waitFor(() => expect(submitted[1]).toMatchObject({ ...source, action: "cancel" }));
});
