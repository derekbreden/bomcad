import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../../api/client";
import { RecordLink } from "../../components/RecordLink";
import { actorName } from "../../lib/actors";
import { formatLocalTimestamp } from "../../lib/format";
import { useAppState } from "../../state/AppStateContext";
import type { CadFitRunDto, TenantFileMeta } from "../../types/domain";
import { fitRecord } from "./fitRecords";

export function FitRunTable({ runs, files }: { runs: CadFitRunDto[]; files: TenantFileMeta[] }) {
  const { activeTenant, liveAuthenticated, inspect } = useAppState();
  const members = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: liveAuthenticated && runs.length > 0,
    retry: false,
  });
  return (
    <div className="table-wrap">
      <table className="data-table stack-on-phone fit-table">
        <thead><tr>
          <th>Model</th><th>Part</th><th>Result</th><th>Measurement</th><th>Checked</th>
        </tr></thead>
        <tbody>
          {runs.map(run => {
            const model = files.find(file => file.file_id === run.file_id)?.filename || "Unavailable model";
            const by = actorName(run.actor_id, (id) => {
              const reader = members.data?.members.find(person => person.user_id === id || person.email === id);
              return reader?.display_name || reader?.email || (id === "local-owner" ? "Owner" : undefined);
            }) ?? "—";
            const when = formatLocalTimestamp(run.created_at, true);
            const result = fitRecord(run);
            const show = () => inspect({
              id: run.run_id, kind: "Fit check", area: "engineering",
              title: `${run.part_id || model} · ${result.label}`,
              status: { label: result.label, tone: result.tone },
              deepLink: `bomcad://${activeTenant}/engineering/fit/runs/${run.run_id}`,
              sections: [
                {
                  title: result.rules ? "Saved rules" : "Assembly scan",
                  items: [
                    { label: "Part", value: run.part_id || "File only" },
                    { label: "Model", value: model },
                    { label: "By", value: by },
                    { label: "When", value: when },
                    ...(result.target ? [{ label: "Required gap", value: result.target }] : []),
                  ],
                },
                ...result.details.map(detail => ({
                  title: detail.name,
                  items: [
                    { label: detail.result, value: detail.measure },
                    ...(detail.target && detail.target !== result.target ? [{ label: "Required gap", value: detail.target }] : []),
                  ],
                })),
              ],
            });
            return (
              <tr key={run.run_id} onClick={show}>
                <td data-label="Model" className="lead-on-phone">
                  <button className="btn-link" type="button" onClick={event => { event.stopPropagation(); show(); }}>{model}</button>
                </td>
                <td data-label="Part" onClick={e => e.stopPropagation()}>
                  {run.part_id ? <RecordLink kind="part" id={run.part_id} /> : "File only"}
                </td>
                <td data-label="Result">
                  <span className={`status-signal ${result.cls}`}><span className="dot" />{result.label}</span>
                  <div className="cell-muted">{result.rules ? "Saved rules" : "Assembly scan"}</div>
                </td>
                <td data-label="Measurement" className="num">{result.measure || "—"}
                  {result.target && <div className="cell-muted">{result.target}</div>}
                </td>
                <td data-label="Checked">{when}<div className="cell-muted">{by}</div></td>
              </tr>
            );
          })}
        </tbody>
      </table>
    </div>
  );
}
