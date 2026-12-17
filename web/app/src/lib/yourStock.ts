import type { QueryClient } from "@tanstack/react-query";
import type { StockCount } from "../areas/operations/stockCounts";
import type { KeptWork } from "../kept/work";
import { initialSample, personalStockCompany, personalStockRequested } from "./browserSample";
import { queueNavHints } from "./navHints";
import { resolveRouteTarget } from "./routing";

/**
 * The person's own stock in the browser sample: opened from the device, a count sheet or a link,
 * and kept on the device after every change. One tab edits it at a time.
 */

type Status = "off" | "ready" | "busy" | "unavailable" | "unreadable" | "unkept" | "elsewhere";

const listeners = new Set<() => void>();
let status: Status = "off";
let opened: StockCount | undefined;
let keeper: (() => Promise<boolean>) | undefined;

export function subscribeYourStock(listener: () => void) {
  listeners.add(listener);
  return () => { listeners.delete(listener); };
}

function show(next: Status, work = opened) {
  status = next;
  opened = work;
  listeners.forEach(notify => notify());
}

export const yourStockStatus = () => status;

/** The stock count open in this tab, as last kept. */
export const yourStock = () => opened;

export function yourStockNotice() {
  switch (status) {
    case "busy":
      return "Your stock is open in another tab. Changes here won’t be kept. Close the other tab and reopen your stock to edit it.";
    case "unavailable":
      return "This browser can’t keep your stock. Download the count sheet before you leave to keep your counts.";
    case "unreadable":
      return "Your stock couldn’t be opened in this browser. Open its count sheet to bring it back.";
    case "unkept":
      return "This browser couldn’t keep your last change. Download the count sheet to keep your counts.";
    case "elsewhere":
      return "That stock count isn’t on this device yet. Open its count sheet or link here to bring it in.";
    default:
      return "";
  }
}

/** Keeps the stock as it stands now. False when this tab can’t keep it. */
export function keepYourStock() {
  return keeper?.() ?? Promise.resolve(false);
}

interface Place { part?: string; order?: string }

/** The address of a stock count in the browser sample, at the shelf, one of its items or one of its holds. */
export function stockAddress(id: string, at: Place = {}) {
  const query = new URLSearchParams({ stock: id, ...(at.part && { part: at.part }) });
  return "?" + query + "#operations/" + (at.order ? "sales/" + encodeURIComponent(at.order) : "inventory");
}

/**
 * Where a code on a shelf tag or a pickup tag opens this stock again, at its item or its hold, on
 * any device that keeps it. Undefined while this tab doesn't keep the stock.
 */
export function yourStockLink(at: Place) {
  if (!opened || (status !== "ready" && status !== "elsewhere")) return;
  return new URL(stockAddress(opened.id, at), location.href).href;
}

function remember(id?: string) {
  const address = new URL(window.location.href);
  if (id) address.searchParams.set("stock", id);
  address.searchParams.delete("part");
  if (address.href !== window.location.href) window.history.replaceState(window.history.state, "", address);
}

function claim() {
  return new Promise<(() => void) | null>((claimed, failed) => {
    void navigator.locks.request("bomcad-your-stock", { ifAvailable: true, mode: "exclusive" }, lock => {
      if (!lock) {
        claimed(null);
        return;
      }
      return new Promise<void>(release => claimed(release));
    }).catch(failed);
  });
}

/**
 * Opens the stock the address names, else the latest kept on this device, else an empty one. A
 * stock count a link carried opens even when this device couldn't keep it.
 */
export async function openYourStock(client: QueryClient, carried?: KeptWork<unknown>) {
  const params = new URLSearchParams(location.search);
  if (!personalStockRequested(params) || initialSample(params).slug !== personalStockCompany.slug) return;
  const page = resolveRouteTarget(location.hash).destination;
  if (page && page !== "ops.inventory" && page !== "ops.sales") return;

  const modules = await Promise.all([
    import("../areas/operations/stockCounts"), import("../kept/store"), import("../kept/work"),
  ]).catch(() => undefined);
  if (!modules) {
    show("unavailable");
    return;
  }
  const [stock, { keepWork, keptWork, keptWorkOf }, { readWork, sameFields }] = modules;
  const named = params.get("stock") || undefined;
  const brought = carried && readWork(carried, [stock.stockCounts]);
  const found = named ? await keptWork(named, [stock.stockCounts]) : undefined;
  const elsewhere = !!named && !found && brought?.id !== named;
  let kept = found ?? (named && !elsewhere ? undefined : (await keptWorkOf(stock.stockCounts))[0]);
  let work = kept ?? (brought?.id === named ? brought : undefined) ?? stock.newStockCount();
  try {
    stock.restoreStock(client, work.draft);
  } catch {
    kept = undefined;
    work = stock.newStockCount();
    show("unreadable", work);
    return;
  }
  const part = params.get("part");
  if (part) queueNavHints({ [`bomcad.inventory.item.${personalStockCompany.slug}.${personalStockCompany.code}`]: part });
  remember(kept?.id);

  if (typeof indexedDB === "undefined") {
    show("unavailable", work);
    return;
  }
  let release: (() => void) | null = () => undefined;
  try {
    if (navigator.locks) release = await claim();
  } catch {
    release = () => undefined;
  }
  if (!release) {
    show("busy", work);
    return;
  }

  let active = true;
  let pending = false;
  let chain = Promise.resolve(true);
  const stop = () => {
    active = false;
    keeper = undefined;
    unsubscribe();
    release?.();
  };
  const keep = () => chain = chain.then(async fine => {
    if (!fine || !active) return false;
    const draft = stock.stockOf(client);
    if (sameFields(draft, work.draft)) return true;
    const next = { ...work, draft, updatedAt: new Date().toISOString() };
    if (!await keepWork(next, kept)) {
      stop();
      show("unkept");
      return false;
    }
    work = kept = next;
    remember(next.id);
    show(status, next);
    return true;
  });
  const unsubscribe = client.getQueryCache().subscribe(event => {
    if (event.type !== "updated" || event.action.type !== "success" || pending || !stock.isStockKey(event.query.queryKey)) return;
    pending = true;
    queueMicrotask(() => {
      pending = false;
      void keep();
    });
  });
  keeper = keep;
  show(elsewhere ? "elsewhere" : "ready", work);

  window.addEventListener("pagehide", event => {
    if (active) void (pending ? keep() : chain).finally(stop);
    if (event.persisted) window.addEventListener("pageshow", () => location.reload(), { once: true });
  }, { once: true });
}
