import type { QueryClient } from "@tanstack/react-query";
import { initialSample } from "./browserSample";
import { resolveRouteTarget } from "./routing";
import { sampleCompanies } from "./studios";

type Status = "off" | "ready" | "busy" | "unavailable" | "unreadable" | "unsaved";

const storageKey = "bomcad.inventory.copy";
const tenant = sampleCompanies.enterprise_mfg.slug;
const listeners = new Set<() => void>();
const writers = new WeakMap<QueryClient, () => boolean>();
let status: Status = "off";

export function subscribeStockCopy(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

export function stockCopyStatus() {
  return status;
}

function showStatus(next: Status) {
  status = next;
  listeners.forEach(notify => notify());
}

export function stockCopyNotice() {
  switch (status) {
    case "busy":
      return "Your stock copy is open in another tab. Changes here are temporary. Close the other tab and reopen the copy to edit it.";
    case "unavailable":
      return "This browser couldn’t keep a stock copy. You can try the temporary sample.";
    case "unreadable":
      return "Your saved stock copy couldn’t be opened. You can try the temporary sample.";
    case "unsaved":
      return "This browser couldn’t save your changes. Changes here are temporary.";
    default:
      return "";
  }
}

export function wantsStockCopy(activeTenant: string) {
  return activeTenant === tenant && new URLSearchParams(location.search).has("stock-copy");
}

export function saveStockCopy(client: QueryClient) {
  return writers.get(client)?.() ?? false;
}

function claimStockCopy() {
  return new Promise<(() => void) | null>((claimed, failed) => {
    void navigator.locks.request(storageKey, { ifAvailable: true, mode: "exclusive" }, lock => {
      if (!lock) {
        claimed(null);
        return;
      }
      return new Promise<void>(release => claimed(release));
    }).catch(failed);
  });
}

export async function openStockCopy(client: QueryClient) {
  const params = new URLSearchParams(location.search);
  if (!params.has("stock-copy") || initialSample(params).slug !== tenant) return;
  const page = resolveRouteTarget(location.hash).destination;
  if (page && page !== "ops.inventory" && page !== "ops.sales") return;

  let release: (() => void) | null;
  let storage: Storage;
  let stored: string | null;
  try {
    if (!navigator.locks) {
      showStatus("unavailable");
      return;
    }
    release = await claimStockCopy();
    if (!release) {
      showStatus("busy");
      return;
    }
    try {
      storage = window.localStorage;
      stored = storage.getItem(storageKey);
    } catch (error) {
      release();
      throw error;
    }
  } catch {
    showStatus("unavailable");
    return;
  }

  const records = await import("../areas/operations/inventoryCopyRecords").catch(() => null);
  if (!records) {
    release();
    showStatus("unavailable");
    return;
  }
  let written: string;
  try {
    if (stored !== null) records.restoreStockCopyRecords(client, records.parseStockCopy(stored));
    written = JSON.stringify(records.readStockCopyRecords(client));
  } catch {
    release();
    showStatus("unreadable");
    return;
  }

  let active = true;
  let pending = false;
  const stop = () => {
    active = false;
    writers.delete(client);
    unsubscribe();
    release();
  };
  const save = () => {
    if (!active) return false;
    try {
      const next = JSON.stringify(records.readStockCopyRecords(client));
      if (next === written) return true;
      if (storage.getItem(storageKey) !== stored) {
        throw new Error("The saved copy changed");
      }
      records.parseStockCopy(next);
      storage.setItem(storageKey, next);
      stored = next;
      written = next;
      return true;
    } catch {
      stop();
      showStatus("unsaved");
      return false;
    }
  };
  const unsubscribe = client.getQueryCache().subscribe(event => {
    if (event.type !== "updated" || event.action.type !== "success" || pending ||
        !records.isStockCopyRecordKey(event.query.queryKey)) return;
    pending = true;
    queueMicrotask(() => { pending = false; save(); });
  });
  writers.set(client, save);
  showStatus("ready");

  window.addEventListener("pagehide", event => {
    if (active) {
      if (pending) save();
      if (active) stop();
    }
    if (event.persisted) window.addEventListener("pageshow", () => location.reload(), { once: true });
  }, { once: true });
}

