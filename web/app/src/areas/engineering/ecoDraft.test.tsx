import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor } from "@testing-library/react";
import { jsonResp, renderLive } from "../../test/liveView";
import { ChangesEcoView } from "./ChangesEcoView";
import { EcoDetailDrawer } from "./EcoDetailDrawer";

afterEach(() => { vi.restoreAllMocks(); });

it.each([false, true])("creates an assembly ECO with an explicit process and an optional operation (chosen: %s)", async (chooseStep) => {
  const part = "MHC-VALVE-ASSY";
  const route = (item_id: string, revision: string, op_seq: number, name: string) => ({
    data: { company: "US01", item_id, revision, ops: [{ op_seq, name }] },
  });
  const created: Record<string, unknown>[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/master/items")) {
      return jsonResp({ ok: true, data: { items: [part, "SPOOL"].map((id) => ({ id, data: { id } })) } });
    }
    if (path.endsWith("/master/routings")) {
      const items = [
        route(part, "A", 10, "Bench test"),
        route(part, "B", 20, "Inspection"),
        route("SPOOL", "A", 10, "Hone spool"),
        { ...route(part, "A", 30, "Polish"), archived: true },
      ];
      return jsonResp({ ok: true, data: { items } });
    }
    if (path.endsWith("/ecm/ecos") && init?.method === "POST") {
      const eco = JSON.parse(String(init.body));
      created.push(eco);
      return jsonResp({ ok: true, data: { eco } });
    }
    return jsonResp({ ok: true, data: {} });
  });

  renderLive("midwest", "enterprise_mfg", <ChangesEcoView />);
  fireEvent.click(await screen.findByTestId("new-eco-btn"));
  const change = (field: RegExp, value: string) => fireEvent.change(screen.getByLabelText(field), { target: { value } });
  change(/^Part ID$/, part);
  const process = /Manufacturing Process/;
  const operation = /Affected Operation/;
  const save = screen.getByRole("button", { name: "Create ECO" });
  expect(screen.getByLabelText(process)).toHaveValue("");
  expect(await screen.findByLabelText(operation)).toHaveValue("");
  fireEvent.click(save);
  expect(created).toHaveLength(0);
  expect(screen.getByLabelText(process)).toBeInvalid();
  change(process, "assembly");
  change(operation, "10");
  change(/^Part ID$/, "SPOOL");
  expect(screen.getByLabelText(process)).toHaveValue("");
  expect(screen.getByLabelText(operation)).toHaveValue("");
  change(/^Part ID$/, part);
  change(operation, "10");
  change(/From Revision/, "B");
  expect(screen.getByLabelText(operation)).toHaveValue("");
  change(/From Revision/, "A");
  expect(screen.getByLabelText(operation)).toHaveTextContent("Op 10 · Bench test");
  expect(screen.getByLabelText(operation)).not.toHaveTextContent(/Inspection|Hone spool|Polish/);
  change(process, "assembly");
  if (chooseStep) change(operation, "10");
  fireEvent.click(save);
  await waitFor(() => expect(created).toHaveLength(1));
  expect(created[0]).toMatchObject({ part_id: part, process_kind: "assembly" });
  if (chooseStep) expect(created[0]).toHaveProperty("affected_op_seq", 10);
  else expect(created[0]).not.toHaveProperty("affected_op_seq");
});

it("keeps a Sales request unassigned until Engineering chooses a process and a routing change", async () => {
  const eco = { eco_id: "ECO-1", part_id: "VALVE", from_rev: "A", to_rev: "B", title: "Test request", status: "draft", sales_order_id: "SO-1" };
  const patches: Record<string, unknown>[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    if (init?.method === "PATCH") {
      const patch = JSON.parse(String(init.body));
      patches.push(patch);
      Object.assign(eco, patch);
    }
    const data = new URL(String(input), "http://localhost").pathname.endsWith("/detail") ? { eco } : {};
    return jsonResp({ ok: true, data });
  });
  renderLive("midwest", "enterprise_mfg",
    <EcoDetailDrawer ecoId="ECO-1" onClose={vi.fn()} onOpenImplement={vi.fn()} workflows={[]} members={[]} liveItems={[]} />);
  fireEvent.click(await screen.findByTestId("eco-detail-edit-btn"));
  expect(screen.getByLabelText(/Manufacturing Process/)).toHaveValue("");
  fireEvent.change(screen.getByLabelText("Reason"), { target: { value: "Add a seal kit" } });
  fireEvent.click(screen.getByTestId("eco-edit-save-btn"));
  await waitFor(() => expect(screen.queryByTestId("eco-edit-draft-panel")).toBeNull());
  expect(patches[0]).not.toHaveProperty("process_kind");
  fireEvent.click(screen.getByTestId("eco-detail-edit-btn"));
  fireEvent.change(screen.getByLabelText(/Manufacturing Process/), { target: { value: "assembly" } });
  fireEvent.click(screen.getByRole("button", { name: "Add Routing Step" }));
  const step = screen.getByLabelText("Routing change 1 operation number");
  expect(step).toHaveValue(null);
  fireEvent.change(screen.getByPlaceholderText("Operation name"), { target: { value: "Bench test" } });
  fireEvent.click(screen.getByTestId("eco-edit-save-btn"));
  expect(patches).toHaveLength(1);
  fireEvent.change(step, { target: { value: "10" } });
  fireEvent.click(screen.getByTestId("eco-edit-save-btn"));
  await waitFor(() => expect(patches).toHaveLength(2));
  expect(patches[1]).toMatchObject({ process_kind: "assembly" });
  expect(patches[1].routing_changes).toEqual([{ action: "update", seq: 10, op_name: "Bench test" }]);
  expect(patches[1]).not.toHaveProperty("affected_op_seq");
});
