import { afterEach, describe, expect, it, vi } from "vitest";
import { screen, waitFor } from "@testing-library/react";
import { formatLocalTimestamp } from "../../lib/format";
import { jsonResp, renderLive } from "../../test/liveView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";

afterEach(() => {
  vi.restoreAllMocks();
});

const stages = [
  { stage_id: "eng", name: "Engineering Review", order: 1, mode: "parallel", roles: ["engineer"], min_approvals: 1 },
  { stage_id: "qa", name: "Quality Review", order: 1, mode: "parallel", roles: ["quality_inspector"], min_approvals: 1 },
];

function mockDetail(opts: { signedEng: boolean; missing: string[]; checklistOpen: number }) {
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const url = new URL(String(input), "http://localhost");
    if (url.pathname.endsWith("/ecm/ecos/ECO-9/detail")) {
      return jsonResp({
        ok: true,
        data: {
          eco: { eco_id: "ECO-9", part_id: "VALVE-1", from_rev: "A", to_rev: "B", title: "Seal chamfer", status: "in_review", lane: "standard_ccb", reason: "Field seal leak at -20F" },
          workflow: { workflow_id: "wf", name: "Standard CCB", lane: "standard_ccb", stages },
          signoffs: opts.signedEng
            ? [{ id: "S1", eco_id: "ECO-9", company: "US01", stage_id: "eng", stage_name: "Engineering Review", role: "engineer", actor_id: "U1", actor_name: "Kelly", decision: "approved", created_at: "2026-12-14T10:00:00Z" }]
            : [],
          checklist: [],
          comments: [],
          audit_events: [
            { event_type: "eco.created", occurred_at: "2026-12-16T01:13:00Z", actor_name: "Kelly", payload: { reason: "quality_defect" } },
            { event_type: "eco.workflow_snapshot_captured", recorded_at: "2026-12-15T19:14:00-06:00", actor_name: "Kelly" },
          ],
          current_bom_lines: [],
          open_work_orders: [],
          approval_progress: {
            ready_to_approve: false,
            remaining_stages: opts.signedEng ? ["qa"] : ["eng", "qa"],
            incomplete_required_checklist_count: opts.checklistOpen,
            missing_required_artifacts: opts.missing,
          },
        },
      });
    }
    if (url.pathname.endsWith("/files")) return jsonResp({ ok: true, data: { files: [] } });
    if (url.pathname.endsWith("/comments")) return jsonResp({ ok: true, data: { comments: [
      { id: "note", created_at: "2026-12-16T01:15:00Z", author_name: "Sue", body: "Check packing." },
    ] } });
    return jsonResp({ ok: true, data: {} });
  });
}

const drawer = <EcoDetailDrawer ecoId="ECO-9" onClose={vi.fn()} onOpenImplement={vi.fn()} workflows={[]} members={[]} liveItems={[]} />;
const reviewer = { is_admin: true, can_review_eco: true, can_approve_eco: true, can_edit_engineering_master: true };

it("orders comments and dated decisions by instant and shows the viewer’s local time", async () => {
  mockDetail({ signedEng: false, missing: [], checklistOpen: 0 });
  renderLive("mhc", "enterprise_mfg", drawer, { capabilities: reviewer });
  await screen.findByText("Check packing.");
  const history = screen.getByTestId("eco-activity-timeline");
  expect(history.children[0]).toHaveTextContent("Quality defect");
  expect(history.children[0]).toHaveTextContent(formatLocalTimestamp("2026-12-16T01:13:00Z"));
  expect(history.children[1]).toHaveTextContent("Review rules saved");
  expect(history.children[2]).toHaveTextContent(formatLocalTimestamp("2026-12-16T01:15:00Z"));
  expect(history.children[2]).toHaveTextContent("Check packing.");
});

describe("Approving a change order's stage says what it does at the point of decision", () => {
  it("names what the change order still needs after this approval", async () => {
    mockDetail({ signedEng: false, missing: ["cad_model", "drawing_pdf"], checklistOpen: 2 });
    renderLive("mhc", "enterprise_mfg", drawer, { capabilities: reviewer });

    const note = await screen.findByTestId("eco-decision-note-qa");
    expect(note.textContent).toBe(
      "Approving completes Quality Review. ECO-9 is approved once it also has Engineering Review's approval, 2 more required checklist items, the 3D CAD model and the 2D drawing PDF.",
    );
    expect(screen.getByTestId("eco-signoff-approve-qa").textContent).toBe("Approve Quality Review");
    expect(screen.getByTestId("eco-approval-needs").textContent).toContain("Approval also needs");
    expect(screen.queryByTestId("eco-detail-approve-btn")).toBeNull();
    expect(screen.getByRole("button", { name: "2 required checks left" })).toBeInTheDocument();
  });

  it("says plainly when this approval is the last one needed", async () => {
    mockDetail({ signedEng: true, missing: [], checklistOpen: 0 });
    renderLive("mhc", "enterprise_mfg", drawer, { capabilities: reviewer });

    await waitFor(() =>
      expect(screen.getByTestId("eco-decision-note-qa").textContent).toBe("Approving Quality Review approves ECO-9."),
    );
    expect(screen.queryByTestId("eco-approval-needs")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-approve-eng")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-changes-eng")).toBeNull();
    expect(screen.queryByTestId("eco-signoff-reject-eng")).toBeNull();
    expect(screen.queryByRole("button", { name: /required checks? left/ })).toBeNull();
  });
});
