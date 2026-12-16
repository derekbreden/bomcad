import { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import type { IssuePage, IssueRecord } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { workBoard } from "./work";

export function useTicketSearch(tenant: string, query: string, limit: number) {
  const { authUser, liveAuthenticated } = useAppState();
  const { can_read_all } = useCapabilities();
  const text = (inBrowserSample || liveAuthenticated && can_read_all) ? query.trim() : "";
  const [term, setTerm] = useState("");
  useEffect(() => {
    if (!text) { setTerm(""); return; }
    const timer = window.setTimeout(() => setTerm(text), 140);
    return () => window.clearTimeout(timer);
  }, [text]);
  const ready = !!text && term === text;
  const tickets = useQuery({
    queryKey: ["issues", tenant, "search", authUser?.email, term, limit],
    queryFn: () => workBoard.listIssues(tenant, { text: term, limit }),
    enabled: ready, gcTime: 0, retry: false,
  });
  return {
    data: ready && !tickets.isError ? tickets.data : undefined,
    loading: !!text && (!ready || tickets.isFetching),
    failed: ready && tickets.isError,
    retry: tickets.refetch,
    term: ready ? term : "",
  };
}

const sources = { attachment: "File name", comment: "Comment", link: "Link" };

export function ticketMatch(issue: IssueRecord, page: IssuePage | undefined, query: string) {
  const source = page?.match_sources?.[issue.key];
  const text = query.trim().toLowerCase();
  if (source) return sources[source];
  if (!text || [issue.title, issue.key].some((v) => v.toLowerCase().includes(text))) return "";
  if (issue.description.toLowerCase().includes(text)) return "Description";
  if (issue.labels.some((v) => v.toLowerCase().includes(text))) return "Label";
  if (issue.components.some((v) => v.toLowerCase().includes(text))) return "Component";
  return "";
}
