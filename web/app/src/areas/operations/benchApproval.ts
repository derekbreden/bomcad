import type { IssueRecord } from "../../api/issuesClient";
import { bomcadApi } from "../../api/client";
import { inBrowserSample } from "../../lib/browserSample";
import sunpulse from "../../data/sunpulse.json";
import type { SalesOrderRecord } from "../../types/domain";
import type { QuoteStudy } from "../engineering/quoteStudy";
import type { LayoutRecord } from "../engineering/layoutRecord";
import { approvedChange, reviewEntries, reviewMatches } from "../issues/engineeringReview";
import { loadModel } from "../engineering/ModelSpacing";

export interface BenchOrder {
  order: SalesOrderRecord;
  study: QuoteStudy;
  jobId?: string;
}

export function approvedLayout(tenant: string, company: string, { order, study }: BenchOrder, issue?: IssueRecord) {
  const { layout, plate } = study.evidence ?? {};
  const line = order.lines[0];
  if (!issue || (!layout && !plate) || !line || !tenant || !company || tenant !== study.tenant ||
      company !== order.company || company !== study.company || study.plant && study.plant !== order.plant_id ||
      order.status === "cancelled" || order.status === "draft" || Number(line.qty_ordered) !== study.quantity || line.item_id === study.partId ||
      !line.configured_sku || line.item_id !== line.configured_sku ||
      issue.issue_type !== "change_request" || !approvedChange(issue, study) || !reviewMatches(issue, study) ||
      study.ticketId && issue.key !== study.ticketId) return;
  const signed = reviewEntries(issue).at(-1);
  if (!signed?.by || !signed.actorId || !signed.at) return;
  const signature = { key: issue.key, by: signed.by, at: signed.at };
  if (plate) return { ...signature, kind: "plate" as const, plate };
  if (layout) return { ...signature, kind: "layout" as const, layout };
}

export type DrawingApproval = NonNullable<ReturnType<typeof approvedLayout>>;
export type Approval = Extract<DrawingApproval, { kind: "layout" }>;

export async function reproduceLayout(study: QuoteStudy, saved: LayoutRecord, signal: AbortSignal) {
  const files = inBrowserSample ? sunpulse.files.files : (await bomcadApi.listTenantFiles(study.tenant)).files;
  const file = files.find(f => f.file_id === saved.fileId && f.company === study.company);
  if (!file || (file.linked_entity_kind === "item" && file.linked_entity_id !== study.partId)) {
    throw Error("The reviewed assembly file is unavailable in this company.");
  }
  const original = await loadModel(study.tenant, file.file_id);
  signal.throwIfAborted();
  const worker = new Worker(new URL("../engineering/clearance.worker.ts", import.meta.url), { type: "module" });
  try {
    const preview = await new Promise<ArrayBuffer>((resolve, reject) => {
      signal.addEventListener("abort", () => reject(signal.reason), { once: true });
      worker.onerror = () => reject(Error("Couldn’t start the clearance engine."));
      worker.onmessage = ({ data }) => {
        if (data.reading?.preview) resolve(data.reading.preview);
        else reject(Error(data.error || "Couldn’t reproduce the approved measurement."));
      };
      worker.postMessage({ id: 1, scene: original, pair: saved.pair, fileId: file.file_id, saved });
    });
    return { preview, original };
  } finally {
    worker.terminate();
  }
}
