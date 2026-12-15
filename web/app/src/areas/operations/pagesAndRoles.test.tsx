import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { EscalationsView } from "./EscalationsView";
import { MrpItemMasterModal } from "./MrpItemMasterModal";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

describe("Operations pages and what each role is offered", () => {
  it("EscalationsView is its own page with one New Escalation action", async () => {
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/escalations")) return jsonResp({ ok: true, data: { company: "US01", total: 0, overdue_count: 0, pre_order_count: 0, department_counts: {}, escalations: [] } });
      return jsonResp({ ok: true, data: { items: [], members: [] } });
    });
    renderLive("ridgeway-cnc", "cnc_job_shop", <EscalationsView />, { capabilities: { can_write_sales: true } });
    expect(screen.getByRole("heading", { level: 1 })).toHaveTextContent("Escalations");
    expect(await screen.findByTestId("escalations-empty-state")).toBeInTheDocument();
    expect(screen.queryByRole("tab", { name: /Orders|Quotes|Configurator|Customer 360/ })).not.toBeInTheDocument();
    const createButtons = screen.getAllByRole("button", { name: /New Escalation|Log escalation/i });
    expect(createButtons).toHaveLength(1);
    fireEvent.click(createButtons[0]);
    expect(await screen.findByTestId("create-escalation-modal")).toBeInTheDocument();
  });


  it("MrpItemMasterModal offers the full record only to roles that may change every field, and shows lot-size fields where they apply", () => {
    const row = {
      id: "PRT-1",
      code: "PRT-1",
      name: "Valve body",
      version: 3,
      rawData: { id: "PRT-1", name: "Valve body", kind: "manufactured", plants: { "US01-01": { mrp_type: "PD", lot_sizing: "EX" } } },
    };
    const modal = (
      <MrpItemMasterModal
        open
        mode="edit"
        existingRow={row}
        activeCompany="US01"
        defaultPlant="US01-01"
        plantsList={[]}
        vendorsList={[]}
        catalogItems={[]}
        onClose={() => {}}
        onSubmitPayload={async () => {}}
        pushToast={() => {}}
      />
    );
    const planner = renderLive("ridgeway-cnc", "cnc_job_shop", modal, {
      capabilities: { is_admin: false, can_edit_planning_params: true, can_edit_engineering_master: false, can_manage_finance_master: false },
    });
    expect(screen.queryByRole("button", { name: "Full record" })).not.toBeInTheDocument();
    expect(screen.queryByTestId("mm02-reorder-point")).not.toBeInTheDocument();
    fireEvent.change(screen.getByTestId("mm02-mrp-type"), { target: { value: "VB" } });
    expect(screen.getByTestId("mm02-reorder-point")).toBeInTheDocument();
    planner.unmount();

    renderLive("ridgeway-cnc", "cnc_job_shop", modal);
    expect(screen.getByRole("button", { name: "Full record" })).toBeInTheDocument();
  });

});
