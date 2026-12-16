import { resolveRouteTarget } from "./routing";

const requestType = "bomcad-sales-copy-request";
const responseType = "bomcad-sales-copy";
const finishType = "bomcad-sales-copy-finished";
const transferParam = "sales-copy";
const originParam = "sales-origin";
const tenantParam = "sales-tenant";
const publicSalesOrigin = "https://bomcad.com";
const isLoopback = (url: URL) => ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);

export interface SalesInvitation {
  recordId: string;
  address: string;
  host: string;
}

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

export function readSalesInvitation(): SalesInvitation | undefined {
  const params = new URLSearchParams(window.location.hash.slice(1));
  const address = params.get("workspace");
  const recordId = params.get("open");
  if (!address) return;
  params.delete("workspace");
  window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search + "#" + params);
  if (!recordId || !/^(EST|INV)-\d{8}-[0-9A-F]{8}$/.test(recordId)) return;
  try {
    const invitation = workspaceUrl(address);
    const access = new URLSearchParams(invitation.hash.slice(1)).get("access");
    if (invitation.pathname === "/" && access && /^[A-Za-z0-9_-]+$/.test(access)) {
      return { recordId, address: invitation.href, host: invitation.host };
    }
  } catch {
    // The saved work is still available on its own.
  }
}

export function requestSalesHosting(recordId: string) {
  const subject = "Hosted Bomcad · Estimates and invoices · " + recordId;
  const body = "Hi Derek, I'd like a hosted workspace to continue my " +
    (recordId.startsWith("INV-") ? "invoice" : "estimate") + ".";
  return "mailto:derekbreden+bomcad@gmail.com?subject=" + encodeURIComponent(subject) + "&body=" + encodeURIComponent(body);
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
  url.searchParams.set("studio", "books");
  url.searchParams.set("start", "billing");
  url.searchParams.set(transferParam, nonce);
  url.searchParams.set(originParam, window.location.origin);
  if (tenant) {
    url.searchParams.set("tenant", tenant);
    url.searchParams.set(tenantParam, tenant);
  }
  const access = new URLSearchParams(url.hash.slice(1)).get("access");
  url.hash = access ? new URLSearchParams({ access }).toString() : "";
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

export function hasSalesWorkspaceCopy(search = window.location.search) {
  return new URLSearchParams(search).has(transferParam);
}

function copyStorageKey(nonce: string, tenant: string | null) {
  return "bomcad.sales-workspace-copy." + nonce + "." + (tenant ?? "");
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
  return { address, nonce, origin, tenant: address.searchParams.get(tenantParam), guest: trusted ? window.opener : null };
}

export function finishSalesWorkspaceCopy() {
  const copy = pendingCopy();
  if (!copy) return;
  const { address, nonce, origin, guest } = copy;
  address.searchParams.delete(transferParam);
  address.searchParams.delete(originParam);
  address.searchParams.delete(tenantParam);
  window.history.replaceState(window.history.state, "", address);
  try { sessionStorage.removeItem(copyStorageKey(nonce, copy.tenant)); } catch {}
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
  const tenant = copy.tenant ?? activeTenant;
  if (tenant && tenant !== activeTenant) {
    finishSalesWorkspaceCopy();
    unavailable("Switch to the company in your link, then choose your editable file.");
    return;
  }
  if (!copy.tenant) {
    address.searchParams.set(tenantParam, tenant);
    window.history.replaceState(window.history.state, "", address);
  }

  const openFile = () => {
    unavailable("Choose the editable copy saved from the browser tool.");
  };
  const storageKey = copyStorageKey(nonce, tenant);
  try {
    const cached = sessionStorage.getItem(storageKey);
    if (cached) { received(cached); return; }
  } catch {}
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
    if (event.data.file.length <= 1_000_000) {
      try { sessionStorage.setItem(storageKey, event.data.file); } catch {}
    }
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
