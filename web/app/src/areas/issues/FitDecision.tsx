import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import type { IssueRecord } from "../../api/issuesClient";
import { inBrowserSample } from "../../lib/browserSample";
import { useAppState } from "../../state/AppStateContext";
import { isCadModelFilename, isEngineeringVaultFile } from "../engineering/partFiles";
import { gapText, vector } from "../engineering/revisionAnalysis";
import type { Correction } from "../engineering/fitComparison";
import { RevisionCompare } from "../engineering/RevisionCompare";
import type { Vector } from "../engineering/geometryEngine";
import { fitSignatures, fitVerified, type FitBody, type FitReview, type FitSnapshot } from "./fitReview";
import { formatShortIssueDate } from "./issueLabels";
import "./fitDecision.css";

export function CheckCorrection({ tenant, task, onClose }: { tenant: string; task: Correction; onClose: () => void }) {
  const { theme, liveAuthenticated } = useAppState();
  const vault = useQuery({
    queryKey: ["tenant-files", tenant], queryFn: () => bomcadApi.listTenantFiles(tenant),
    enabled: liveAuthenticated && !inBrowserSample, retry: false,
  });
  const files = (vault.data?.files ?? []).filter(file => isEngineeringVaultFile(file) && isCadModelFilename(file.filename));
  return <RevisionCompare tenant={tenant} vault={files} correction={task} theme={theme} onClose={onClose} />;
}

function shift(before: FitBody, after: FitBody) {
  const center = ({ bounds: [low, high] }: FitBody, i: number) => (low[i] + high[i]) / 2;
  return vector([0, 1, 2].map(i => center(after, i) - center(before, i)) as Vector);
}

function Trace({ body }: { body: FitBody }) {
  const point = (p: Vector) => p.map(v => Number(v.toFixed(3))).join(", ");
  return <p>#{body.index} · {body.name}<br />({point(body.bounds[0])}) → ({point(body.bounds[1])}) mm</p>;
}

function Reading({ label, value, prior, failed }: { label: string; value: FitSnapshot; prior?: FitSnapshot; failed?: boolean }) {
  const part = prior && shift(prior.part, value.part);
  const other = prior && shift(prior.neighbor, value.neighbor);
  return <div className="fit-reading">
    <div className="work-row"><div><small>{label}</small><h3>{value.file}</h3></div>
      <strong className={failed ? "work-hold" : prior ? "work-state" : undefined}>{gapText(value)}</strong></div>
    {part && <p>{value.part.name} center · {part}</p>}
    {other && <p>{value.neighbor.name} center · {other}</p>}
    <details>
      <summary>Model fingerprint and bounds</summary>
      <small>Mesh SHA-256 · File units {value.unit}</small>
      <code>{value.digest}</code>
      <Trace body={value.part} /><Trace body={value.neighbor} />
    </details>
  </div>;
}

export function FitDecision({ issue, review, assignee }: { issue: IssueRecord; review: FitReview; assignee: string }) {
  const proof = fitVerified(issue);
  return <section className="fit-decision" aria-label="Fit review">
    <div className="work-row"><div><small>Minimum clearance</small><h2>{review.minimum_mm} mm</h2></div>
      <div><small>Assigned to</small><h3>{assignee}</h3></div></div>
    <p>{issue.description}</p>
    <Reading label="Earlier" value={review.earlier} />
    <Reading label="Below minimum" value={review.later} prior={review.earlier} failed />
    {fitSignatures(issue).map((entry, i) => <div key={i}>
      {entry.fit_verification && <Reading
        label={proof === entry.fit_verification ? "Verified correction" : "Previous check"}
        value={entry.fit_verification.candidate} prior={entry.fit_verification.baseline} />}
      <small>{entry.action} · {entry.by} · {formatShortIssueDate(entry.at)}</small>
      {entry.note && <p>{entry.note}</p>}
    </div>)}
  </section>;
}
