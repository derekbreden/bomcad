import { useLayoutEffect, useRef } from "react";
import { inBrowserSample } from "./browserSample";
import { resolveRouteTarget } from "./routing";

export const PAGE_ADDRESS = "bomcad:page-address";

/** A selection replaces the current page's address. Back still returns to the preceding page. */
export function usePageAddress(tenant: string, hash: string | undefined) {
  const mounted = useRef<string | undefined>(undefined);
  useLayoutEffect(() => {
    if (!tenant || !hash) return;
    let active = true;
    const first = mounted.current !== tenant;
    const write = () => {
      if (!active) return;
      const current = new URL(window.location.href);
      const page = resolveRouteTarget(hash);
      const link = resolveRouteTarget(current.hash);
      if (!page.destination || page.tenant || link.destination !== page.destination) return;
      if (!inBrowserSample && current.searchParams.get("tenant") !== tenant) return;
      mounted.current = tenant;
      if (first && link.recordId && !page.recordId) return;
      if (current.hash !== hash) {
        window.history.replaceState(window.history.state, "", hash);
        if (inBrowserSample) window.dispatchEvent(new Event("bomcad:sample-address"));
      }
      if (!inBrowserSample) window.dispatchEvent(new CustomEvent(PAGE_ADDRESS, { detail: { tenant, hash } }));
    };
    // Wait for the parent to install the page on mount. Later selections and closes must survive an immediate reload.
    if (first) queueMicrotask(write);
    else write();
    return () => { active = false; };
  }, [hash, tenant]);
}
