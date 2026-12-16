import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import { savedMachine } from "../engineering/machineTime";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity, priorProposal } from "./engineeringReview";
import { resolveIssueMemberName } from "./issueLabels";
import { reviewSourceKey, useSalesAccess } from "./StudyReview";
import { projectMembers, workBoard } from "./work";

interface QuoteSource {
  study: QuoteStudy;
  quoteId?: string;
}

function match(target: QuoteStudy, key: string, candidate?: QuoteStudy) {
  return candidate && (!candidate.ticketId || candidate.ticketId === key) &&
    Array.isArray(candidate.components) && changeIdentity(candidate) === changeIdentity(target);
}

function linkedQuotes(rows: Record<string, unknown>[], study: QuoteStudy, key: string) {
  const matches = new Map<string, { study: QuoteStudy; row: Record<string, unknown> }>();
  for (const row of rows) {
    if (typeof row.id !== "string" || !Array.isArray(row.lines) || row.company && row.company !== study.company) continue;
    for (const line of row.lines) {
      const candidate = line?.configuration_json?.study as QuoteStudy | undefined;
      if (candidate && match(study, key, candidate)) {
        const additionalBatchCost = line.configuration_json.additional_batch_cost;
        matches.set(row.id, { study: { ...candidate, additionalBatchCost, machineTime: savedMachine(line.configuration_json) }, row });
      }
    }
  }
  return matches;
}

export function useReviewQuotes(key: string, study: QuoteStudy) {
  const client = useQueryClient();
  const { activeTenant, activeCompany, liveAuthenticated, authUser } = useAppState();
  const user = useSalesAccess();
  const [selection, select] = useState("");
  const scoped = activeTenant === study.tenant && activeCompany === study.company && (inBrowserSample || liveAuthenticated);
  const allowed = user && scoped;
  const parent = study.evidence?.revisionOf;
  const previous = useQuery({
    queryKey: ["issues-detail", activeTenant, parent], queryFn: () => workBoard.getIssue(activeTenant, parent!),
    enabled: scoped && !!parent, retry: false,
  });
  const prior = previous.data && scoped ? priorProposal(previous.data.issue, study) : undefined;
  const result = useQuery({
    queryKey: ["sales-quotes", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company: activeCompany }),
    enabled: !!allowed && !inBrowserSample, retry: false,
    select: data => {
      if (!allowed) return;
      const exact = linkedQuotes(data.quotes, study, key);
      return exact.size || !prior ? exact : linkedQuotes(data.quotes, prior.study, prior.key);
    },
  });
  const local = allowed ? client.getQueryData<QuoteSource>(reviewSourceKey(activeTenant, key, user)) : undefined;
  const source = local && match(study, key, local.study) ? local : undefined;
  const quotes = allowed && !result.isError && !result.isFetching ? result.data : undefined;
  const ids = [...quotes?.keys() ?? []];
  const id = quotes?.has(selection) ? selection : source?.quoteId && quotes?.has(source.quoteId) ? source.quoteId : ids[0];
  const selected = quotes?.get(id);
  const senderId = typeof selected?.row.sent_by === "string" ? selected.row.sent_by : undefined;
  const mine = selected?.row.sent_by_me || inBrowserSample;
  const names = useQuery({
    queryKey: ["tenant-members", activeTenant], queryFn: () => projectMembers(activeTenant),
    enabled: !!allowed && !!senderId && !mine, retry: false,
  });
  const sender = !allowed ? undefined : mine ? authUser?.display_name || "You" :
    resolveIssueMemberName(senderId, new Map(names.data?.members.map(m => [m.user_id, m.display_name || m.email])), "Sales team");
  const current = source && !source.quoteId ? source.study : selected?.study;
  return { id, ids, select, sender, prior, restored: match(study, key, current) ? current! : study };
}
