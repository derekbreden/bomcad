import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, render, screen, waitFor, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { QualityCertsView } from "./QualityCertsView";
import { InspectionDrawer } from "./InspectionDrawer";
import type { QualityGaugeDto, WorkOrderRecord } from "../../types/domain";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

const order: WorkOrderRecord = {
  id: "WO-1", item_id: "VALVE", revision: "A", company: "US01", plant_id: "P100",
  qty_ordered: "2", start_date: "2026-01-01", due_date: "2026-01-12",
};

const gauge: QualityGaugeDto = {
  gauge_id: "G1", name: "Gauge", serial_no: "123", calibrated_on: "2025-01-01",
  calibration_due: "2099-12-31", status: "active",
};

const drawing = {
  plan_id: "IP-DWG-WO-1", part_id: "VALVE", revision: "A", stage: "final_fat",
  characteristics: [
    {
      id: "LEN", label: "Length", nominal_mm: "130", tol_plus_mm: "0.05", tol_minus_mm: "0.05",
      limits: { minimum: "129.95", maximum: "130.05", unit: "mm" },
    },
    {
      id: "RA", label: "Surface finish", nominal_mm: "0", tol_plus_mm: "0.0008", tol_minus_mm: "0",
      measurement_method: "Profilometer",
      limits: { minimum: "0", maximum: "0.8", unit: "µm" },
    },
  ],
};

const sheet = {
  ready: false, code: "COC_EVIDENCE_MISSING", reason: "Check drawing balloons #1, #2.",
  open_ncr_id: null, measurement_count: 1, drawing_plan: drawing,
};

it("uses drawing limits and the server’s certificate decision, even after a passing inspection", async () => {
  let saved = false;
  let registered = false;
  const requests: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const ok = (data: unknown) => jsonResp({ ok: true, data });
    if (path.endsWith("/master/work-orders")) return ok({ items: [{ data: order }] });
    if (path.endsWith("/quality/gauges")) {
      if (init?.method === "POST") {
        registered = true;
        return ok({ gauge });
      }
      return ok({ gauges: registered ? [gauge] : [] });
    }
    if (path.endsWith("/quality/plans")) return ok({ plans: [{ ...drawing, plan_id: "OTHER", revision: "B" }] });
    if (path.endsWith("/quality/inspections")) {
      if (init?.method === "POST") {
        saved = true;
        requests.push(JSON.parse(String(init.body)));
        return ok({ inspection: { passed: true } });
      }
      return ok({
        inspections: [{ work_order_id: order.id, measurements: [{ passed: true }], passed: true }],
        certificates: { [order.id]: saved ? { ...sheet, open_ncr_id: "NCR-1", reason: "Resolve NCR-1 before issuing the certificate." } : sheet },
      });
    }
    return ok({});
  });
  renderLive("quality", "cnc_job_shop", <QualityCertsView />, { capabilities: { can_manage_quality: true } });
  fireEvent.click(await screen.findByTestId("quality-tab-certs"));
  expect(await screen.findByText(sheet.reason)).toBeVisible();
  expect(screen.queryByTestId("wo-cert-packet-btn-WO-1")).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Measure" }));
  const drawer = () => within(screen.getByTestId("quality-inspection-drawer"));
  const submit = () => drawer().getByRole("button", { name: "Record inspection" });
  expect(drawer().getByText("Limits 0 to 0.8 µm")).toBeVisible();
  expect(drawer().getByText("Profilometer")).toBeVisible();
  expect(drawer().queryByRole("option", { name: /OTHER/ })).toBeNull();
  expect(drawer().getByLabelText("Reading for LEN (mm)")).toHaveValue(null);
  expect(submit()).toBeDisabled();
  fireEvent.change(drawer().getByLabelText("Reading for LEN (mm)"), { target: { value: "130.02" } });
  fireEvent.click(drawer().getByRole("button", { name: "Register gauge" }));
  const registration = within(screen.getByTestId("quality-gauge-drawer"));
  for (const [label, value] of [
    ["Gauge ID", gauge.gauge_id], ["Instrument Name", gauge.name], ["Serial Number", gauge.serial_no],
    ["Calibrated On", gauge.calibrated_on], ["Calibration Due", gauge.calibration_due],
  ]) {
    const field = registration.getByLabelText(label);
    expect(field).toHaveValue("");
    fireEvent.change(field, { target: { value } });
  }
  fireEvent.click(registration.getByRole("button", { name: /Register Gauge/ }));
  await screen.findByTestId("quality-inspection-drawer");
  expect(drawer().getByLabelText("Reading for LEN (mm)")).toHaveValue(130.02);
  for (const id of ["LEN", "RA"]) {
    const select = drawer().getByLabelText(`Gauge for ${id}`);
    expect(select).toHaveValue("");
    fireEvent.change(select, { target: { value: "G1" } });
  }
  expect(submit()).toBeDisabled();
  fireEvent.change(drawer().getByLabelText("Reading for RA (µm)"), { target: { value: "0.81" } });
  expect(drawer().getByText("Outside limits")).toBeVisible();
  expect(submit()).toBeEnabled();
  fireEvent.change(drawer().getByLabelText("Reading for RA (µm)"), { target: { value: "0.7" } });
  fireEvent.click(submit());
  expect(await screen.findByText("Resolve NCR-1 before issuing the certificate.")).toBeVisible();
  expect(screen.queryByTestId("wo-cert-packet-btn-WO-1")).toBeNull();
  expect(screen.getByRole("button", { name: "Review NCR" })).toBeVisible();
  expect(requests).toEqual([expect.objectContaining({
    plan_id: drawing.plan_id, work_order_id: order.id,
    measurements: [
      { characteristic_id: "LEN", gauge_id: "G1", measured_value: "130.02", unit: "mm" },
      { characteristic_id: "RA", gauge_id: "G1", measured_value: "0.7", unit: "µm" },
    ],
  })]);
});

it("clears a different order’s readings, needs explicit limits and keeps rejection details in the drawer", async () => {
  const save = vi.fn().mockRejectedValue(new Error("This gauge is out of service."));
  render(<InspectionDrawer
    initial={{ woId: order.id }} orders={[order, { ...order, id: "WO-2", item_id: "PLATE" }]}
    plans={[]} certificates={{ [order.id]: sheet, "WO-2": { ...sheet, drawing_plan: null } }}
    gauges={[gauge, { ...gauge, gauge_id: "G2", calibration_due: "2020-01-01" }]}
    registeringGauge={false} onRegisterGauge={vi.fn()} onSave={save} onClose={vi.fn()}
  />);
  const change = (label: string, value: string) => fireEvent.change(screen.getByLabelText(label), { target: { value } });
  change("Reading for LEN (mm)", "129.99");
  change("Work order and part", "WO-2");
  expect(screen.queryByDisplayValue("129.99")).toBeNull();
  expect(screen.queryByRole("option", { name: /G2/ })).toBeNull();
  change("Feature B1", "Width");
  change("Reading for B1 (mm)", "16.03");
  change("Gauge for B1", "G1");
  const submit = screen.getByRole("button", { name: "Record inspection" });
  expect(submit).toBeDisabled();
  change("Nominal (mm)", "16");
  change("− tolerance (mm)", "0.01");
  change("+ tolerance (mm)", "0.04");
  fireEvent.click(submit);
  await waitFor(() => expect(screen.getByRole("alert")).toHaveTextContent("This gauge is out of service."));
  expect(save).toHaveBeenCalledWith(expect.objectContaining({
    work_order_id: "WO-2", plan_id: "PLAN-ADHOC", measurements: [{
      characteristic_id: "B1", label: "Width", gauge_id: "G1", unit: "mm", measured_value: "16.03",
      nominal_mm: "16", tol_minus_mm: "0.01", tol_plus_mm: "0.04",
    }],
  }));
});
