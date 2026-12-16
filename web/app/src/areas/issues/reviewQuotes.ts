import { useQuery, useQueryClient } from "@tanstack/react-query";
import { useState } from "react";
import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity } from "./engineeringReview";
import { reviewSourceKey, useSalesAccess } from "./StudyReview";

interface QuoteSource {
  study: QuoteStudy;
  quoteId?: string;
}

function match(target: QuoteStudy, key: string, candidate?: QuoteStudy) {
  return candidate && (!candidate.ticketId || candidate.ticketId === key) &&
    Array.isArray(candidate.components) && changeIdentity(candidate) === changeIdentity(target);
}

function linkedQuotes(rows: Record<string, unknown>[], study: QuoteStudy, key: string) {
  const matches = new Map<string, QuoteStudy>();
  for (const row of rows) {
    if (typeof row.id !== "string" || !Array.isArray(row.lines) || row.company && row.company !== study.company) continue;
    for (const line of row.lines) {
      const candidate = line?.configuration_json?.study as QuoteStudy | undefined;
      if (candidate && match(study, key, candidate)) matches.set(row.id, candidate);
    }
  }
  return matches;
}

export function useReviewQuotes(key: string, study: QuoteStudy) {
  const client = useQueryClient();
  const { activeTenant, activeCompany, liveAuthenticated } = useAppState();
  const user = useSalesAccess();
  const [selection, select] = useState("");
  const allowed = user && activeTenant === study.tenant && activeCompany === study.company && (inBrowserSample || liveAuthenticated);
  const result = useQuery({
    queryKey: ["sales-quotes", activeTenant, activeCompany],
    queryFn: () => bomcadApi.listSalesQuotes(activeTenant, { company: activeCompany }),
    enabled: !!allowed && !inBrowserSample, retry: false,
    select: data => allowed ? linkedQuotes(data.quotes, study, key) : undefined,
  });
  const local = allowed ? client.getQueryData<QuoteSource>(reviewSourceKey(activeTenant, key, user)) : undefined;
  const source = local && match(study, key, local.study) ? local : undefined;
  const quotes = allowed && !result.isError && !result.isFetching ? result.data : undefined;
  const ids = [...quotes?.keys() ?? []];
  const id = quotes?.has(selection) ? selection : source?.quoteId && quotes?.has(source.quoteId) ? source.quoteId : ids[0];
  const current = source && !source.quoteId ? source.study : quotes?.get(id);
  return { id, ids, select, restored: current ?? study };
}
