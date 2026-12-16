import { afterEach, expect, it, vi } from "vitest";
import { fireEvent, screen, waitFor, within } from "@testing-library/react";
import { consumeNavHint } from "../../lib/navHints";
import { jsonResp, renderLive } from "../../test/liveView";
import type { EcoRecordDto } from "../../types/domain";
import { EcoRequirements } from "./EcoRequirements";

afterEach(() => {
  vi.restoreAllMocks();
});

function review(missing: string[], change: Partial<EcoRecordDto> = {}, canManage = true) {
  const sent: unknown[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input, init) => {
    const path = new URL(String(input), "http://localhost").pathname;
    if (path.endsWith("/quality/ncrs")) {
      const ncrs = [
        { ncr_id: "NCR-1", part_id: "V1", description: "Oil escaped" },
        { ncr_id: "NCR-2", part_id: "V1", description: "Bent post" },
        { ncr_id: "NCR-3", part_id: "V1", description: "Stale report", status: "closed" },
        { ncr_id: "NCR-4", part_id: "V1", description: "Wrong change", linked_eco_id: "ECO-8" },
        { ncr_id: "NCR-5", part_id: "V2", description: "Wrong part" },
      ];
      return jsonResp({ ok: true, data: { ncrs } });
    }
    if (path.endsWith("/quality/capas")) {
      const capas = [
        { capa_id: "CAPA-3", ncr_ids: ["NCR-2"], root_cause: "Bent in transit" },
        { capa_id: "CAPA-4", ncr_ids: ["NCR-1"], root_cause: "Seal leak" },
      ];
      return jsonResp({ ok: true, data: { capas } });
    }
    if (path.endsWith("/ecm/ecos/ECO-1/link-quality")) sent.push(JSON.parse(String(init?.body)));
    return jsonResp({ ok: true, data: {} });
  });
  const onUpload = vi.fn();
  const onClose = vi.fn();
  const onEdit = vi.fn();
  renderLive("valves", "enterprise_mfg", (
    <EcoRequirements
      eco={{ eco_id: "ECO-1", title: "Seal", status: "draft", part_id: "V1", from_rev: "A", to_rev: "B", ...change }}
      missing={missing} fitFailures={[]} files={[]} confirming={false} busy={false}
      onCancel={vi.fn()} onSubmit={vi.fn()} onClose={onClose} onEdit={onEdit} onUpload={onUpload}
    />
  ), { capabilities: { can_manage_quality: canManage }, companies: ["MH01"] });
  return { sent, onUpload, onClose, onEdit };
}

it("keeps file uploads separate from the CAPA that covers the report", async () => {
  const { sent, onUpload } = review(["drawing_pdf", "capa_record"], { source_ncr_id: "NCR-1" });
  const link = await screen.findByRole("button", { name: "Link CAPA" });
  expect(screen.getByTestId("eco-missing-artifacts")).toHaveTextContent("CAPA-4 · Seal leak");
  expect(screen.queryByText(/Bent in transit/)).toBeNull();
  fireEvent.click(screen.getByRole("button", { name: "Upload file" }));
  expect(onUpload).toHaveBeenCalledWith("drawing");
  fireEvent.click(link);
  await waitFor(() => expect(sent).toEqual([{ company: "MH01", capa_id: "CAPA-4" }]));
});

it("requires a choice among matching reports and excludes closed and unrelated ones", async () => {
  const { sent } = review(["ncr_record"]);
  const picker = await screen.findByRole("combobox", { name: "NCR for ECO-1" });
  expect(within(picker).getAllByRole("option")).toHaveLength(3);
  const link = screen.getByRole("button", { name: "Link NCR" });
  expect(link).toBeDisabled();
  fireEvent.change(picker, { target: { value: "NCR-2" } });
  fireEvent.click(link);
  await waitFor(() => expect(sent).toEqual([{ company: "MH01", ncr_id: "NCR-2" }]));
  fireEvent.click(screen.getByRole("button", { name: "New NCR" }));
  const part = await screen.findByTestId("ncr-part-input");
  expect(part).toHaveValue("V1");
  expect(part).toHaveAttribute("readonly");
  expect(screen.getByTestId("ncr-wo-input")).toHaveValue("");
});

it("uses the source CAPA to identify the NCR when starting from an action", async () => {
  const { sent } = review(["ncr_record"], { source_capa_id: "CAPA-3" });
  const link = await screen.findByRole("button", { name: "Link NCR" });
  expect(screen.getByTestId("eco-missing-artifacts")).toHaveTextContent("NCR-2 · Bent post");
  expect(screen.queryByRole("button", { name: "New NCR" })).toBeNull();
  fireEvent.click(link);
  await waitFor(() => expect(sent).toEqual([{ company: "MH01", ncr_id: "NCR-2" }]));
});

it("keeps the part and revision fixed for a new inspection plan", async () => {
  review(["inspection_plan"]);
  fireEvent.click(await screen.findByRole("button", { name: "New inspection plan" }));
  const plan = within(screen.getByTestId("quality-plan-drawer"));
  expect(plan.getByLabelText("Part ID")).toHaveValue("V1");
  expect(plan.getByLabelText("Revision")).toHaveValue("B");
  expect(plan.getByLabelText("Revision")).toHaveAttribute("readonly");
});

it("takes a fit check to the revised model and routing to the draft change", async () => {
  const { onClose, onEdit } = review(["fit_check", "routing_redline"], { after_file_id: "new-model" });
  fireEvent.click(await screen.findByRole("button", { name: "Edit routing" }));
  expect(onEdit).toHaveBeenCalledWith("routing");
  fireEvent.click(screen.getByRole("button", { name: "Check fit" }));
  expect(onClose).toHaveBeenCalled();
  expect(consumeNavHint("bomcad.fit.focusFileId")).toBe("new-model");
  expect(screen.queryByText("Upload file")).toBeNull();
});

it("keeps the requirement visible without offering quality edits or an upload to a reviewer", async () => {
  review(["capa_record"], {}, false);
  const needs = await screen.findByTestId("eco-approval-needs");
  expect(needs).toHaveTextContent("linked CAPA");
  expect(within(needs).queryByRole("button")).toBeNull();
});
