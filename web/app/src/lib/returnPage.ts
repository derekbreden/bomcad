import type { AuthMeResponse } from "../api/client";
import type { DestinationId, TenantSummary } from "../types/domain";
import { getProfileConfig } from "./profiles";
import { studioFor, studios } from "./studios";

export function pageOwner(me: AuthMeResponse) {
  return me.user_id || me.user?.user_id || (me.is_local_owner ? "local-owner" : "");
}

function storageKey(owner: string, slug: string) {
  return "bomcad.open." + JSON.stringify([owner, slug]);
}

export function rememberPage(owner: string, slug: string, page: DestinationId) {
  if (!owner || !slug || !studioFor(page)) return;
  try {
    localStorage.setItem(storageKey(owner, slug), page);
  } catch {
    // A private browser may disable site storage.
  }
}

export function returnPage(tenant: TenantSummary, me: AuthMeResponse) {
  const owner = pageOwner(me);
  try {
    const last = owner && localStorage.getItem(storageKey(owner, tenant.slug));
    const found = studios.flatMap(studio => [...studio.pages]).find(page => page === last);
    if (found) return found;
  } catch {
    // The company profile also works in a private browser.
  }
  return getProfileConfig(tenant.business_profile, {
    isLive: true, hasHanaSandbox: Boolean(tenant.has_hana_sandbox),
  }).defaultRoute;
}
