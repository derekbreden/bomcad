import { afterEach, describe, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { jsonResp, renderLive, type CapturedRequest } from "../../test/liveView";
import { ChangesEcoView } from "./ChangesEcoView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
  sessionStorage.clear();
});

describe("Change orders: what waits on Engineering and the records an ECO names", () => {
  it("ChangesEcoView opens on what waits on Engineering: requests from Sales and Quality first, then reviews", async () => {
    sessionStorage.clear();
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const url = new URL(String(input), "http://localhost");
      if (url.pathname.endsWith("/ecm/ecos")) {
        return jsonResp({
          ok: true,
          data: {
            ecos: [
              { eco_id: "ECO-OWN-1", part_id: "PRT-1", from_rev: "A", to_rev: "B", title: "Own draft", status: "draft", created_at: "2026-01-01T00:00:00Z" },
              { eco_id: "ECO-REV-2", part_id: "PRT-1", from_rev: "A", to_rev: "B", title: "Under review", status: "in_review", created_at: "2026-01-02T00:00:00Z" },
              { eco_id: "ECO-SO-3", part_id: "PRT-2", from_rev: "A", to_rev: "B", title: "Customer special", status: "draft", lane: "special_order_fast_track", sales_order_id: "SO-100", customer_id: "C-1", created_at: "2026-01-03T00:00:00Z" },
              { eco_id: "ECO-NCR-4", part_id: "PRT-3", from_rev: "A", to_rev: "B", title: "Fix bore runout", status: "draft", source_ncr_id: "NCR-7", created_at: "2026-01-04T00:00:00Z" },
              { eco_id: "ECO-DONE-5", part_id: "PRT-3", from_rev: "B", to_rev: "C", title: "Done", status: "implemented", created_at: "2025-12-01T00:00:00Z" },
            ],
          },
        });
      }
      if (url.pathname.endsWith("/ecm/workflows")) return jsonResp({ ok: true, data: { workflows: [] } });
      if (url.pathname.endsWith("/members")) return jsonResp({ ok: true, data: { members: [] } });
      if (url.pathname.endsWith("/files")) return jsonResp({ ok: true, data: { files: [] } });
      if (url.pathname.includes("/master/")) return jsonResp({ ok: true, data: { items: [] } });
      return jsonResp({ ok: true, data: {} });
    });

    renderLive("ridgeway-cnc", "cnc_job_shop", <ChangesEcoView />);

    await screen.findByTestId("eco-row-ECO-SO-3");
    const order = screen.getAllByTestId(/^eco-row-/).map((row) => row.getAttribute("data-testid"));
    expect(order).toEqual([
      "eco-row-ECO-SO-3",
      "eco-row-ECO-NCR-4",
      "eco-row-ECO-REV-2",
      "eco-row-ECO-OWN-1",
      "eco-row-ECO-DONE-5",
    ]);
    expect(screen.getByTestId("eco-group-waiting").textContent).toContain("Waiting on Engineering");
    expect(screen.getByTestId("eco-group-waiting").textContent).toContain("3");
    expect(screen.getByTestId("eco-row-ECO-SO-3").textContent).toContain("Sales");
    expect(screen.getByTestId("eco-row-ECO-NCR-4").textContent).toContain("Quality");

    fireEvent.click(screen.getByTestId("eco-source-link-ECO-NCR-4"));
    expect(sessionStorage.getItem("bomcad.quality.focusNcrId")).toBe("NCR-7");
  });

  it("EcoDetailDrawer opens its source NCR, lists linked issues, links an existing issue, and keeps the Jira link out of the action row", async () => {
    const requests: CapturedRequest[] = [];
    const eco = {
      eco_id: "ECO-2026-0001",
      part_id: "MHC-VALVE-ASSY",
      from_rev: "A",
      to_rev: "B",
      title: "Cold-weather rod seal chamfer Rev B",
      status: "draft",
      lane: "quality_capa_fix",
      source_ncr_id: "NCR-2026-0010",
    };
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
      const url = new URL(String(input), "http://localhost");
      const method = init?.method ?? "GET";
      const parsedBody = typeof init?.body === "string" && init.body.length > 0 ? JSON.parse(init.body) : undefined;
      requests.push({ method, path: url.pathname, search: url.search, body: parsedBody });
      if (url.pathname.endsWith("/ecm/ecos/ECO-2026-0001/detail")) {
        return jsonResp({
          ok: true,
          data: { eco, workflow: null, signoffs: [], checklist: [], comments: [], audit_events: [], current_bom_lines: [], open_work_orders: [], approval_progress: { ready_to_approve: false, remaining_stages: [], incomplete_required_checklist_count: 0 } },
        });
      }
      if (url.pathname.endsWith("/issues/projects")) {
        return jsonResp({
          ok: true,
          data: [{ key: "ENG", name: "Engineering", description: "", company: "US01", board_kind: "scrum", workflow: { statuses: [{ key: "triage", name: "Triage", category: "todo" }], transitions: [] }, next_issue_number: 6, archived: false, version: 1, created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-01T00:00:00Z" }],
        });
      }
      if (url.pathname.endsWith("/issues") && method === "GET" && url.searchParams.get("linked_entity_kind") === "eco") {
        return jsonResp({
          ok: true,
          data: {
            items: [{ id: "i-1", key: "ENG-1", project_key: "ENG", company: "US01", issue_type: "change_request", title: "Update chamfer drawing and run FEA", description: "", status: "triage", status_category: "todo", priority: "high", reporter_id: "u-1", logged_minutes: 0, rank: 1, labels: [], components: [], custom_fields: {}, version: 1, created_at: "2026-01-01T00:00:00Z", updated_at: "2026-01-01T00:00:00Z" }],
            total: 1,
            limit: 50,
            offset: 0,
          },
        });
      }
      if (url.pathname.endsWith("/issues/ENG-5/links") && method === "POST") {
        return jsonResp({ ok: true, data: { id: "l-1", issue_key: "ENG-5", target: parsedBody?.target, created_by: "u-1", created_at: "2026-01-01T00:00:00Z" } });
      }
      if (url.pathname.endsWith("/files")) return jsonResp({ ok: true, data: { files: [] } });
      if (url.pathname.endsWith("/comments")) return jsonResp({ ok: true, data: { comments: [] } });
      return jsonResp({ ok: true, data: {} });
    });

    sessionStorage.clear();
    renderLive(
      "midwest-hydraulic",
      "enterprise_mfg",
      <EcoDetailDrawer ecoId="ECO-2026-0001" onClose={vi.fn()} onOpenImplement={vi.fn()} workflows={[]} members={[]} liveItems={[]} />,
    );

    const issues = await screen.findByTestId("eco-linked-issues");
    await waitFor(() => expect(issues.textContent).toContain("ENG-1"));
    expect(issues.textContent).toContain("Update chamfer drawing and run FEA");
    expect(issues.textContent).toContain("Triage");
    expect(screen.queryByText(/Link Jira/)).toBeNull();

    fireEvent.click(screen.getByTestId("eco-detail-ncr-link"));
    expect(sessionStorage.getItem("bomcad.quality.focusNcrId")).toBe("NCR-2026-0010");

    fireEvent.click(screen.getByTestId("linked-issues-link-btn"));
    fireEvent.change(screen.getByTestId("linked-issues-key-input"), { target: { value: "eng-5" } });
    fireEvent.click(screen.getByTestId("linked-issues-link-submit"));
    await waitFor(() => {
      const post = requests.find((r) => r.method === "POST" && r.path.endsWith("/issues/ENG-5/links"));
      expect(post?.body).toMatchObject({
        target: { kind: "domain_entity", entity_kind: "eco", entity_id: "ECO-2026-0001" },
      });
    });
  });
});
