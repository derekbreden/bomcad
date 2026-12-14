import { useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  FolderKanban,
  Lock,
  Plus,
  Sparkles,
  Trash2,
} from "lucide-react";
import { bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { RowActionMenu } from "../../components/RowActionMenu";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { formatMoney, todayIsoDate } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  CompanyRecord,
  EcoRecordDto,
  EtoBomLineInput,
  EtoProjectDto,
  EtoWbsInput,
  ItemRecord,
} from "../../types/domain";

function addDays(iso: string, days: number): string {
  const d = /^\d{4}-\d{2}-\d{2}$/.test(iso) ? new Date(`${iso}T00:00:00Z`) : new Date();
  d.setUTCDate(d.getUTCDate() + days);
  return d.toISOString().slice(0, 10);
}

export interface EcoEtoProjectsTabProps {
  liveItems: ItemRecord[];
  ecos?: EcoRecordDto[];
  onOpenEco?: (ecoId: string) => void;
}

export function EcoEtoProjectsTab({ liveItems, ecos, onOpenEco }: EcoEtoProjectsTabProps) {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const { activeTenant, activeTenantObj, liveAuthenticated, inspect, navigate, pushToast, reportApiError } =
    useAppState();
  const canEditEng = caps.can_edit_engineering_master;
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";

  const projectsQuery = useQuery({
    queryKey: ["eto-projects", activeTenant],
    queryFn: () => bomcadApi.listEtoProjects(activeTenant, activeCompany),
    enabled: liveAuthenticated,
    retry: false,
  });

  const companiesQuery = useQuery({
    queryKey: ["master", activeTenant, "companies"],
    queryFn: () =>
      bomcadApi.listMaster<CompanyRecord>(activeTenant, "companies", { include_archived: false }),
    enabled: liveAuthenticated,
    retry: false,
  });

  const ecosFallbackQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled: liveAuthenticated && ecos === undefined,
    retry: false,
  });

  const activeCurrency = useMemo(() => {
    const companies = (companiesQuery.data?.items ?? [])
      .filter((c) => !c.archived)
      .map((c) => c.data);
    const match = companies.find((c) => c.company_code === activeCompany) ?? companies[0];
    const ccy = match?.base_currency?.trim().toUpperCase();
    return ccy || "USD";
  }, [activeCompany, companiesQuery.data]);

  const allEcos: EcoRecordDto[] = useMemo(
    () => (ecos !== undefined ? ecos : (ecosFallbackQuery.data?.ecos ?? [])),
    [ecos, ecosFallbackQuery.data],
  );

  const specialOrderEcos = useMemo(
    () =>
      allEcos.filter((eco) => {
        const lane = (eco.lane ?? "").trim().toLowerCase();
        return Boolean(
          (eco.sales_order_id && eco.sales_order_id.trim()) ||
            lane.includes("fast") ||
            lane === "special_order_fast_track",
        );
      }),
    [allEcos],
  );

  const projects: EtoProjectDto[] = projectsQuery.data?.projects ?? [];

  const [selectedProjectId, setSelectedProjectId] = useState<string | null>(null);
  const [busyProjectId, setBusyProjectId] = useState<string | null>(null);
  const [createOpen, setCreateOpen] = useState(false);
  const [sourceEcoForProject, setSourceEcoForProject] = useState<EcoRecordDto | null>(null);

  // Create ETO Project form
  const [projName, setProjName] = useState("");
  const [projCustomerId, setProjCustomerId] = useState("CUST-001");
  const [projContractVal, setProjContractVal] = useState("125000.00");
  const [projStart, setProjStart] = useState(todayIsoDate);
  const [projFinish, setProjFinish] = useState(() => addDays(todayIsoDate(), 90));
  const [wbsDrafts, setWbsDrafts] = useState<EtoWbsInput[]>([
    { id: "WBS-ENG", code: "1.1", name: "Mechanical & Controls Design", phase: "engineering" },
    { id: "WBS-PROC", code: "1.2", name: "Long-Lead Procurement", phase: "procurement" },
    { id: "WBS-FAB", code: "1.3", name: "Machining, Assembly & FAT", phase: "manufacturing" },
  ]);
  const [bomDrafts, setBomDrafts] = useState<EtoBomLineInput[]>([
    {
      line_no: 1,
      part_id: liveItems[0]?.id ?? "PRT-CUSTOM-01",
      description: "Long-lead custom frame / casting",
      wbs_id: "WBS-PROC",
      qty: "1",
      unit: "ea",
      lead_days: 45,
      maturity: "provisional_long_lead",
    },
  ]);
  const [creating, setCreating] = useState(false);

  const selectedProject =
    projects.find((p) => p.project_id === selectedProjectId) ?? projects[0] ?? null;

  const refreshProjects = async () => {
    await queryClient.invalidateQueries({ queryKey: ["eto-projects", activeTenant] });
  };

  const openCreateFromEco = (eco: EcoRecordDto) => {
    setSourceEcoForProject(eco);
    setProjName(
      eco.title?.trim() ||
        `Special Order ${eco.sales_order_id || eco.eco_id} (${eco.part_id})`,
    );
    setProjCustomerId(eco.customer_id?.trim() || "CUST-001");
    setProjContractVal("25000.00");
    setProjStart(todayIsoDate());
    setProjFinish(eco.due_date || addDays(todayIsoDate(), 45));
    const derivedBom: EtoBomLineInput[] = [
      {
        line_no: 1,
        part_id: eco.part_id || liveItems[0]?.id || "PRT-CUSTOM-01",
        description: eco.title || `Custom assembly for ${eco.sales_order_id || eco.eco_id}`,
        wbs_id: "WBS-ENG",
        qty: "1",
        unit: "ea",
        lead_days: 21,
        maturity: "draft_engineering",
      },
      ...(eco.bom_changes ?? [])
        .filter((ch) => String(ch.action ?? "").toLowerCase() !== "remove")
        .map((ch, idx) => ({
          line_no: idx + 2,
          part_id: ch.replacement_part_id?.trim() || ch.part_id,
          description: ch.note || `From ${eco.eco_id} (${ch.action})`,
          wbs_id: "WBS-PROC",
          qty: ch.qty_per !== undefined && ch.qty_per !== null ? String(ch.qty_per) : "1",
          unit: ch.unit || "ea",
          lead_days: 30,
          maturity: "provisional_long_lead",
        })),
    ];
    setBomDrafts(derivedBom);
    setCreateOpen(true);
  };

  const handleCreateProject = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!projName.trim()) {
      pushToast({ tone: "warn", title: "Enter a name for the ETO project" });
      return;
    }
    setCreating(true);
    try {
      const res = await bomcadApi.createEtoProject(activeTenant, {
        company: activeCompany,
        name: projName.trim(),
        customer_id: projCustomerId.trim() || "CUST-001",
        currency: activeCurrency,
        contract_value: projContractVal.trim() || "0.00",
        planned_start: projStart,
        planned_finish: projFinish,
        elements: wbsDrafts.filter((w) => w.id.trim() && w.name.trim()),
        progressive_bom_lines: bomDrafts
          .filter((b) => b.part_id.trim())
          .map((b, idx) => ({ ...b, line_no: idx + 1 })),
      });
      if (
        sourceEcoForProject &&
        String(sourceEcoForProject.status ?? "").toLowerCase() !== "implemented"
      ) {
        try {
          await bomcadApi.patchEco(activeTenant, sourceEcoForProject.eco_id, {
            company: activeCompany,
            wbs_id: res.project.root_wbs,
          });
          await queryClient.invalidateQueries({ queryKey: ["ecm-ecos", activeTenant] });
        } catch {
          // Non-fatal if ECO is already locked; project itself is persisted.
        }
      }
      await refreshProjects();
      setSelectedProjectId(res.project.project_id);
      setCreateOpen(false);
      setSourceEcoForProject(null);
      setProjName("");
      pushToast({
        tone: "ok",
        title: `Created ETO Project ${res.project.project_id}`,
        detail: `${res.project.name} (${res.project.currency}) · ${res.project.bom_maturity_summary.total_lines} progressive BOM line(s).`,
      });
    } catch (err) {
      reportApiError("Create ETO project", err);
    } finally {
      setCreating(false);
    }
  };

  const handleTransitionWbsPhase = async (
    project: EtoProjectDto,
    wbsId: string,
    status: "planned" | "released" | "in_progress" | "completed" | "closed",
  ) => {
    setBusyProjectId(project.project_id);
    try {
      await bomcadApi.updateEtoProjectPhase(activeTenant, project.project_id, {
        company: activeCompany,
        wbs_id: wbsId,
        status,
        percent_complete: status === "completed" || status === "closed" ? "100" : status === "in_progress" ? "50" : "0",
      });
      await refreshProjects();
      pushToast({
        tone: "ok",
        title: `Updated WBS ${wbsId} → ${status.replace(/_/g, " ")}`,
      });
    } catch (err) {
      reportApiError("Update ETO WBS phase", err);
    } finally {
      setBusyProjectId(null);
    }
  };

  const handleFreezeProgressiveBom = async (project: EtoProjectDto) => {
    setBusyProjectId(project.project_id);
    try {
      const res = await bomcadApi.updateEtoProjectPhase(activeTenant, project.project_id, {
        company: activeCompany,
        bom_action: "freeze_bom",
        revision: "A",
      });
      await refreshProjects();
      pushToast({
        tone: "ok",
        title: `Frozen Progressive BOM for ${project.project_id}`,
        detail: res.bom_frozen
          ? "All engineering & provisional BOM lines are now frozen for production release."
          : "BOM maturity updated.",
      });
    } catch (err) {
      reportApiError("Freeze progressive BOM", err);
    } finally {
      setBusyProjectId(null);
    }
  };

  const progressiveLines: Array<Record<string, unknown>> = selectedProject
    ? Array.isArray((selectedProject.progressive_bom as Record<string, unknown>)?.lines)
      ? ((selectedProject.progressive_bom as Record<string, unknown>).lines as Array<Record<string, unknown>>)
      : []
    : [];

  return (
    <div data-testid="eto-projects-panel" style={{ display: "flex", flexDirection: "column", gap: "var(--gap-md)" }}>
      {/* Sales-Requested Special Orders / ETO Queue (Shari -> Kelly handoff) */}
      <div className="card" data-testid="eto-sales-requests-card">
        <div className="card-header" style={{ flexWrap: "wrap", gap: 8 }}>
          <h2 className="card-title">
            <Sparkles size={14} style={{ color: "var(--accent)" }} />
            <span>Sales-Requested Special Orders / ETO Queue</span>
          </h2>
          <span className="badge badge-teal mono">
            {specialOrderEcos.length} special-order request(s)
          </span>
        </div>
        {specialOrderEcos.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            No customer special-order ECO requests from Sales yet. Fast-track ECOs and Sales-Order-linked engineering requests appear here automatically for ETO triage.
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>ECO Request</th>
                  <th>Sales Order &amp; Customer</th>
                  <th>Part &amp; Rev</th>
                  <th>Status / WBS</th>
                  <th className="align-right">Actions</th>
                </tr>
              </thead>
              <tbody>
                {specialOrderEcos.map((eco) => {
                  const stLower = String(eco.status ?? "draft").toLowerCase();
                  return (
                    <tr key={eco.eco_id} data-testid={`eto-sales-request-row-${eco.eco_id}`}>
                      <td>
                        <div className="mono" style={{ fontWeight: 700 }}>{eco.eco_id}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {eco.title}
                        </div>
                      </td>
                      <td>
                        <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                          {eco.sales_order_id ? (
                            <button
                              type="button"
                              className="badge badge-blue mono"
                              style={{ cursor: "pointer", border: "none" }}
                              data-testid={`eto-req-so-link-${eco.eco_id}`}
                              onClick={() => {
                                emitNavHints({
                                  "bomcad.sales.tab": "orders",
                                  "bomcad.sales.focusOrderId": eco.sales_order_id!,
                                });
                                navigate("ops.sales");
                              }}
                            >
                              SO {eco.sales_order_id} ↗
                            </button>
                          ) : (
                            <span className="badge badge-neutral">Fast-Track Lane</span>
                          )}
                          {eco.customer_id && (
                            <button
                              type="button"
                              className="badge badge-neutral mono"
                              style={{ cursor: "pointer", border: "none" }}
                              onClick={() => {
                                emitNavHints({
                                  "bomcad.sales.tab": "customer360",
                                  "bomcad.sales.focusCustomerId": eco.customer_id!,
                                });
                                navigate("ops.sales");
                              }}
                            >
                              {eco.customer_id} ↗
                            </button>
                          )}
                        </div>
                      </td>
                      <td className="mono">
                        {eco.part_id} · {eco.from_rev ? `Rev ${eco.from_rev}` : "—"} → {eco.to_rev || "—"}
                      </td>
                      <td>
                        <div style={{ display: "flex", gap: 6, flexWrap: "wrap", alignItems: "center" }}>
                          <span
                            className={`status-signal ${
                              stLower === "implemented" || stLower === "approved"
                                ? "status-signal--ok"
                                : stLower === "rejected"
                                  ? "status-signal--err"
                                  : stLower === "in_review"
                                    ? "status-signal--warn"
                                    : "status-signal--neutral"
                            }`}
                          >
                            <span className="dot" />
                            <span>{formatStatusLabel(stLower)}</span>
                          </span>
                          {eco.wbs_id && (
                            <span className="badge badge-teal mono">WBS {eco.wbs_id}</span>
                          )}
                        </div>
                      </td>
                      <td className="align-right nowrap">
                        <RowActionMenu
                          menuLabel={`Actions for ${eco.eco_id}`}
                          primary={{
                            label: "Open ECO",
                            testId: `eto-open-eco-btn-${eco.eco_id}`,
                            onClick: () => {
                              if (onOpenEco) {
                                onOpenEco(eco.eco_id);
                              } else {
                                emitNavHints({
                                  "bomcad.eco.tab": "queue",
                                  "bomcad.eco.focusEcoId": eco.eco_id,
                                });
                              }
                            },
                          }}
                          secondary={
                            canEditEng
                              ? {
                                  label: "Create ETO",
                                  testId: `eto-create-from-eco-btn-${eco.eco_id}`,
                                  onClick: () => openCreateFromEco(eco),
                                }
                              : undefined
                          }
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      <div className="card">
        <div className="card-header">
          <h2 className="card-title">
            <FolderKanban size={14} />
            <span>Engineer-to-Order (ETO) Projects &amp; Progressive BOM Release</span>
          </h2>
          {canEditEng && (
            <button
              type="button"
              className="btn btn-primary"
              data-testid="eto-create-btn"
              onClick={() => {
                setSourceEcoForProject(null);
                setCreateOpen(true);
              }}
            >
              <Plus size={13} />
              <span>New ETO Project</span>
            </button>
          )}
        </div>

        {projectsQuery.isLoading ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            Loading ETO projects…
          </div>
        ) : projects.length === 0 ? (
          <div className="card-body" style={{ fontSize: "var(--text-sm)", color: "var(--text-secondary)" }}>
            No Engineer-to-Order projects yet. Create an ETO project to track custom WBS milestones, release long-lead provisional components early, and freeze final engineering BOMs.
          </div>
        ) : (
          <div className="table-wrap">
            <table className="data-table">
              <thead>
                <tr>
                  <th>Project / Root WBS</th>
                  <th>Customer</th>
                  <th className="align-right">Contract Value</th>
                  <th>Schedule</th>
                  <th>Progressive BOM Maturity</th>
                  <th className="align-right">Action</th>
                </tr>
              </thead>
              <tbody>
                {projects.map((proj) => {
                  const summary = proj.bom_maturity_summary;
                  const isSelected = selectedProject?.project_id === proj.project_id;
                  const isBusy = busyProjectId === proj.project_id;
                  return (
                    <tr
                      key={proj.project_id}
                      data-testid={`eto-project-row-${proj.project_id}`}
                      onClick={() => {
                        setSelectedProjectId(proj.project_id);
                        inspect({
                          id: proj.project_id,
                          kind: "ETO Project",
                          area: "engineering",
                          title: proj.name,
                          status: {
                            label: summary.is_fully_frozen ? "BOM Frozen" : proj.status,
                            tone: summary.is_fully_frozen ? "green" : "blue",
                          },
                          deepLink: `bomcad://${activeTenant}/engineering/eto/${proj.project_id}`,
                          sections: [
                            {
                              title: "ETO Summary",
                              items: [
                                { label: "Root WBS", value: proj.root_wbs, mono: true },
                                { label: "Customer", value: proj.customer_id, mono: true },
                                { label: "Contract Value", value: formatMoney(proj.contract_value, proj.currency), mono: true },
                                { label: "Schedule", value: `${proj.planned_start} → ${proj.planned_finish}`, mono: true },
                                {
                                  label: "BOM Maturity",
                                  value: `${summary.engineered_frozen}/${summary.total_lines} frozen · ${summary.provisional_long_lead} long-lead · ${summary.draft_engineering} draft`,
                                  mono: true,
                                },
                              ],
                            },
                          ],
                        });
                      }}
                      style={{
                        cursor: "pointer",
                        background: isSelected ? "var(--bg-selection)" : undefined,
                      }}
                    >
                      <td>
                        <div className="mono" style={{ fontWeight: 700 }}>{proj.project_id}</div>
                        <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {proj.name} · <span className="mono">{proj.root_wbs}</span>
                        </div>
                      </td>
                      <td className="mono">{proj.customer_id}</td>
                      <td className="align-right money">{formatMoney(proj.contract_value, proj.currency)}</td>
                      <td className="mono" style={{ fontSize: "var(--text-xs)" }}>
                        {proj.planned_start} → {proj.planned_finish}
                      </td>
                      <td>
                        <div style={{ display: "flex", gap: 4, flexWrap: "wrap" }}>
                          {summary.is_fully_frozen ? (
                            <span className="badge badge-green">
                              <Lock size={10} />
                              <span>Fully Frozen ({summary.total_lines})</span>
                            </span>
                          ) : (
                            <>
                              <span className="badge badge-amber mono">{summary.draft_engineering} Draft</span>
                              <span className="badge badge-blue mono">{summary.provisional_long_lead} Long-Lead</span>
                              <span className="badge badge-green mono">{summary.engineered_frozen} Frozen</span>
                            </>
                          )}
                        </div>
                      </td>
                      <td className="align-right nowrap" onClick={(e) => e.stopPropagation()}>
                        <RowActionMenu
                          menuLabel={`Actions for ${proj.project_id}`}
                          primary={
                            canEditEng && !summary.is_fully_frozen
                              ? {
                                  label: isBusy ? "Freezing…" : "Freeze BOM",
                                  disabled: isBusy,
                                  testId: `eto-freeze-bom-btn-${proj.project_id}`,
                                  onClick: () => void handleFreezeProgressiveBom(proj),
                                }
                              : {
                                  label: summary.is_fully_frozen ? "Frozen" : "Select",
                                  disabled: summary.is_fully_frozen,
                                  testId: `eto-freeze-bom-btn-${proj.project_id}`,
                                  onClick: () => setSelectedProjectId(proj.project_id),
                                }
                          }
                          overflow={[
                            {
                              label: "View phases & BOM",
                              onClick: () => setSelectedProjectId(proj.project_id),
                            },
                          ]}
                        />
                      </td>
                    </tr>
                  );
                })}
              </tbody>
            </table>
          </div>
        )}
      </div>

      {/* Selected ETO Project WBS Phases & Progressive BOM Breakdown */}
      {selectedProject && (
        <div className="grid-2" data-testid="eto-project-detail-grid">
          <div className="card">
            <div className="card-header">
              <h3 className="card-title">
                <span>WBS Phases · {selectedProject.project_id}</span>
              </h3>
              <span className="badge badge-teal mono">{selectedProject.elements.length} WBS elements</span>
            </div>
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>WBS</th>
                    <th>Status</th>
                    <th className="align-right">Phase Action</th>
                  </tr>
                </thead>
                <tbody>
                  {selectedProject.elements.map((el, idx) => {
                    const wbsId = String(el.id ?? el.wbs_id ?? `WBS-${idx + 1}`);
                    const wbsName = String(el.name ?? wbsId);
                    const wbsStatus = String(el.status ?? "planned").toLowerCase();
                    return (
                      <tr key={wbsId}>
                        <td>
                          <div className="mono" style={{ fontWeight: 650 }}>{wbsId}</div>
                          <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>{wbsName}</div>
                        </td>
                        <td>
                          <span
                            className={`status-signal ${
                              wbsStatus === "completed" || wbsStatus === "closed"
                                ? "status-signal--ok"
                                : wbsStatus === "in_progress" || wbsStatus === "released"
                                  ? "status-signal--warn"
                                  : "status-signal--neutral"
                            }`}
                          >
                            <span className="dot" />
                            <span>{formatStatusLabel(wbsStatus)}</span>
                          </span>
                        </td>
                        <td className="align-right nowrap">
                          {!canEditEng || wbsStatus === "completed" || wbsStatus === "closed" ? (
                            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)" }}>
                              {wbsStatus === "completed" || wbsStatus === "closed" ? "Done" : "View only"}
                            </span>
                          ) : (
                            <RowActionMenu
                              menuLabel={`Phase actions for ${wbsId}`}
                              primary={
                                wbsStatus === "planned"
                                  ? {
                                      label: "Release",
                                      disabled: busyProjectId === selectedProject.project_id,
                                      onClick: () =>
                                        void handleTransitionWbsPhase(selectedProject, wbsId, "released"),
                                    }
                                  : {
                                      label: "Complete",
                                      disabled: busyProjectId === selectedProject.project_id,
                                      onClick: () =>
                                        void handleTransitionWbsPhase(selectedProject, wbsId, "completed"),
                                    }
                              }
                              overflow={[
                                ...(wbsStatus === "planned" || wbsStatus === "released"
                                  ? [
                                      {
                                        label: "Start work",
                                        disabled: busyProjectId === selectedProject.project_id,
                                        onClick: () =>
                                          void handleTransitionWbsPhase(selectedProject, wbsId, "in_progress"),
                                      },
                                    ]
                                  : []),
                                ...(wbsStatus === "planned"
                                  ? [
                                      {
                                        label: "Mark complete",
                                        disabled: busyProjectId === selectedProject.project_id,
                                        onClick: () =>
                                          void handleTransitionWbsPhase(selectedProject, wbsId, "completed"),
                                      },
                                    ]
                                  : []),
                              ]}
                            />
                          )}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          </div>

          <div className="card">
            <div className="card-header">
              <h3 className="card-title">
                <span>Progressive BOM Lines ({progressiveLines.length})</span>
              </h3>
            </div>
            {progressiveLines.length === 0 ? (
              <div className="card-body" style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                No progressive BOM lines attached to this project.
              </div>
            ) : (
              <div className="table-wrap">
                <table className="data-table">
                  <thead>
                    <tr>
                      <th>Part</th>
                      <th className="align-right">Qty</th>
                      <th>Maturity</th>
                    </tr>
                  </thead>
                  <tbody>
                    {progressiveLines.map((line, idx) => {
                      const maturity = String(line.maturity ?? "draft_engineering").toLowerCase();
                      return (
                        <tr key={idx}>
                          <td>
                            <div className="mono" style={{ fontWeight: 650 }}>{String(line.part_id ?? "—")}</div>
                            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                              {String(line.description ?? "")}
                            </div>
                          </td>
                          <td className="align-right mono num">
                            {String(line.qty ?? "1")} {String(line.unit ?? "ea")}
                          </td>
                          <td>
                            <span
                              className={`status-signal ${
                                maturity.includes("frozen")
                                  ? "status-signal--ok"
                                  : maturity.includes("long_lead")
                                    ? "status-signal--warn"
                                    : "status-signal--neutral"
                              }`}
                            >
                              <span className="dot" />
                              <span>{formatEnumLabel(maturity)}</span>
                            </span>
                          </td>
                        </tr>
                      );
                    })}
                  </tbody>
                </table>
              </div>
            )}
          </div>
        </div>
      )}

      {/* Create ETO Project Drawer */}
      <DrawerModal
        open={createOpen}
        onClose={() => setCreateOpen(false)}
        title="New Engineer-to-Order (ETO) Project"
        subtitle="Stage WBS phases and a progressive BOM for long-lead procurement ahead of final design freeze."
        variant="drawer"
        width="lg"
        testId="eto-create-drawer"
        footer={
          <div style={{ display: "flex", justifyContent: "flex-end", gap: 8 }}>
            <button type="button" className="btn" onClick={() => setCreateOpen(false)}>
              Cancel
            </button>
            <button
              type="submit"
              form="eto-create-form"
              className="btn btn-primary"
              disabled={creating}
              data-testid="eto-create-submit-btn"
            >
              <Plus size={13} />
              <span>{creating ? "Creating…" : "Create ETO Project"}</span>
            </button>
          </div>
        }
      >
        <form
          id="eto-create-form"
          onSubmit={(e) => void handleCreateProject(e)}
          style={{ display: "flex", flexDirection: "column", gap: 12 }}
        >
          <label className="form-field">
            <span>Project Name</span>
            <input
              className="input"
              required
              placeholder="Custom 4-Axis Hydraulic Manifold Skid"
              value={projName}
              onChange={(e) => setProjName(e.target.value)}
              data-testid="eto-name-input"
            />
          </label>
          <div style={{ display: "grid", gridTemplateColumns: "1fr 1fr 1fr 1fr", gap: 8 }}>
            <label className="form-field">
              <span>Customer ID</span>
              <input className="input mono" value={projCustomerId} onChange={(e) => setProjCustomerId(e.target.value)} />
            </label>
            <label className="form-field">
              <span>Contract Value ({activeCurrency})</span>
              <input className="input mono num" value={projContractVal} onChange={(e) => setProjContractVal(e.target.value)} />
            </label>
            <label className="form-field">
              <span>Planned Start</span>
              <input type="date" className="input mono" value={projStart} onChange={(e) => setProjStart(e.target.value)} />
            </label>
            <label className="form-field">
              <span>Planned Finish</span>
              <input type="date" className="input mono" value={projFinish} onChange={(e) => setProjFinish(e.target.value)} />
            </label>
          </div>

          <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-xs)" }}>WBS Elements ({wbsDrafts.length})</strong>
              <button
                type="button"
                className="btn"
                style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                onClick={() =>
                  setWbsDrafts((prev) => [
                    ...prev,
                    { id: `WBS-${prev.length + 1}`, code: `1.${prev.length + 1}`, name: "New Phase", phase: "engineering" },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add WBS</span>
              </button>
            </div>
            {wbsDrafts.map((w, idx) => (
              <div key={idx} style={{ display: "grid", gridTemplateColumns: "110px 1fr 120px auto", gap: 6 }}>
                <input
                  className="input mono"
                  value={w.id}
                  onChange={(e) =>
                    setWbsDrafts((prev) => prev.map((row, i) => (i === idx ? { ...row, id: e.target.value } : row)))
                  }
                />
                <input
                  className="input"
                  value={w.name}
                  onChange={(e) =>
                    setWbsDrafts((prev) => prev.map((row, i) => (i === idx ? { ...row, name: e.target.value } : row)))
                  }
                />
                <input
                  className="input"
                  value={w.phase ?? ""}
                  onChange={(e) =>
                    setWbsDrafts((prev) => prev.map((row, i) => (i === idx ? { ...row, phase: e.target.value } : row)))
                  }
                />
                <button
                  type="button"
                  className="btn-icon btn-ghost"
                  style={{ color: "var(--status-red)" }}
                  disabled={wbsDrafts.length <= 1}
                  onClick={() => setWbsDrafts((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>

          <div style={{ borderTop: "1px solid var(--border-hairline)", paddingTop: 8, display: "flex", flexDirection: "column", gap: 6 }}>
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <strong style={{ fontSize: "var(--text-xs)" }}>Progressive BOM Lines ({bomDrafts.length})</strong>
              <button
                type="button"
                className="btn"
                style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                onClick={() =>
                  setBomDrafts((prev) => [
                    ...prev,
                    { part_id: "", description: "", qty: "1", unit: "ea", maturity: "draft_engineering" },
                  ])
                }
              >
                <Plus size={11} />
                <span>Add Line</span>
              </button>
            </div>
            {bomDrafts.map((b, idx) => (
              <div key={idx} style={{ display: "grid", gridTemplateColumns: "130px 1fr 64px 150px auto", gap: 6 }}>
                <input
                  className="input mono"
                  list="eto-item-options"
                  placeholder="Part ID"
                  value={b.part_id}
                  onChange={(e) =>
                    setBomDrafts((prev) => prev.map((row, i) => (i === idx ? { ...row, part_id: e.target.value } : row)))
                  }
                />
                <input
                  className="input"
                  placeholder="Description"
                  value={b.description ?? ""}
                  onChange={(e) =>
                    setBomDrafts((prev) =>
                      prev.map((row, i) => (i === idx ? { ...row, description: e.target.value } : row)),
                    )
                  }
                />
                <input
                  className="input mono num"
                  value={b.qty ?? "1"}
                  onChange={(e) =>
                    setBomDrafts((prev) => prev.map((row, i) => (i === idx ? { ...row, qty: e.target.value } : row)))
                  }
                />
                <select
                  className="select"
                  value={b.maturity ?? "draft_engineering"}
                  onChange={(e) =>
                    setBomDrafts((prev) =>
                      prev.map((row, i) => (i === idx ? { ...row, maturity: e.target.value } : row)),
                    )
                  }
                >
                  <option value="draft_engineering">Draft Engineering</option>
                  <option value="provisional_long_lead">Provisional Long-Lead</option>
                  <option value="engineered_frozen">Engineered Frozen</option>
                </select>
                <button
                  type="button"
                  className="btn-icon btn-ghost"
                  style={{ color: "var(--status-red)" }}
                  onClick={() => setBomDrafts((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={12} />
                </button>
              </div>
            ))}
          </div>

          <datalist id="eto-item-options">
            {liveItems.map((it) => (
              <option key={it.id} value={it.id}>
                {it.name}
              </option>
            ))}
          </datalist>
        </form>
      </DrawerModal>
    </div>
  );
}
