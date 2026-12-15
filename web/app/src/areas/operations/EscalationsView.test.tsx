import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, within } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { EscalationsView } from "./EscalationsView";

afterEach(() => {
  vi.restoreAllMocks();
  localStorage.clear();
});

async function openRequest(editable = true) {
  const now = Date.now();
  const ticket = {
    id: "ESC-1", title: "Northstar needs four more valves", company: "US01",
    summary: "Can Milwaukee build four by Dec 29?", department: "operations",
    priority: "normal", status: "open", entity_kind: "sales_order", entity_id: "SO-1",
    created_by_name: "Shari", created_at: new Date(now).toISOString(),
    hours_remaining: 24, sla_due_at: new Date(now + 86_400_000).toISOString(),
    assignee_role: "planner", comment_count: 0, attachment_count: 0,
    available_assignees: [{ user_id: "user-1", email: "ops@bomcad.test", display_name: "Austin", roles: ["planner"] }],
  };
  const second = {
    ...ticket, id: "ESC-2", title: "Check capacity", is_overdue: true,
    hours_remaining: -2, sla_due_at: new Date(now - 7_200_000).toISOString(),
    comment_count: 1, attachment_count: 1, assignee_user_id: "user-1", assignee_user_name: "Austin",
    comments: [{ id: "c1", author_name: "Austin", body: "Checking with the shop.", created_at: ticket.created_at }],
    attachments: [{ id: "a1", filename: "capacity.pdf", byte_size: 900, uploaded_by_name: "Shari" }],
  };
  const tickets = [ticket, second];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
    const path = new URL(String(input), "http://localhost").pathname;
    const data = path.endsWith("/escalations")
      ? { company: "US01", total: 2, overdue_count: 1, department_counts: { operations: 2 }, escalations: tickets }
      : tickets.find((item) => path.endsWith(`/escalations/${item.id}`)) ?? { members: [] };
    return jsonResp({ ok: true, data });
  });
  renderLive("midwest", "enterprise_mfg", <EscalationsView />, { capabilities: { can_write_draft: editable } });
  const open = async (id: string) => {
    fireEvent.click(await screen.findByTestId(`escalation-open-${id}`));
    await screen.findByTestId("escalation-sla-banner");
    return within(screen.getByTestId("escalation-detail-drawer"));
  };
  return { drawer: await open("ESC-1"), open, ticket };
}

it("shows the question, deadline and queue before offering one response form at a time", async () => {
  const { drawer, ticket } = await openRequest();
  const choose = (name: string) => fireEvent.click(drawer.getByRole("button", { name }));
  expect(drawer.getByText(ticket.summary)).toBeVisible();
  expect(drawer.getByText("Unassigned")).toBeVisible();
  expect(drawer.getByText("24 hours left")).toBeVisible();
  expect(drawer.getByText(/Response due/)).toHaveAttribute("datetime", ticket.sla_due_at);
  expect(screen.getByTestId("escalation-detail-drawer").querySelector("input,select,textarea")).toBeNull();
  choose("Assign");
  expect(drawer.getByRole("button", { name: "Assign to me" })).toBeVisible();
  choose("Comment");
  expect(drawer.queryByRole("combobox")).toBeNull();
  fireEvent.change(drawer.getByLabelText("Comment"), { target: { value: "Checking stock" } });
  choose("Attach file");
  expect(drawer.queryByLabelText("Comment")).toBeNull();
  expect(drawer.getByTestId("escalation-attachment-file-input")).toBeInTheDocument();
  choose("Resolve");
  expect(drawer.queryByTestId("escalation-attachment-file-input")).toBeNull();
  expect(drawer.getByTestId("escalation-resolve-btn")).toBeDisabled();
  choose("Comment");
  expect(drawer.getByLabelText("Comment")).toHaveValue("Checking stock");
});

it("keeps drafts with their request and shows the overdue request's files and comments immediately", async () => {
  const { drawer, open } = await openRequest();
  fireEvent.click(drawer.getByRole("button", { name: "Comment" }));
  fireEvent.change(drawer.getByLabelText("Comment"), { target: { value: "Checking stock" } });
  fireEvent.click(drawer.getByRole("button", { name: "Close" }));
  const next = await open("ESC-2");
  expect(next.getByText("2 hours overdue")).toBeVisible();
  expect(next.getByRole("button", { name: "capacity.pdf" })).toBeVisible();
  expect(next.getByText("Checking with the shop.")).toBeVisible();
  fireEvent.click(next.getByRole("button", { name: "Reply" }));
  expect(next.getByLabelText("Reply")).toHaveValue("");
});

it("lets read-only members see the request without offering actions that write to it", async () => {
  const { drawer, ticket } = await openRequest(false);
  expect(drawer.getByText(ticket.summary)).toBeVisible();
  expect(drawer.queryByRole("button", { name: /Assign|Edit details|Attach file|Comment|Resolve/ })).toBeNull();
});
