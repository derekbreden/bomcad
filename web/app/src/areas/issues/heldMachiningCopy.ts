import type { QueryClient } from "@tanstack/react-query";
import type { IssueDetail, IssueProject } from "../../api/issuesClient";
import { inBrowserSample, initialSample } from "../../lib/browserSample";
import { resolveRouteTarget } from "../../lib/routing";
import { sampleCompanies } from "../../lib/studios";
import type { QuoteLineRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import { changeIdentity, isReviewWorkflow, reviewEntries, reviewedStudy } from "./engineeringReview";
import { trialWork, workBoard } from "./work";

const key = (id: string) => "bomcad.held-machining-copy:" + id;
const quoteIdPattern = /^QT-\d+(?:-R\d+)?$/;
const { slug, code } = sampleCompanies.hardware_d2c;
const quotesKey = ["sales-quotes", slug, code] as const;

type Quote = Record<string, unknown> & {
  id: string;
  company: string;
  lines: QuoteLineRecord[];
};

interface SavedMachiningCopy {
  format: "bomcad-held-machining-copy";
  quote: Quote;
  detail: IssueDetail;
  project: IssueProject;
}

function checked(copy: SavedMachiningCopy): SavedMachiningCopy {
  const { quote, detail, project } = copy;
  const issue = detail?.issue;
  if (copy.format !== "bomcad-held-machining-copy" || !quoteIdPattern.test(quote?.id) ||
      quote.company !== code || quote.status !== "draft" || quote.converted_so_id ||
      !Array.isArray(quote.lines) || !issue || issue.company !== code || issue.status !== "returned" ||
      issue.project_key !== project?.key || project.company !== code || !isReviewWorkflow(project.workflow) ||
      !Array.isArray(detail.links) || detail.links.some(link => link.target.kind === "issue") ||
      !Array.isArray(detail.comments) || !Array.isArray(detail.activity) ||
      reviewEntries(issue).at(-1)?.action !== "Return for revision") {
    throw new Error("Choose a returned machining quote with its original review.");
  }
  const held = reviewedStudy(issue);
  const matching = held?.evidence?.plate && quote.lines.some(line => {
    const study = line.configuration_json?.study as QuoteStudy | undefined;
    return study?.tenant === slug && study.company === code && Number(line.qty) === held.quantity &&
      (!study.ticketId || study.ticketId === issue.key) && changeIdentity(held) === changeIdentity(study);
  });
  if (!matching) throw new Error("The quote and returned drawing do not match.");
  return copy;
}

function read(id: string) {
  const raw = localStorage.getItem(key(id));
  if (!raw) return;
  if (raw.length > 1_000_000) throw new Error("This saved copy is too large.");
  const copy = checked(JSON.parse(raw) as SavedMachiningCopy);
  if (copy.quote.id !== id) throw new Error("The saved copy belongs to a different quote.");
  return copy;
}

export function canKeepHeldMachiningCopy(tenant: string, detail: IssueDetail, quoteId?: string) {
  return inBrowserSample && tenant === slug && !!quoteId && detail.issue.status === "returned" &&
    !!reviewedStudy(detail.issue)?.evidence?.plate;
}

export async function keepHeldMachiningCopy(client: QueryClient, detail: IssueDetail, quoteId: string) {
  if (!canKeepHeldMachiningCopy(slug, detail, quoteId)) throw new Error("Choose a returned sample quote.");
  const quote = client.getQueryData<{ quotes: Quote[] }>(quotesKey)?.quotes.find(quote => quote.id === quoteId);
  const project = (await workBoard.listProjects(slug, true)).find(project => project.key === detail.issue.project_key);
  if (!quote || !project) throw new Error("Open the original quote and review before keeping a copy.");
  const existing = read(quoteId);
  const prior = existing?.detail.issue;
  if (prior && (prior.key !== detail.issue.key || prior.created_at !== detail.issue.created_at ||
      prior.version > detail.issue.version)) {
    throw new Error("Open the saved quote and review before replacing this copy.");
  }
  const copy = checked({ format: "bomcad-held-machining-copy", detail, quote, project });
  localStorage.setItem(key(quoteId), JSON.stringify(copy));
}

export async function openHeldMachiningCopy(client: QueryClient, id: string) {
  const route = resolveRouteTarget(location.hash);
  const params = new URLSearchParams(location.search);
  if (!inBrowserSample || !quoteIdPattern.test(id) || initialSample(params).slug !== slug ||
      route.destination !== "ops.quotes" || route.navHints?.["bomcad.sales.focusQuoteId"] !== id) return;
  try {
    const copy = read(id);
    if (!copy) return;
    const { restoreHeldMachiningReview } = await trialWork(slug);
    restoreHeldMachiningReview(copy.project, copy.detail);
    client.setQueryData<{ quotes: Quote[] }>(quotesKey, data => ({
      quotes: [copy.quote, ...data?.quotes.filter(quote => quote.id !== copy.quote.id) ?? []],
    }));
  } catch {
    // The working copy is local to this browser. The ordinary sample is still available.
  }
}
