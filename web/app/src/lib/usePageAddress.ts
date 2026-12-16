import { useEffect } from "react";
import { inBrowserSample } from "./browserSample";
import { resolveRouteTarget } from "./routing";

export const PAGE_ADDRESS = "bomcad:page-address";

/** A selection replaces the current page's address. Back still returns to the preceding page. */
export function usePageAddress(tenant: string, hash: string | undefined) {
  useEffect(() => {
    if (!tenant || !hash) return;
    let active = true;
    queueMicrotask(() => {
      if (!active) return;
      const current = new URL(window.location.href);
      const page = resolveRouteTarget(hash);
      if (!page.destination || page.tenant || resolveRouteTarget(current.hash).destination !== page.destination) return;
      if (!inBrowserSample && current.searchParams.get("tenant") !== tenant) return;
      if (current.hash !== hash) {
        window.history.replaceState(window.history.state, "", hash);
        if (inBrowserSample) window.dispatchEvent(new Event("bomcad:sample-address"));
      }
      if (!inBrowserSample) window.dispatchEvent(new CustomEvent(PAGE_ADDRESS, { detail: { tenant, hash } }));
    });
    return () => { active = false; };
  }, [hash, tenant]);
}
