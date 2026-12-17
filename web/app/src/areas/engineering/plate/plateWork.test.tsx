import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { fireEvent, render, screen, waitFor } from "@testing-library/react";
import { beforeEach, expect, it, vi } from "vitest";
import { workLink } from "../../../kept/link";
import { readWorkInput } from "../../../kept/open";
import { keptWorkOf } from "../../../kept/store";
import { newWork } from "../../../kept/work";
import { peekNavHint } from "../../../lib/navHints";
import { FrameContext } from "../../../receive/frame";
import { PublicCad } from "../PublicCad";
import { mountPlate } from "./drawing";
import { plateDxf } from "./dxf";
import { PlateReceiver } from "./PlateReceiver";
import { designFile, plates, readDrawing } from "./plateWork";

const navigate = vi.fn();
vi.mock("../../../state/AppStateContext", () => ({
  useAppState: () => ({ navigate }),
  useCapabilities: () => ({ can_edit_engineering_master: true }),
}));

beforeEach(async () => {
  window.history.replaceState(null, "", "/mounting-plate/");
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
});

it("keeps the plate as it is drawn and brings it back after the tab closes", async () => {
  const first = render(<PublicCad tool="mounting-plate" />);
  fireEvent.click(await screen.findByRole("button", { name: "Try a motor mount" }));
  fireEvent.change(await screen.findByRole("textbox", { name: "Rev" }), { target: { value: "C" } });
  await waitFor(async () => expect((await keptWorkOf(plates))[0]?.draft).toMatchObject({ name: "Motor mount", revision: "C" }));
  first.unmount();

  render(<PublicCad tool="mounting-plate" />);
  expect(await screen.findByRole("textbox", { name: "Rev" })).toHaveValue("C");
  expect(screen.getByRole("textbox", { name: "Drawing" })).toHaveValue("Motor mount");
});

it("opens the same plate from its design file and its link, and a DXF as a drawing", async () => {
  const work = newWork(plates, mountPlate());
  const file = designFile(work.draft, work);
  expect(file.name).toBe("Motor-mount-A.bomcad.json");
  expect((await readWorkInput(file, [plates]))?.id).toBe(work.id);
  expect((await readDrawing(file)).plate).toEqual(work.draft);
  expect(await readWorkInput(await workLink(plates, work), [plates])).toEqual(work);
  const dxf = new File([plateDxf(work.draft)], "Motor mount.dxf");
  expect((await readDrawing(dxf)).plate.holes).toHaveLength(work.draft.holes.length);
  await expect(readDrawing(new File(["{}"], "notes.json"))).rejects.toThrow("Choose a DXF drawing or a Bomcad plate design.");
});

it("saves an arriving plate to the vault as a working drawing and opens it in the plate studio", async () => {
  const work = newWork(plates, mountPlate());
  const uploads: Record<string, unknown>[] = [];
  vi.stubGlobal("fetch", vi.fn(async (url: string, options?: RequestInit) => {
    if (String(url).includes("/files")) uploads.push(JSON.parse(String(options?.body)));
    return new Response(JSON.stringify({ ok: true, data: { file_id: "F-1", filename: "Motor-mount-A.bomcad.json" } }),
      { headers: { "Content-Type": "application/json" } });
  }));
  const finish = vi.fn();
  render(<QueryClientProvider client={new QueryClient()}>
    <FrameContext.Provider value={{ title: "Bring in a plate", subtitle: "Sunpulse", close: vi.fn(), chooser: null }}>
      <PlateReceiver work={work} files={[]} tenant="shop" company={{ code: "SP01", name: "Sunpulse", currency: "USD" }} finish={finish} />
    </FrameContext.Provider>
  </QueryClientProvider>);
  fireEvent.click(screen.getByRole("button", { name: "Save to vault" }));
  await waitFor(() => expect(finish).toHaveBeenCalled());
  expect(uploads[0]).toMatchObject({
    filename: "Motor-mount-A.bomcad.json", company: "SP01", linked_entity_kind: "drawing", pdm_state: "in_work", revision: "A",
  });
  const saved = JSON.parse(new TextDecoder().decode(Uint8Array.from(atob(String(uploads[0].content_base64)), c => c.charCodeAt(0))));
  expect(saved).toMatchObject({ format: "bomcad-work", kind: "plate", id: work.id, draft: work.draft });
  expect(JSON.parse(peekNavHint("bomcad.parts.plateDesign")!)).toEqual(work.draft);
  expect(navigate).toHaveBeenCalledWith("eng.parts");
});
