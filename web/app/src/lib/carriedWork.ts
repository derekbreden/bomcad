import type { KeptWork, WorkKind } from "../kept/work";
import { stockAddress } from "./yourStock";

/**
 * Links to work kept in the browser sample open here: the record a link carries is kept on this
 * device, unless it holds a newer copy, and the address moves to where that work lives.
 */

let unread = false;

/** True when this visit started from a link that carried no work this sample keeps. */
export const carriedWorkUnread = () => unread;

/** The record the address carries, kept on the device when it can be, with the address moved to its place. */
export async function openCarriedWork(): Promise<KeptWork<unknown> | undefined> {
  const [{ readWorkLink }, { keepOpened }, { stockCounts }, quotes] = await Promise.all([
    import("../kept/link"), import("../kept/store"), import("../areas/operations/stockCounts"),
    import("../areas/operations/machiningQuotes"),
  ]);
  const kinds: WorkKind<unknown>[] = [stockCounts, quotes.machiningQuotes];
  const incoming = await readWorkLink(location.href, kinds);
  const address = new URL(location.href);
  address.hash = "";
  if (!incoming) {
    unread = true;
    history.replaceState(history.state, "", address);
    return;
  }
  const { work } = await keepOpened(incoming, kinds);
  const place = work.kind === stockCounts.name ? stockAddress(work.id)
    : quotes.machiningQuoteAddress((work as KeptWork<{ quote: { id: string } }>).draft.quote.id);
  history.replaceState(history.state, "", new URL(place, address));
  return work;
}
