import starts from "../lib/starts.json";
import { resolveRouteTarget } from "../lib/routing";
import { workFile, workLimit, type KeptWork, type WorkKind } from "./work";

/**
 * Carrying kept work into a workspace. The tool opens the workspace in a new tab, at the place the
 * work belongs, and hands the record over only when that tab asks for it, so the record never
 * rides in an address. The workspace takes it only from bomcad.com, from itself, or from a tool on
 * the same computer, and holds it for the tab so that signing in doesn't lose it.
 */

const requestType = "bomcad-work-request";
const responseType = "bomcad-work";
const finishType = "bomcad-work-finished";
const handoffParam = "handoff";
const originParam = "handoff-origin";
const tenantParam = "handoff-tenant";
const publicOrigin = "https://bomcad.com";
const isLoopback = (url: URL) => ["localhost", "127.0.0.1", "[::1]"].includes(url.hostname);

/** The place in a workspace where a kind of work lives. */
export function arenaOf(kind: Pick<WorkKind<unknown>, "arena">) {
  const start = starts.find(entry => entry.id === kind.arena)!;
  return { start: start.id, studio: start.studio, label: start.label, page: start.page, route: start.workspaceRoute ?? start.route };
}

/** An invitation to continue one piece of work in a hosted workspace, read from the tool's address. */
export interface Invitation {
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

/** Reads and removes the workspace an invitation link names, leaving the number of the work it reopens. */
export function readInvitation(): Invitation | undefined {
  const params = new URLSearchParams(window.location.hash.slice(1));
  const address = params.get("workspace");
  const recordId = params.get("open");
  if (!address) return;
  params.delete("workspace");
  window.history.replaceState(window.history.state, "", window.location.pathname + window.location.search + "#" + params);
  if (!recordId || !/^[A-Z]{2,5}-\d{8}-[0-9A-F]{8}$/.test(recordId)) return;
  try {
    const invitation = workspaceUrl(address);
    const access = new URLSearchParams(invitation.hash.slice(1)).get("access");
    if (invitation.pathname === "/" && access && /^[A-Za-z0-9_-]+$/.test(access)) {
      return { recordId, address: invitation.href, host: invitation.host };
    }
  } catch {
    // The work is still there on its own.
  }
}

/** The email that asks Derek for a hosted workspace, naming the work so the invitation can reopen it. */
export function hostingRequest(kind: WorkKind<unknown>, work: KeptWork<unknown>) {
  const subject = "Hosted Bomcad · " + arenaOf(kind).label + " · " + work.id;
  const body = `Hi Derek, I'd like a hosted workspace to continue my ${kind.noun}.`;
  return "mailto:derekbreden+bomcad@gmail.com?subject=" + encodeURIComponent(subject) + "&body=" + encodeURIComponent(body);
}

/**
 * Opens the workspace at the place the work belongs and hands it the record, with any files it
 * refers to, when the workspace asks. The tool keeps answering for twenty minutes, long enough to
 * sign in.
 */
export function openInWorkspace(
  address: string, kind: WorkKind<unknown>, work: KeptWork<unknown>, files: () => Promise<File[]> = async () => [],
) {
  const url = workspaceUrl(address);
  const record = workFile(work);
  const nonce = crypto.randomUUID();
  const tenant = resolveRouteTarget(url.hash).tenant ||
    url.searchParams.get("tenant")?.trim() ||
    resolveRouteTarget(url.searchParams.get("route")).tenant ||
    resolveRouteTarget(url.pathname).tenant;
  const arena = arenaOf(kind);
  url.search = "";
  url.searchParams.set("route", arena.route);
  url.searchParams.set("studio", arena.studio.toLowerCase());
  url.searchParams.set("start", arena.start);
  url.searchParams.set(handoffParam, nonce);
  url.searchParams.set(originParam, window.location.origin);
  if (tenant) {
    url.searchParams.set("tenant", tenant);
    url.searchParams.set(tenantParam, tenant);
  }
  const access = new URLSearchParams(url.hash.slice(1)).get("access");
  url.hash = access ? new URLSearchParams({ access }).toString() : "";
  const origin = url.origin;
  const workspace = window.open(url.href, "_blank");
  if (!workspace) throw new Error("Allow the workspace tab to open, then try again.");

  const cleanup = () => {
    window.removeEventListener("message", request);
    window.clearTimeout(timeout);
  };
  const request = (event: MessageEvent) => {
    if (event.source !== workspace || event.origin !== origin || event.data?.nonce !== nonce) return;
    if (event.data.type === finishType) cleanup();
    if (event.data.type !== requestType) return;
    void files().catch(() => []).then(attached => workspace.postMessage({ type: responseType, nonce, work: record, files: attached }, origin));
  };
  const timeout = window.setTimeout(cleanup, 20 * 60 * 1000);
  window.addEventListener("message", request);
}

/** The company the work was sent to, while a workspace tab is receiving it. */
export function arrivingTenant(search = window.location.search) {
  const params = new URLSearchParams(search);
  return params.has(handoffParam) ? params.get(tenantParam) : null;
}

function storageKey(nonce: string, tenant: string | null) {
  return "bomcad.arriving-work." + nonce + "." + (tenant ?? "");
}

function pendingHandoff() {
  const address = new URL(window.location.href);
  const nonce = address.searchParams.get(handoffParam);
  const origin = address.searchParams.get(originParam);
  if (!nonce || !origin || !/^[0-9a-f-]{36}$/.test(nonce)) return;
  let trusted = false;
  try {
    const source = new URL(origin);
    trusted = source.origin === origin && (
      origin === publicOrigin || origin === address.origin || (isLoopback(address) && isLoopback(source))
    );
  } catch {
    // The file chooser is there when the link's source is missing.
  }
  const opener = window.opener as Window | null;
  const tool = trusted && opener && !opener.closed ? opener : null;
  return { address, nonce, origin, tenant: address.searchParams.get(tenantParam), tool };
}

/** Ends a handoff: clears it from the address and the tab, and tells the tool it arrived. */
export function finishArrivingWork() {
  const handoff = pendingHandoff();
  if (!handoff) return;
  const { address, nonce, origin, tool } = handoff;
  address.searchParams.delete(handoffParam);
  address.searchParams.delete(originParam);
  address.searchParams.delete(tenantParam);
  window.history.replaceState(window.history.state, "", address);
  try { sessionStorage.removeItem(storageKey(nonce, handoff.tenant)); } catch {}
  tool?.postMessage({ type: finishType, nonce }, origin);
}

export interface Arrival {
  /** The record as the tool keeps it. */
  work: string;
  /** Files the record refers to, such as the model a fit check measured. */
  files: File[];
}

/**
 * Asks the tool that opened this workspace for its work, once the person is signed in to the
 * company it was sent to. Calls `received` with what arrives, or `unavailable` when the person
 * should choose the file instead. Returns a function that stops waiting.
 */
export function requestArrivingWork(
  activeTenant: string,
  received: (arrival: Arrival) => void,
  unavailable: (message: string) => void,
) {
  const handoff = pendingHandoff();
  if (!activeTenant || !handoff) return;
  const { address, nonce, origin, tool } = handoff;
  const tenant = handoff.tenant ?? activeTenant;
  if (tenant !== activeTenant) {
    finishArrivingWork();
    unavailable("Switch to the company in your link, then choose the file.");
    return;
  }
  if (!handoff.tenant) {
    address.searchParams.set(tenantParam, tenant);
    window.history.replaceState(window.history.state, "", address);
  }
  const chooseFile = () => unavailable("Choose the PDF or file you saved from the tool.");
  const key = storageKey(nonce, tenant);
  let held: string | null = null;
  try { held = sessionStorage.getItem(key); } catch {}
  if (!tool) {
    if (held) received({ work: held, files: [] });
    else chooseFile();
    return;
  }

  const cleanup = () => {
    window.removeEventListener("message", receive);
    window.clearTimeout(timeout);
  };
  const receive = (event: MessageEvent) => {
    const data = event.data as { type?: unknown; nonce?: unknown; work?: unknown; files?: unknown } | null;
    if (event.source !== tool || event.origin !== origin || data?.type !== responseType || data.nonce !== nonce ||
        typeof data.work !== "string" || data.work.length > workLimit) return;
    cleanup();
    try { sessionStorage.setItem(key, data.work); } catch {}
    const files = Array.isArray(data.files) ? data.files.filter((file): file is File => file instanceof File) : [];
    received({ work: data.work, files });
  };
  const timeout = window.setTimeout(() => {
    cleanup();
    if (held) received({ work: held, files: [] });
    else chooseFile();
  }, 5000);
  window.addEventListener("message", receive);
  tool.postMessage({ type: requestType, nonce }, origin);
  return cleanup;
}
