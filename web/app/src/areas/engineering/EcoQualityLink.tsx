import { useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { Link2, Plus } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useAppState } from "../../state/AppStateContext";
import type { EcoRecordDto, QualityCapaDto, QualityNcrDto } from "../../types/domain";
import { NewCapaDrawer } from "../operations/NewCapaDrawer";
import { NewNcrDrawer } from "../operations/NewNcrDrawer";
import { refreshQualityLinks, reportsFor, useQualityReports } from "../operations/qualityRecords";

function choicesFor(eco: EcoRecordDto, kind: "capa" | "ncr", ncrs: QualityNcrDto[], capas: QualityCapaDto[]) {
  const source = ncrs.find((report) => report.ncr_id === eco.source_ncr_id);
  const reports = ncrs.filter((report) =>
    report.part_id === eco.part_id && (!report.linked_eco_id || report.linked_eco_id === eco.eco_id),
  );
  const open = (record: QualityNcrDto | QualityCapaDto) =>
    record.status !== "closed" && (!record.linked_eco_id || record.linked_eco_id === eco.eco_id);
  if (kind === "ncr") {
    const linked = reportsFor(capas.find((action) => action.capa_id === eco.source_capa_id));
    const options = reports.filter((r) => open(r) && (!linked.length || linked.includes(r.ncr_id)))
      .map((r) => ({ id: r.ncr_id, text: r.description }));
    return { options, reports, canCreate: !linked.length, context: eco.part_id };
  }
  const matching = capas.filter((action) => {
    const ids = reportsFor(action);
    if (eco.source_ncr_id) return ids.includes(eco.source_ncr_id);
    return !ids.length || reports.some((r) => ids.includes(r.ncr_id));
  });
  const options = matching.filter(open).map((c) => ({ id: c.capa_id, text: c.root_cause }));
  return {
    options,
    reports,
    context: source?.description || eco.part_id,
    canCreate: !eco.source_ncr_id || Boolean(source && !source.capa_id && !matching.length),
  };
}

export function EcoQualityLink({ eco, kind, onStart }: {
  eco: EcoRecordDto;
  kind: "capa" | "ncr";
  onStart: () => void;
}) {
  const { activeTenant, activeTenantObj, pushToast } = useAppState();
  const company = activeTenantObj?.companies?.[0] ?? "US01";
  const client = useQueryClient();
  const { ncrsQuery, capasQuery } = useQualityReports();
  const [create, setCreate] = useState(false);
  const [selected, setSelected] = useState("");
  const [busy, setBusy] = useState(false);
  const [error, setError] = useState("");
  const label = kind.toUpperCase();
  const { options, context, canCreate, reports } = choicesFor(
    eco, kind, ncrsQuery.data?.ncrs ?? [], capasQuery.data?.capas ?? [],
  );
  const choice = options.length === 1 ? options[0] : options.find((option) => option.id === selected);

  const link = async (id: string) => {
    onStart();
    setError("");
    setBusy(true);
    try {
      await bomcadApi.linkEcoQualityRecord(activeTenant, eco.eco_id, {
        company, ...(kind === "capa" ? { capa_id: id } : { ncr_id: id }),
      });
      await refreshQualityLinks(client, activeTenant);
      pushToast({ tone: "ok", title: `Linked ${id} to ${eco.eco_id}` });
    } catch (err) {
      setError(formatApiError(err).message);
    } finally {
      setBusy(false);
    }
  };

  if (ncrsQuery.isError || capasQuery.isError) {
    return <>
      <span role="alert">Couldn’t load the quality records.</span>
      <button className="btn" onClick={() => { void ncrsQuery.refetch(); void capasQuery.refetch(); }}>Retry</button>
    </>;
  }
  if (ncrsQuery.isPending || capasQuery.isPending) return <span>Checking for a matching {label}…</span>;

  return (
    <>
      <div className="eco-requirement-text">
        <span>{kind === "capa" ? "Corrective and preventive action" : "Non-conformance report"}</span>
        {options.length > 1 ? (
          <select
            aria-label={`${label} for ${eco.eco_id}`} className="select" value={choice?.id ?? ""}
            onChange={(event) => { setSelected(event.target.value); setError(""); }}
          >
            <option value="">Choose a {label}</option>
            {options.map((option) => <option key={option.id} value={option.id}>{option.id} · {option.text}</option>)}
          </select>
        ) : (
          <span className="cell-muted">{choice ? `${choice.id} · ${choice.text}` : context}</span>
        )}
        {!options.length && !canCreate && <span role="alert">No open {label} is available for this report.</span>}
        {error && <span role="alert">{error}</span>}
      </div>
      <div className="blocker-banner-actions">
        {options.length > 0 && (
          <button className="btn" type="button" disabled={busy || !choice} onClick={() => choice && void link(choice.id)}>
            <Link2 size={12} /> Link {label}
          </button>
        )}
        {canCreate && (
          <button className="btn" type="button" disabled={busy} onClick={() => { onStart(); setCreate(true); }}>
            <Plus size={12} /> New {label}
          </button>
        )}
      </div>
      {create && (kind === "capa" ? (
        <NewCapaDrawer eco={eco} ncrId={eco.source_ncr_id ?? ""} reports={reports} onClose={() => setCreate(false)} />
      ) : (
        <NewNcrDrawer eco={eco} onCreated={(report) => {
          setCreate(false);
          setSelected(report.ncr_id);
          void link(report.ncr_id);
        }} onClose={() => setCreate(false)} />
      ))}
    </>
  );
}
