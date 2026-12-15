import { useEffect } from "react";
import { inBrowserSample } from "../../lib/browserSample";

export function issueHash(project: string, ticket?: string | null) {
  const key = ticket?.split("-")[0] || project;
  return "#work/issues" + (ticket ? "/" + encodeURIComponent(ticket) : "") + "?project=" + encodeURIComponent(key);
}

export function issueLink(tenant: string, project: string, ticket: string) {
  const link = new URL(window.location.href);
  link.search = "";
  if (inBrowserSample) link.searchParams.set("studio", "tickets");
  else link.searchParams.set("tenant", tenant);
  link.hash = issueHash(project, ticket);
  return link.href;
}

export function useTicketAddress(tenant: string, hash: string | undefined) {
  useEffect(() => {
    if (!tenant || !hash) return;
    const timer = window.setTimeout(() => {
      const current = new URL(window.location.href);
      const path = hash.split(/[/?]/).slice(0, 2).join("/");
      if (!current.hash.startsWith(path) || current.hash === hash) return;
      if (!inBrowserSample && current.searchParams.get("tenant") !== tenant) return;
      window.history.replaceState(window.history.state, "", hash);
      if (inBrowserSample) window.dispatchEvent(new Event("bomcad:sample-address"));
    }, 0);
    return () => window.clearTimeout(timer);
  }, [hash, tenant]);
}
