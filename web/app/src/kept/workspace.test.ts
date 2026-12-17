import { afterEach, expect, it, vi } from "vitest";
import { estimates, newGuestSale } from "../areas/operations/guest/guestSalesRecord";
import { workFile } from "./work";
import { arrivingTenant, finishArrivingWork, hostingRequest, openInWorkspace, readInvitation, requestArrivingWork } from "./workspace";

const source = "https://bomcad.com";
const nonce = "c4f40d5a-fdfe-4d1e-94bc-dabfae6bc6bf";

function message(origin: string, from: Window, data: object) {
  const event = new MessageEvent("message", { origin, data });
  Object.defineProperty(event, "source", { value: from });
  window.dispatchEvent(event);
}

function pending() {
  const params = new URLSearchParams({ handoff: nonce, "handoff-origin": source, "handoff-tenant": "west" });
  window.history.replaceState(null, "", "?" + params.toString());
}

afterEach(() => {
  window.history.replaceState(null, "", "/");
  sessionStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
});

it("opens the workspace where the work belongs and hands over the same record until it arrives", async () => {
  const workspace = { postMessage: vi.fn() } as unknown as Window;
  const open = vi.spyOn(window, "open").mockReturnValue(workspace);
  const estimate = newGuestSale("estimate");
  openInWorkspace("https://shop.example.org/?tenant=west#books/money-in", estimates, estimate);
  const url = new URL(open.mock.calls[0][0] as string);
  const request = { type: "bomcad-work-request", nonce: url.searchParams.get("handoff") };
  expect(url.searchParams.get("route")).toBe("books/money-in?tab=invoices");
  expect(url.searchParams.get("start")).toBe("estimate-billing");
  expect(url.searchParams.get("tenant")).toBe("west");
  expect(arrivingTenant(url.search)).toBe("west");
  expect(url.href).not.toContain(estimate.id);

  message(url.origin, workspace, request);
  message(url.origin, workspace, request);
  await vi.waitFor(() => expect(workspace.postMessage).toHaveBeenCalledTimes(2));
  expect(workspace.postMessage).toHaveBeenLastCalledWith(
    { type: "bomcad-work", nonce: request.nonce, work: workFile(estimate), files: [] },
    url.origin,
  );
  message(url.origin, workspace, { ...request, type: "bomcad-work-finished" });
  message(url.origin, workspace, request);
  await new Promise(resolve => setTimeout(resolve));
  expect(workspace.postMessage).toHaveBeenCalledTimes(2);
});

it("waits for the intended company and keeps the work for the tab until it is brought in", () => {
  pending();
  const tool = { postMessage: vi.fn(), closed: false } as unknown as Window;
  vi.stubGlobal("opener", tool);
  const received = vi.fn();
  const unavailable = vi.fn();
  const model = new File(["solid"], "Bracket.step");
  requestArrivingWork("west", received, unavailable);
  expect(tool.postMessage).toHaveBeenCalledWith({ type: "bomcad-work-request", nonce }, source);
  message(source, tool, { type: "bomcad-work", nonce, work: "kept record", files: [model, "not a file"] });
  expect(received).toHaveBeenCalledWith({ work: "kept record", files: [model] });
  expect(arrivingTenant()).toBe("west");
  expect(unavailable).not.toHaveBeenCalled();

  vi.stubGlobal("opener", null);
  requestArrivingWork("west", received, unavailable);
  expect(received).toHaveBeenLastCalledWith({ work: "kept record", files: [] });
  finishArrivingWork();
  expect(arrivingTenant()).toBeNull();
  expect(sessionStorage.length).toBe(0);
});

it("asks for the file when a different signed-in company opens the link", () => {
  pending();
  const tool = { postMessage: vi.fn(), closed: false } as unknown as Window;
  vi.stubGlobal("opener", tool);
  const received = vi.fn();
  const unavailable = vi.fn();
  requestArrivingWork("east", received, unavailable);
  expect(unavailable).toHaveBeenCalledWith(expect.stringContaining("company in your link"));
  expect(tool.postMessage).not.toHaveBeenCalledWith(expect.objectContaining({ type: "bomcad-work-request" }), source);
  expect(received).not.toHaveBeenCalled();
});

it("takes nothing from a page that isn't a Bomcad tool", () => {
  const params = new URLSearchParams({ handoff: nonce, "handoff-origin": "https://elsewhere.example", "handoff-tenant": "west" });
  window.history.replaceState(null, "", "?" + params.toString());
  const tool = { postMessage: vi.fn(), closed: false } as unknown as Window;
  vi.stubGlobal("opener", tool);
  const unavailable = vi.fn();
  requestArrivingWork("west", vi.fn(), unavailable);
  expect(tool.postMessage).not.toHaveBeenCalled();
  expect(unavailable).toHaveBeenCalledWith(expect.stringContaining("Choose the PDF"));
});

it("reopens the invited work before offering the hosted workspace", () => {
  const recordId = "EST-20261216-AABBCCDD";
  const address = "https://shop.example.org/?studio=books&start=estimate-billing#access=invite_example";
  window.history.replaceState(null, "", "#" + new URLSearchParams({ open: recordId, workspace: address }));
  expect(readInvitation()).toEqual({ recordId, address, host: "shop.example.org" });
  expect(window.location.hash).toBe("#open=" + recordId);
  const estimate = { ...newGuestSale("estimate"), id: recordId };
  expect(new URL(hostingRequest(estimates, estimate)).searchParams.get("subject"))
    .toBe("Hosted Bomcad · Estimates and invoices · " + recordId);
});
