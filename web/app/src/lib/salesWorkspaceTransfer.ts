import { resolveRouteTarget } from "./routing";

const requestType = "bomcad-sales-copy-request";
const responseType = "bomcad-sales-copy";
const finishType = "bomcad-sales-copy-finished";
const transferParam = "sales-copy";
const originParam = "sales-origin";
const tenantParam = "sales-tenant";
const publicSalesOrigin = "https://bomcad.com";
const isLoopback = (url: URL) => ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);

function workspaceUrl(address: string) {
  const input = address.trim();
  if (!input) throw new Error("Enter your workspace address.");
  let url: URL;
  try {
    url = new URL(input.includes("://") ? input : `https://${input}`);
  } catch {
    throw new Error("Enter a workspace address such as https://shop.example.com.");
  }
  if (url.username || url.password || (url.protocol !== "https:" && !(url.protocol === "http:" && isLoopback(url)))) {
    throw new Error("Enter the HTTPS address of your workspace.");
  }
  return url;
}

export function openSalesWorkspace(address: string, file: string) {
  const url = workspaceUrl(address);
  const nonce = crypto.randomUUID();
  const tenant = resolveRouteTarget(url.hash).tenant ||
    url.searchParams.get("tenant")?.trim() ||
    resolveRouteTarget(url.searchParams.get("route")).tenant ||
    resolveRouteTarget(url.pathname).tenant;
  url.search = "";
  url.searchParams.set("route", "books/money-in?tab=invoices");
  url.searchParams.set("start", "billing");
  url.searchParams.set(transferParam, nonce);
  url.searchParams.set(originParam, window.location.origin);
  if (tenant) {
    url.searchParams.set("tenant", tenant);
    url.searchParams.set(tenantParam, tenant);
  }
  if (!new URLSearchParams(url.hash.slice(1)).has("access")) url.hash = "";
  const origin = url.origin;
  const workspace = window.open(url.href, "_blank");
  if (!workspace) throw new Error("Allow the workspace tab to open, or download the editable copy.");

  const cleanup = () => {
    window.removeEventListener("message", request);
    window.clearTimeout(timeout);
  };
  const request = (event: MessageEvent) => {
    if (event.source !== workspace || event.origin !== origin || event.data?.nonce !== nonce) return;
    if (event.data.type === finishType) cleanup();
    if (event.data.type === requestType) workspace.postMessage({ type: responseType, nonce, file }, origin);
  };
  const timeout = window.setTimeout(cleanup, 20 * 60 * 1000);
  window.addEventListener("message", request);
}

export function salesWorkspaceTenant(search = window.location.search) {
  const params = new URLSearchParams(search);
  return params.has(transferParam) ? params.get(tenantParam) : null;
}

function pendingCopy() {
  const address = new URL(window.location.href);
  const nonce = address.searchParams.get(transferParam);
  const origin = address.searchParams.get(originParam);
  if (!nonce || !origin || !/^[0-9a-f-]{36}$/.test(nonce)) return;
  let trusted = false;
  try {
    const source = new URL(origin);
    trusted = source.origin === origin && (
      origin === publicSalesOrigin || origin === address.origin || (isLoopback(address) && isLoopback(source))
    );
  } catch {
    // The file picker is available when the link’s source is missing.
  }
  return { address, nonce, origin, guest: trusted ? window.opener : null };
}

export function finishSalesWorkspaceCopy() {
  const copy = pendingCopy();
  if (!copy) return;
  const { address, nonce, origin, guest } = copy;
  address.searchParams.delete(transferParam);
  address.searchParams.delete(originParam);
  address.searchParams.delete(tenantParam);
  window.history.replaceState(window.history.state, "", address);
  guest?.postMessage({ type: finishType, nonce }, origin);
}

export function requestSalesWorkspaceCopy(
  activeTenant: string,
  received: (file: string) => void,
  unavailable: (message: string) => void,
) {
  const copy = pendingCopy();
  if (!activeTenant || !copy) return;
  const { address, nonce, origin, guest } = copy;
  const tenant = salesWorkspaceTenant(address.search);
  if (tenant && tenant !== activeTenant) {
    finishSalesWorkspaceCopy();
    unavailable("Switch to the company in your link, then choose your editable file.");
    return;
  }

  const openFile = () => {
    finishSalesWorkspaceCopy();
    unavailable("Choose the editable copy saved from the browser tool.");
  };
  if (!guest) {
    openFile();
    return;
  }

  const cleanup = () => {
    window.removeEventListener("message", receive);
    window.clearTimeout(timeout);
  };
  const receive = (event: MessageEvent) => {
    if (event.source !== guest || event.origin !== origin ||
        event.data?.type !== responseType || event.data?.nonce !== nonce ||
        typeof event.data?.file !== "string") return;
    cleanup();
    received(event.data.file);
  };
  const timeout = window.setTimeout(() => {
    cleanup();
    openFile();
  }, 5000);
  window.addEventListener("message", receive);
  guest.postMessage({ type: requestType, nonce }, origin);
  return cleanup;
}
