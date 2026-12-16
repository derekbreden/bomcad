import type { AuthMeResponse } from "../api/client";
import type { DestinationId, TenantSummary } from "../types/domain";
import { getProfileConfig } from "./profiles";
import { studioFor, studios } from "./studios";
import { resolveRouteTarget } from "./routing";

export function pageOwner(me: AuthMeResponse) {
  return me.user_id || me.user?.user_id || (me.is_local_owner ? "local-owner" : "");
}

function storageKey(owner: string, slug: string) {
  return "bomcad.open." + JSON.stringify([owner, slug]);
}

function detailPage(hash: string) {
  if (!hash.startsWith("#")) return;
  const query = new URLSearchParams(hash.split("?")[1]);
  const target = resolveRouteTarget(hash);
  const allowed = target.destination === "books.banking" ? ["account", "tab"] : ["project", "tab", "day", "crew"];
  if ([...query.keys()].some(key => !allowed.includes(key))) return;
  if (!target.tenant && target.navHints && target.destination && studioFor(target.destination)) {
    return target.destination;
  }
}

export function rememberPage(owner: string, slug: string, page: DestinationId, hash = "") {
  if (!owner || !slug || !studioFor(page)) return;
  try {
    localStorage.setItem(storageKey(owner, slug), detailPage(hash) === page ? hash : page);
  } catch {
    // A private browser may disable site storage.
  }
}

export function returnPage(tenant: TenantSummary, me: AuthMeResponse | string) {
  const owner = typeof me === "string" ? me : pageOwner(me);
  try {
    const last = owner && localStorage.getItem(storageKey(owner, tenant.slug));
    if (last && detailPage(last)) return last;
    const found = studios.flatMap(studio => [...studio.pages]).find(page => page === last);
    if (found) return found;
  } catch {
    // The company profile also works in a private browser.
  }
  return getProfileConfig(tenant.business_profile, {
    isLive: true, hasHanaSandbox: Boolean(tenant.has_hana_sandbox),
  }).defaultRoute;
}
