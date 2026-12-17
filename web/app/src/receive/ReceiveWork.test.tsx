import { lazy } from "react";
import { QueryClient, QueryClientProvider } from "@tanstack/react-query";
import { act, fireEvent, render, screen, waitFor } from "@testing-library/react";
import { afterEach, beforeEach, expect, it, vi } from "vitest";
import { keptWork } from "../kept/store";
import * as pdf from "../kept/pdf";
import { newWork, workFile, type WorkKind } from "../kept/work";
import { ReceiveFrame, type ReceiverProps } from "./frame";
import { openReceiver } from "./opening";
import { ReceiveWork } from "./ReceiveWork";
import { arrivingKinds, receivers } from "./receivers";

interface Wish { item: string }

vi.mock("./receivers", async original => {
  const actual = await original<typeof import("./receivers")>();
  const { declareKind } = await import("../kept/work");
  const wishes = declareKind<Wish>({
    name: "wish", noun: "wish", prefix: "WSH", page: "wishes/", arena: "capex",
    title: wish => wish.item,
    fields: value => typeof (value as Wish)?.item === "string" ? { item: (value as Wish).item } : undefined,
    problem: () => "", revised: wish => wish,
  });
  return { ...actual, arrivingKinds: [...actual.arrivingKinds, wishes] };
});

vi.mock("../state/AppStateContext", () => ({
  useAppState: () => ({
    activeTenant: "shop", activeTenantObj: { companies: ["WEST"], legal_name: "Marigold Electric" },
    liveAuthenticated: true, navigate: vi.fn(),
  }),
}));

const source = "https://bomcad.com";
const nonce = "c4f40d5a-fdfe-4d1e-94bc-dabfae6bc6bf";

beforeEach(async () => {
  await new Promise<void>(resolve => {
    const request = indexedDB.deleteDatabase("bomcad-kept");
    request.onsuccess = request.onerror = request.onblocked = () => resolve();
  });
  vi.stubGlobal("fetch", vi.fn(async () => new Response(JSON.stringify({ ok: true, data: {
    items: [{ id: "WEST", archived: false, data: { legal_name: "Marigold Electric", currency: "USD" } }],
  } }), { headers: { "Content-Type": "application/json" } })));
});

afterEach(() => {
  window.history.replaceState(null, "", "/");
  sessionStorage.clear();
  vi.unstubAllGlobals();
  delete receivers.wish;
});

it("chooses a single job from a PDF before passing it to a company", async () => {
  const wishes = arrivingKinds.find(kind => kind.name === "wish") as WorkKind<Wish>;
  const first = newWork(wishes, { item: "Truck 3" });
  const second = newWork(wishes, { item: "Truck 6" });
  const reader = vi.spyOn(pdf, "readWorkPdf").mockResolvedValueOnce([first, second]);
  render(<QueryClientProvider client={new QueryClient()}><ReceiveWork /></QueryClientProvider>);
  act(() => openReceiver());
  fireEvent.change(await screen.findByLabelText("PDF or file to bring in"), {
    target: { files: [new File(["%PDF-"], "trucks.pdf")] },
  });
  expect(await screen.findByText("Choose one job from the PDF")).toBeVisible();
  reader.mockRestore();
  expect(await keptWork(first.id, [wishes])).toBeUndefined();
  fireEvent.click(screen.getByRole("button", { name: "Truck 6" }));
  await waitFor(async () => expect(await keptWork(second.id, [wishes])).toEqual(second));
  expect(await keptWork(first.id, [wishes])).toBeUndefined();
});

it("shows work no receiver takes in yet, keeps it, and brings it in once its receiver is declared", async () => {
  const wishes = arrivingKinds.find(kind => kind.name === "wish") as WorkKind<Wish>;
  const wish = newWork(wishes, { item: "A second lift for truck 6" });
  const tool = { postMessage: vi.fn(), closed: false } as unknown as Window;
  vi.stubGlobal("opener", tool);
  window.history.replaceState(null, "", "?" + new URLSearchParams({ handoff: nonce, "handoff-origin": source, "handoff-tenant": "shop" }));
  const view = render(<QueryClientProvider client={new QueryClient()}><ReceiveWork /></QueryClientProvider>);
  await waitFor(() => expect(tool.postMessage).toHaveBeenCalledWith({ type: "bomcad-work-request", nonce }, source));
  const handoff = new MessageEvent("message", { origin: source, data: { type: "bomcad-work", nonce, work: workFile(wish), files: [] } });
  Object.defineProperty(handoff, "source", { value: tool });
  act(() => { window.dispatchEvent(handoff); });

  const drawer = await screen.findByRole("dialog", { name: "Bring in a wish" });
  expect(drawer).toHaveTextContent("A second lift for truck 6");
  expect(drawer).toHaveTextContent("It goes to Capital requests in Tickets");
  await waitFor(async () => expect(await keptWork(wish.id, [wishes])).toEqual(wish));
  fireEvent.click(screen.getByText("Close", { selector: "button" }));
  expect(window.location.search).toBe("");

  receivers.wish = lazy(async () => ({ default: function WishReceiver({ work, finish }: ReceiverProps<Wish>) {
    return <ReceiveFrame actions={<button type="button" className="btn btn-primary" onClick={finish}>Request it</button>}>
      <p>{work.draft.item}</p>
    </ReceiveFrame>;
  } }));
  act(() => openReceiver());
  fireEvent.click(await screen.findByRole("button", { name: "A second lift for truck 6" }));
  fireEvent.click(await screen.findByRole("button", { name: "Request it" }));
  await waitFor(async () => expect(await keptWork(wish.id, [wishes])).toBeUndefined());
  expect(screen.queryByRole("dialog")).toBeNull();
  view.unmount();
});
