import { afterEach, expect, it, vi } from "vitest";
import { finishSalesWorkspaceCopy, openSalesWorkspace, readSalesInvitation, requestSalesWorkspaceCopy, requestSalesHosting, salesWorkspaceTenant } from "./salesWorkspaceTransfer";

const source = "https://bomcad.com";
const nonce = "c4f40d5a-fdfe-4d1e-94bc-dabfae6bc6bf";

function message(origin: string, from: Window, data: object) {
  const event = new MessageEvent("message", { origin, data });
  Object.defineProperty(event, "source", { value: from });
  window.dispatchEvent(event);
}

function pending() {
  const params = new URLSearchParams({ "sales-copy": nonce, "sales-origin": source, "sales-tenant": "west" });
  window.history.replaceState(null, "", "?" + params.toString());
}

afterEach(() => {
  window.history.replaceState(null, "", "/");
  sessionStorage.clear();
  vi.restoreAllMocks();
  vi.unstubAllGlobals();
  vi.useRealTimers();
});

it("keeps the company from a workspace link and serves the same copy until import finishes", () => {
  const workspace = { postMessage: vi.fn() } as unknown as Window;
  const open = vi.spyOn(window, "open").mockReturnValue(workspace);
  openSalesWorkspace("https://shop.example.org/?tenant=west#books/money-in", "editable record");
  const url = new URL(open.mock.calls[0][0] as string);
  const request = { type: "bomcad-sales-copy-request", nonce: url.searchParams.get("sales-copy") };
  expect(url.searchParams.get("tenant")).toBe("west");
  expect(salesWorkspaceTenant(url.search)).toBe("west");
  expect(url.href).not.toContain("editable");

  message(url.origin, workspace, request);
  message(url.origin, workspace, request);
  expect(workspace.postMessage).toHaveBeenCalledTimes(2);
  expect(workspace.postMessage).toHaveBeenLastCalledWith(
    { type: "bomcad-sales-copy", nonce: request.nonce, file: "editable record" },
    url.origin,
  );
  message(url.origin, workspace, { ...request, type: "bomcad-sales-copy-finished" });
  message(url.origin, workspace, request);
  expect(workspace.postMessage).toHaveBeenCalledTimes(2);
});

it("waits for the intended company and keeps the handoff available until confirmation", () => {
  pending();
  const guest = { postMessage: vi.fn() } as unknown as Window;
  vi.stubGlobal("opener", guest);
  const received = vi.fn();
  const unavailable = vi.fn();
  requestSalesWorkspaceCopy("west", received, unavailable);
  message(source, guest, { type: "bomcad-sales-copy", nonce, file: "editable record" });
  expect(received).toHaveBeenCalledWith("editable record");
  expect(salesWorkspaceTenant()).toBe("west");
  expect(unavailable).not.toHaveBeenCalled();
  vi.stubGlobal("opener", null);
  requestSalesWorkspaceCopy("west", received, unavailable);
  expect(received).toHaveBeenCalledTimes(2);
  expect(received).toHaveBeenLastCalledWith("editable record");
  finishSalesWorkspaceCopy();
  expect(salesWorkspaceTenant()).toBeNull();
  expect(sessionStorage.length).toBe(0);
});

it("offers the file picker when a different signed-in company opens the link", () => {
  pending();
  const guest = { postMessage: vi.fn() } as unknown as Window;
  vi.stubGlobal("opener", guest);
  const received = vi.fn();
  const unavailable = vi.fn();
  requestSalesWorkspaceCopy("east", received, unavailable);
  expect(unavailable).toHaveBeenCalledWith(expect.stringContaining("company in your link"));
  expect(guest.postMessage).not.toHaveBeenCalledWith(expect.objectContaining({ type: "bomcad-sales-copy-request" }), source);
  expect(received).not.toHaveBeenCalled();
});

it("reopens the requested estimate before offering the private hosted invitation", () => {
  const recordId = "EST-20261216-AABBCCDD";
  const address = "https://shop.example.org/?studio=books&start=estimate-billing#access=invite_example";
  window.history.replaceState(null, "", "#" + new URLSearchParams({ open: recordId, workspace: address }));
  expect(readSalesInvitation()).toEqual({ recordId, address, host: "shop.example.org" });
  expect(window.location.hash).toBe("#open=" + recordId);
  expect(new URL(requestSalesHosting(recordId)).searchParams.get("subject")).toBe("Hosted Bomcad · Estimates and invoices · " + recordId);
});
