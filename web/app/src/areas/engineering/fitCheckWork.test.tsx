import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeAll, beforeEach, expect, it, vi } from "vitest";
import { workLink } from "../../kept/link";
import { readWorkInput } from "../../kept/open";
import { sheetPdf } from "../../kept/sheet";
import { fileDigest, keepFile, keptFile } from "../../kept/store";
import { newWork } from "../../kept/work";
import { peekNavHint } from "../../lib/navHints";
import { FrameContext } from "../../receive/frame";
import { FitCheckReceiver } from "./FitCheckReceiver";
import { fitChecks, type FitCheck } from "./fitCheckWork";
import { PublicCad } from "./PublicCad";

const navigate = vi.fn();
vi.mock("../../state/AppStateContext", () => ({
  useAppState: () => ({ navigate, pushToast: vi.fn() }),
  useCapabilities: () => ({ can_edit_engineering_master: true }),
}));

beforeAll(async () => {
  const worker = "pdfjs-dist/legacy/build/pdf.worker.mjs";
  Object.assign(globalThis, { pdfjsWorker: await import(/* @vite-ignore */ worker) });
});

beforeEach(async () => {
  window.history.replaceState(null, "", "/step-viewer/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

const bracket = new File(["ISO-10303-21; motor bracket with a cover"], "Motor bracket.step", { type: "model/step" });

async function check(): Promise<FitCheck> {
  return {
    model: { name: bracket.name, size: bracket.size, digest: await fileDigest(bracket) },
    layout: {
      fileId: "", sourceDigest: "a".repeat(64), resultDigest: "b".repeat(64), pair: false, moving: "Cover", fixed: "Bracket",
      move: { moving: 1, fixed: 0, axis: 0, distance: 2 }, gap: { clearance_mm: 2.4, intersection_volume_mm3: 0, surface_distance_mm: 2.4 },
    },
    before: { clearance_mm: 0.4, intersection_volume_mm3: 0, surface_distance_mm: 0.4 },
  };
}

it("keeps the files records refer to, the latest ten", async () => {
  const digests = [];
  for (let index = 0; index < 11; index++) digests.push(await keepFile(new File([`model ${index}`], `Model ${index}.step`)));
  expect(await keptFile(digests[0])).toBeUndefined();
  expect(await (await keptFile(digests[10]))!.arrayBuffer()).toEqual(await new File(["model 10"], "x").arrayBuffer());
});

it("opens a fit check from its link and asks for the same model, refusing another", async () => {
  const work = newWork(fitChecks, await check());
  window.history.replaceState(null, "", "/step-viewer/" + new URL(await workLink(fitChecks, work)).hash);
  render(<PublicCad tool="step-viewer" />);
  expect(await screen.findByText("Open Motor bracket.step to inspect the 3D model.")).toBeVisible();
  expect(screen.getByText("Cover X +2 mm · 0.4 mm clear → 2.4 mm clear")).toBeVisible();
  fireEvent.change(screen.getByLabelText("STEP file"), { target: { files: [new File(["another"], "Other.step")] } });
  expect(await screen.findByRole("alert")).toHaveTextContent("Other.step isn’t the model this fit check measured.");
});

it("shows the selected part in inches and the unmodified clearance to a recipient without the file", async () => {
  const draft = await check();
  draft.size = { solid: "Cover", isolated: true, mm: [50, 70, 3], unit: "in" };
  draft.layout!.move.distance = 0;
  draft.layout!.gap = draft.before!;
  const work = newWork(fitChecks, draft);
  window.history.replaceState(null, "", "/step-viewer/" + new URL(await workLink(fitChecks, work)).hash);
  render(<PublicCad tool="step-viewer" />);
  expect(await screen.findByText("Cover · X × Y × Z")).toBeVisible();
  expect(screen.getByText("1.969 × 2.756 × 0.118 in")).toBeVisible();
  expect(screen.getByText("As modeled · 0.4 mm clear")).toBeVisible();
  expect(await keptFile(draft.model.digest)).toBeUndefined();
});

it("keeps a measured opening distinct from the outside dimensions, even without the model", async () => {
  const draft = await check();
  draft.size = {
    solid: null, isolated: false, unit: "mm", mm: [26.25, 30, 20],
    dimension: { kind: "gap", mm: 18.25, solid: "Bracket", points: [[4, 12, 10], [22.25, 12, 10]] },
  };
  const work = newWork(fitChecks, draft);
  window.history.replaceState(null, "", "/step-viewer/" + new URL(await workLink(fitChecks, work)).hash);
  render(<PublicCad tool="step-viewer" />);
  expect(await screen.findByText("Gap at this point · 18.25 mm")).toBeVisible();
  expect(screen.getByText("26.25 × 30.00 × 20.00 mm")).toBeVisible();
  const pdf = await sheetPdf({ heading: "STEP dimensions", title: "Bracket" }, fitChecks, work);
  const file = new File([pdf], "Bracket.pdf", { type: "application/pdf" });
  expect(await readWorkInput(file, [fitChecks])).toEqual(work);
  for (const invalid of [{ mm: 26.25 }, { kind: "toString" }, { points: [[4, 12, 10]] }, { mm: NaN }]) {
    const size = { ...draft.size, dimension: { ...draft.size.dimension, ...invalid } };
    expect(fitChecks.fields({ ...draft, size })).toBeUndefined();
  }
}, 30_000);

it("puts the model it measured in the vault, scans it and opens Fit & Checks on it", async () => {
  const work = newWork(fitChecks, await check());
  const calls: { path: string; body: Record<string, unknown> }[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    const path = String(url).split("?")[0];
    calls.push({ path, body: options?.body ? JSON.parse(String(options.body)) : {} });
    const data = path.endsWith("/files") ? { file_id: "F-9", filename: bracket.name } : { run_id: "R-1", company: "SP01" };
    return new Response(JSON.stringify({ ok: true, data }), { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a fit check", subtitle: "Sunpulse", close: vi.fn(), chooser: null }}>
      <FitCheckReceiver work={work} files={[bracket]} tenant="shop" company={{ code: "SP01", name: "Sunpulse", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  fireEvent.click(await screen.findByRole("button", { name: "Save model to vault" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());
  expect(calls.find(call => call.path.endsWith("/files"))?.body).toMatchObject({ filename: "Motor bracket.step", company: "SP01" });
  expect(calls.find(call => call.path.endsWith("/cad/clash-scan"))?.body).toMatchObject({ company: "SP01", file_id: "F-9" });
  expect(peekNavHint("bomcad.fit.focusFileId")).toBe("F-9");
  expect(navigate).toHaveBeenCalledWith("eng.fit");
});
