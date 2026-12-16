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
