import { useEffect, useMemo, useState } from "react";
import { useQuery, useQueryClient } from "@tanstack/react-query";
import {
  ArrowDown,
  ArrowUp,
  Check,
  CheckSquare,
  Clock,
  History,
  Lock,
  Plus,
  Settings2,
  ShieldCheck,
  Trash2,
  X,
} from "lucide-react";
import { BomcadApiError, apiRequest, bomcadApi } from "../../api/client";
import { DrawerModal } from "../../components/DrawerModal";
import { formatEnumLabel } from "../../lib/enumLabels";
import { countOf } from "../../lib/format";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import type {
  CadFitRuleDto,
  EcoWorkflowChecklistTemplateDto,
  EcoWorkflowDto,
  EcoWorkflowStageDto,
} from "../../types/domain";

type ExtendedWorkflowStage = EcoWorkflowStageDto & {
  escalation_role?: string | null;
};

type ExtendedEcoWorkflow = EcoWorkflowDto & {
  version?: number;
};

const REQUIRED_ARTIFACT_OPTIONS = [
  { value: "cad_model", label: "3D CAD Model" },
  { value: "drawing_pdf", label: "2D Drawing PDF" },
  { value: "fit_check", label: "3D Clearance Fit Check" },
  { value: "capa_record", label: "Linked CAPA Record" },
  { value: "ncr_record", label: "Linked NCR Record" },
  { value: "inspection_plan", label: "Inspection Plan" },
] as const;

function formatArtifactOptionLabel(code: string): string {
  const hit = REQUIRED_ARTIFACT_OPTIONS.find((a) => a.value === code.trim().toLowerCase());
  return hit ? hit.label : formatEnumLabel(code);
}

const LANE_OPTIONS = [
  { value: "standard_ccb", label: "Standard CCB" },
  { value: "special_order_fast_track", label: "Special-Order Fast-Track" },
  { value: "quality_capa_fix", label: "Quality / CAPA Fix" },
] as const;

const ROLE_OPTIONS = [
  "engineer",
  "quality_inspector",
  "planner",
  "shop_floor_operator",
  "warehouse_operator",
  "buyer",
  "sales_rep",
  "accountant",
  "admin",
];

function isReadOnlyRole(role: string): boolean {
  const lower = role.trim().toLowerCase();
  return lower === "auditor" || lower === "viewer" || lower === "read_only";
}

function canonicalRoleKey(role: string): string {
  switch (role.trim().toLowerCase()) {
    case "admin":
    case "administrator":
    case "owner":
      return "admin";
    case "engineer":
    case "engineering":
      return "engineer";
    case "quality":
    case "quality_inspector":
    case "qa":
      return "quality_inspector";
    case "planner":
    case "manufacturing":
    case "mfg":
      return "planner";
    case "buyer":
    case "purchasing":
    case "procurement":
      return "buyer";
    case "accountant":
    case "finance":
      return "accountant";
    case "sales_rep":
    case "sales":
      return "sales_rep";
    case "operator":
    case "shop_floor_operator":
    case "shop_floor":
      return "shop_floor_operator";
    case "warehouse":
    case "warehouse_operator":
    case "warehouse_clerk":
      return "warehouse_operator";
    case "viewer":
    case "auditor":
    case "read_only":
      return "auditor";
    default:
      return role.trim().toLowerCase();
  }
}

function normalizeRoleList(roles: string[]): string[] {
  const seen = new Set<string>();
  const out: string[] = [];
  for (const r of roles) {
    if (isReadOnlyRole(r)) continue;
    const canon = canonicalRoleKey(r);
    if (canon && !isReadOnlyRole(canon) && !seen.has(canon)) {
      seen.add(canon);
      out.push(canon);
    }
  }
  return out;
}

function formatRoleLabel(role: string): string {
  switch (canonicalRoleKey(role)) {
    case "admin":
      return "Admin";
    case "engineer":
      return "Engineering";
    case "quality_inspector":
      return "Quality";
    case "planner":
      return "Planner / Mfg";
    case "buyer":
      return "Purchasing";
    case "accountant":
      return "Accounting";
    case "sales_rep":
      return "Sales";
    case "shop_floor_operator":
      return "Shop Operator";
    case "warehouse_operator":
      return "Warehouse Operator";
    case "auditor":
      return "Auditor / Read-Only";
    default:
      return formatEnumLabel(role);
  }
}

function formatLaneLabel(lane?: string | null): string {
  const k = (lane ?? "").trim().toLowerCase();
  if (k.includes("fast")) return "Special-Order Fast-Track";
  if (k.includes("capa") || k.includes("quality")) return "Quality / CAPA";
  return "Standard CCB";
}

function formatWorkflowFieldLabel(field: string): string {
  switch (field.trim().toLowerCase()) {
    case "name":
      return "Name";
    case "lane":
      return "Lane";
    case "stages":
      return "Stages";
    case "sla_hours":
      return "SLA Hours";
    case "required_checklist":
      return "Checklist";
    case "required_artifacts":
      return "Required Artifacts";
    case "block_self_approval":
      return "Self-Approval Rule";
    case "is_default":
      return "Default Flag";
    case "deleted":
      return "Deleted";
    default:
      return formatEnumLabel(field);
  }
}

const UUID_LIKE_PATTERN =
  /^(?:usr[-_])?[0-9a-f]{8}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{4}-[0-9a-f]{12}$/i;

function formatWorkflowActor(
  displayName: unknown,
  rawId: unknown,
  memberLookup: Map<string, string>,
): string {
  const cleanName = typeof displayName === "string" ? displayName.trim() : "";
  if (cleanName && !UUID_LIKE_PATTERN.test(cleanName)) {
    return cleanName;
  }
  const candidate = (typeof rawId === "string" ? rawId.trim() : "") || cleanName;
  if (!candidate) return "System";
  const resolved = memberLookup.get(candidate.toLowerCase());
  if (resolved) return resolved;
  if (UUID_LIKE_PATTERN.test(candidate)) return "Team member";
  return candidate;
}

function makeStageId(index: number): string {
  return `stage-${index + 1}-${Date.now().toString(36).slice(-4)}`;
}

export interface EcoWorkflowBuilderModalProps {
  open: boolean;
  onClose: () => void;
}

export function EcoWorkflowBuilderModal({ open, onClose }: EcoWorkflowBuilderModalProps) {
  const queryClient = useQueryClient();
  const caps = useCapabilities();
  const { activeTenant, activeTenantObj, liveAuthenticated, pushToast, reportApiError } =
    useAppState();
  const activeCompany = activeTenantObj?.companies?.[0] ?? "US01";
  const canManageWorkflows = caps.can_approve_eco;

  const workflowsQuery = useQuery({
    queryKey: ["ecm-workflows", activeTenant],
    queryFn: () => bomcadApi.listEcoWorkflows(activeTenant, { company: activeCompany }),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const membersQuery = useQuery({
    queryKey: ["tenant-members", activeTenant],
    queryFn: () => bomcadApi.listTenantMembers(activeTenant),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const fitRulesQuery = useQuery({
    queryKey: ["cad-fit-rules", activeTenant],
    queryFn: () => bomcadApi.listCadFitRules(activeTenant, { company: activeCompany }),
    enabled: open && liveAuthenticated,
    retry: false,
  });

  const workflows: ExtendedEcoWorkflow[] = (workflowsQuery.data?.workflows ?? []) as ExtendedEcoWorkflow[];
  const fitRules: CadFitRuleDto[] = fitRulesQuery.data?.rules ?? [];
  const availableRoles = useMemo(() => {
    const raw =
      membersQuery.data?.available_roles && membersQuery.data.available_roles.length > 0
        ? membersQuery.data.available_roles
        : ROLE_OPTIONS;
    return normalizeRoleList(raw).filter((role) => !isReadOnlyRole(role));
  }, [membersQuery.data?.available_roles]);

  const memberDisplayById = useMemo(() => {
    const map = new Map<string, string>();
    for (const m of membersQuery.data?.members ?? []) {
      const label = (m.display_name || m.email || "").trim();
      if (!label) continue;
      if (m.user_id) map.set(m.user_id.trim().toLowerCase(), label);
      if (m.email) map.set(m.email.trim().toLowerCase(), label);
    }
    return map;
  }, [membersQuery.data?.members]);

  const [selectedWorkflowId, setSelectedWorkflowId] = useState<string | null>(null);
  const [isCreatingNew, setIsCreatingNew] = useState(false);
  const [activeTab, setActiveTab] = useState<"rules" | "audit">("rules");
  const [auditFilterWorkflowId, setAuditFilterWorkflowId] = useState<string>("all");

  const auditQuery = useQuery({
    queryKey: ["ecm-workflows-audit", activeTenant, activeCompany],
    queryFn: async () => {
      try {
        const res = await apiRequest<Record<string, unknown>>(
          `/tenants/${encodeURIComponent(activeTenant)}/ecm/workflows/audit`,
          { query: { company: activeCompany } },
        );
        const list =
          (Array.isArray(res?.events) ? res.events : null) ??
          (Array.isArray(res?.audit) ? res.audit : null) ??
          (Array.isArray(res?.entries) ? res.entries : null) ??
          (Array.isArray(res?.history) ? res.history : null) ??
          (Array.isArray(res) ? res : []);
        return { unavailable: false, entries: list as Array<Record<string, unknown>> };
      } catch (err) {
        if (err instanceof BomcadApiError && (err.status === 404 || err.status === 501)) {
          return { unavailable: true, entries: [] as Array<Record<string, unknown>> };
        }
        throw err;
      }
    },
    enabled: open && liveAuthenticated && activeTab === "audit",
    retry: false,
  });

  const auditEntries = useMemo(() => {
    const raw = auditQuery.data?.entries ?? [];
    if (auditFilterWorkflowId === "all") return raw;
    return raw.filter((ev) => {
      const payload = (ev.payload && typeof ev.payload === "object" ? ev.payload : {}) as Record<string, unknown>;
      const wfId = String(ev.workflow_id ?? payload.workflow_id ?? ev.aggregate_id ?? "").trim();
      return wfId === auditFilterWorkflowId;
    });
  }, [auditFilterWorkflowId, auditQuery.data]);

  // Form fields
  const [name, setName] = useState("");
  const [lane, setLane] = useState<string>("standard_ccb");
  const [workflowSlaHours, setWorkflowSlaHours] = useState<string>("");
  const [blockSelfApproval, setBlockSelfApproval] = useState(true);
  const [isDefault, setIsDefault] = useState(false);
  const [stages, setStages] = useState<ExtendedWorkflowStage[]>([]);
  const [checklist, setChecklist] = useState<EcoWorkflowChecklistTemplateDto[]>([]);
  const [requiredArtifacts, setRequiredArtifacts] = useState<string[]>([]);
  const [artifactToAdd, setArtifactToAdd] = useState<string>("");
  const [saving, setSaving] = useState(false);
  const [deletingId, setDeletingId] = useState<string | null>(null);

  const loadWorkflowIntoForm = (wf: ExtendedEcoWorkflow) => {
    setSelectedWorkflowId(wf.workflow_id);
    setIsCreatingNew(false);
    setName(wf.name);
    setLane(wf.lane || "standard_ccb");
    setWorkflowSlaHours(
      wf.sla_hours !== null && wf.sla_hours !== undefined && wf.sla_hours > 0
        ? String(wf.sla_hours)
        : "",
    );
    setBlockSelfApproval(Boolean(wf.block_self_approval));
    setIsDefault(Boolean(wf.is_default));
    setStages(
      (wf.stages ?? []).map((s, idx) => {
        const ext = s as ExtendedWorkflowStage;
        return {
          stage_id: s.stage_id || `stage-${idx + 1}`,
          name: s.name,
          order: s.order ?? idx + 1,
          mode: s.mode || "parallel",
          roles:
            Array.isArray(s.roles) && s.roles.length > 0
              ? normalizeRoleList(s.roles)
              : ["engineer"],
          min_approvals: s.min_approvals ?? 1,
          sla_hours: s.sla_hours ?? null,
          escalation_role: ext.escalation_role ?? null,
        };
      }),
    );
    setChecklist(
      (wf.required_checklist ?? []).map((c) => ({
        label: c.label,
        required: c.required ?? true,
        linked_rule_id: c.linked_rule_id ?? null,
      })),
    );
    setRequiredArtifacts(
      Array.from(new Set((wf.required_artifacts ?? []).map((a) => a.trim()).filter(Boolean))),
    );
    setArtifactToAdd("");
  };

  const startNewWorkflow = (preset?: "standard" | "fast_track" | "quality_capa") => {
    if (!canManageWorkflows) return;
    setSelectedWorkflowId(null);
    setIsCreatingNew(true);
    if (preset === "fast_track") {
      setName("Customer Special-Order Fast-Track");
      setLane("special_order_fast_track");
      setWorkflowSlaHours("12");
      setBlockSelfApproval(false);
      setIsDefault(false);
      setStages([
        {
          stage_id: makeStageId(0),
          name: "Engineering Lead Review",
          order: 1,
          mode: "sequential",
          roles: ["engineer", "admin"],
          min_approvals: 1,
          sla_hours: 12,
          escalation_role: "admin",
        },
      ]);
      setChecklist([
        { label: "Customer approval / PO verified", required: true },
        { label: "BOM & routing redlines confirmed", required: true },
      ]);
      setRequiredArtifacts([]);
    } else if (preset === "quality_capa") {
      setName("Quality & CAPA Corrective Review");
      setLane("quality_capa_fix");
      setWorkflowSlaHours("48");
      setBlockSelfApproval(true);
      setIsDefault(false);
      setStages([
        {
          stage_id: makeStageId(0),
          name: "Quality Assurance Sign-Off",
          order: 1,
          mode: "parallel",
          roles: ["quality_inspector", "admin"],
          min_approvals: 1,
          sla_hours: 24,
          escalation_role: "admin",
        },
        {
          stage_id: makeStageId(1),
          name: "Engineering Containment & Fix",
          order: 1,
          mode: "parallel",
          roles: ["engineer", "admin"],
          min_approvals: 1,
          sla_hours: 24,
          escalation_role: "admin",
        },
      ]);
      setChecklist([
        { label: "Root cause linked to NCR / CAPA", required: true },
        { label: "Inspection plan updated for new revision", required: true },
      ]);
      setRequiredArtifacts(["capa_record"]);
    } else {
      setName("Custom Multi-Department CCB");
      setLane("standard_ccb");
      setWorkflowSlaHours("72");
      setBlockSelfApproval(true);
      setIsDefault(false);
      setStages([
        {
          stage_id: makeStageId(0),
          name: "Design Engineering Review",
          order: 1,
          mode: "parallel",
          roles: ["engineer", "admin"],
          min_approvals: 1,
          sla_hours: 24,
          escalation_role: "admin",
        },
        {
          stage_id: makeStageId(1),
          name: "Quality Assurance Review",
          order: 1,
          mode: "parallel",
          roles: ["quality_inspector", "admin"],
          min_approvals: 1,
          sla_hours: 24,
          escalation_role: "admin",
        },
        {
          stage_id: makeStageId(2),
          name: "Manufacturing & Shop Release",
          order: 2,
          mode: "sequential",
          roles: ["planner", "admin"],
          min_approvals: 1,
          sla_hours: 24,
          escalation_role: "admin",
        },
      ]);
      setChecklist([
        { label: "3D CAD model and drawing updated", required: true },
        { label: "Open work order impact reviewed", required: true },
      ]);
      setRequiredArtifacts(["cad_model", "drawing_pdf"]);
    }
    setArtifactToAdd("");
  };

  useEffect(() => {
    if (!open) return;
    if (!isCreatingNew && workflows.length > 0) {
      const current = selectedWorkflowId
        ? workflows.find((w) => w.workflow_id === selectedWorkflowId)
        : undefined;
      if (!current) {
        loadWorkflowIntoForm(workflows[0]);
      }
    }
  }, [open, workflows, isCreatingNew, selectedWorkflowId]);

  const handleSave = async (e: React.FormEvent) => {
    e.preventDefault();
    if (!canManageWorkflows) return;
    if (!name.trim()) {
      pushToast({ tone: "warn", title: "Enter a name for this ECO workflow" });
      return;
    }
    if (stages.length === 0) {
      pushToast({ tone: "warn", title: "Add at least one CCB approval stage" });
      return;
    }
    setSaving(true);
    try {
      const parsedWfSla = workflowSlaHours.trim()
        ? Math.max(1, Math.round(Number(workflowSlaHours) || 0))
        : null;
      const payload = {
        company: activeCompany,
        name: name.trim(),
        lane,
        sla_hours: parsedWfSla && Number.isFinite(parsedWfSla) ? parsedWfSla : null,
        stages: stages.map((s, idx) => {
          const stSla =
            s.sla_hours !== null && s.sla_hours !== undefined && Number(s.sla_hours) > 0
              ? Math.max(1, Math.round(Number(s.sla_hours)))
              : null;
          const normalizedRoles = normalizeRoleList(s.roles);
          return {
            stage_id: s.stage_id || `stage-${idx + 1}`,
            name: s.name.trim() || `Stage ${idx + 1}`,
            order: Number(s.order ?? idx + 1) || idx + 1,
            mode: s.mode || "parallel",
            roles: normalizedRoles.length > 0 ? normalizedRoles : ["engineer"],
            min_approvals: Math.max(1, Number(s.min_approvals ?? 1) || 1),
            sla_hours: stSla,
            ...(s.escalation_role && !isReadOnlyRole(canonicalRoleKey(s.escalation_role))
              ? { escalation_role: canonicalRoleKey(s.escalation_role) }
              : {}),
          };
        }),
        required_checklist: checklist
          .filter((c) => c.label.trim().length > 0)
          .map((c) => ({
            label: c.label.trim(),
            required: Boolean(c.required),
            linked_rule_id: c.linked_rule_id || undefined,
          })),
        required_artifacts: requiredArtifacts,
        block_self_approval: blockSelfApproval,
        is_default: isDefault,
      };

      let saved: ExtendedEcoWorkflow;
      if (isCreatingNew || !selectedWorkflowId) {
        const res = await bomcadApi.createEcoWorkflow(activeTenant, payload);
        saved = res.workflow as ExtendedEcoWorkflow;
        pushToast({ tone: "ok", title: `Created workflow "${saved.name}"` });
      } else {
        const res = await bomcadApi.updateEcoWorkflow(activeTenant, selectedWorkflowId, payload);
        saved = res.workflow as ExtendedEcoWorkflow;
        pushToast({ tone: "ok", title: `Saved workflow "${saved.name}"` });
      }
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-workflows", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-workflows-audit", activeTenant] }),
      ]);
      loadWorkflowIntoForm(saved);
    } catch (err) {
      reportApiError("Save ECO workflow", err);
    } finally {
      setSaving(false);
    }
  };

  const handleDelete = async (wf: EcoWorkflowDto) => {
    if (!canManageWorkflows) return;
    setDeletingId(wf.workflow_id);
    try {
      await bomcadApi.deleteEcoWorkflow(activeTenant, wf.workflow_id, activeCompany);
      await Promise.all([
        queryClient.invalidateQueries({ queryKey: ["ecm-workflows", activeTenant] }),
        queryClient.invalidateQueries({ queryKey: ["ecm-workflows-audit", activeTenant] }),
      ]);
      if (selectedWorkflowId === wf.workflow_id) {
        setSelectedWorkflowId(null);
      }
      pushToast({ tone: "ok", title: `Deleted workflow "${wf.name}"` });
    } catch (err) {
      reportApiError("Delete ECO workflow", err);
    } finally {
      setDeletingId(null);
    }
  };

  const toggleStageRole = (stageIdx: number, role: string) => {
    const canon = canonicalRoleKey(role);
    setStages((prev) =>
      prev.map((st, idx) => {
        if (idx !== stageIdx) return st;
        const normalized = normalizeRoleList(st.roles);
        const has = normalized.includes(canon);
        if (has && normalized.length <= 1) return { ...st, roles: normalized };
        return {
          ...st,
          roles: has ? normalized.filter((r) => r !== canon) : [...normalized, canon],
        };
      }),
    );
  };

  const moveStage = (stageIdx: number, dir: -1 | 1) => {
    setStages((prev) => {
      const targetIdx = stageIdx + dir;
      if (targetIdx < 0 || targetIdx >= prev.length) return prev;
      const copy = prev.map((s) => ({ ...s }));
      const sourceOrder = copy[stageIdx].order ?? stageIdx + 1;
      const targetOrder = copy[targetIdx].order ?? targetIdx + 1;
      const tmp = copy[stageIdx];
      copy[stageIdx] = { ...copy[targetIdx], order: sourceOrder };
      copy[targetIdx] = { ...tmp, order: targetOrder };
      return copy;
    });
  };

  return (
    <DrawerModal
      open={open}
      onClose={onClose}
      title="ECO Process & CCB Rules"
      subtitle="Configure sequential or parallel multi-department sign-off stages, self-approval controls, required checklists, and Fast-Track lanes."
      variant="modal"
      width="xl"
      testId="eco-workflow-builder-modal"
      footer={
        <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", width: "100%", gap: 8 }}>
          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            {activeTab === "rules" && canManageWorkflows && (
              <>
                <button
                  type="button"
                  className="btn"
                  onClick={() => startNewWorkflow("standard")}
                  data-testid="wf-new-standard-btn"
                >
                  <Plus size={12} />
                  <span>New Standard CCB</span>
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => startNewWorkflow("fast_track")}
                  data-testid="wf-new-fast-track-btn"
                >
                  <Plus size={12} />
                  <span>New Fast-Track Lane</span>
                </button>
              </>
            )}
          </div>
          <div style={{ display: "flex", gap: 8 }}>
            <button type="button" className="btn" onClick={onClose}>
              Close
            </button>
            {activeTab === "rules" && canManageWorkflows && (
              <button
                type="submit"
                form="eco-workflow-form"
                className="btn btn-primary"
                disabled={saving}
                data-testid="wf-save-btn"
              >
                <Settings2 size={13} />
                <span>{saving ? "Saving…" : isCreatingNew ? "Create Workflow" : "Save Changes"}</span>
              </button>
            )}
          </div>
        </div>
      }
    >
      <div
        className="subtabs"
        role="tablist"
        aria-label="Workflow configuration sections"
        style={{ marginBottom: 12 }}
      >
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "rules"}
          className={`subtab${activeTab === "rules" ? " active" : ""}`}
          onClick={() => setActiveTab("rules")}
          data-testid="wf-tab-rules"
        >
          <Settings2 size={13} />
          <span>Workflow Rules</span>
        </button>
        <button
          type="button"
          role="tab"
          aria-selected={activeTab === "audit"}
          className={`subtab${activeTab === "audit" ? " active" : ""}`}
          onClick={() => setActiveTab("audit")}
          data-testid="wf-tab-audit"
        >
          <History size={13} />
          <span>Audit History</span>
        </button>
      </div>

      {activeTab === "audit" ? (
        <div data-testid="wf-audit-history-panel" style={{ display: "flex", flexDirection: "column", gap: 10 }}>
          <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
            <span style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Immutable version and configuration history for workspace CCB workflows.
            </span>
            <select
              className="select"
              style={{ width: 220, fontSize: "var(--text-xs)" }}
              aria-label="Filter workflow audit history"
              value={auditFilterWorkflowId}
              onChange={(e) => setAuditFilterWorkflowId(e.target.value)}
            >
              <option value="all">All workflows</option>
              {workflows.map((wf) => (
                <option key={wf.workflow_id} value={wf.workflow_id}>
                  {wf.name}
                </option>
              ))}
            </select>
          </div>
          {auditQuery.isLoading ? (
            <div style={{ padding: 16, fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
              Loading workflow audit history…
            </div>
          ) : auditQuery.isError ? (
            <div className="banner banner-warn">
              <span>Could not load workflow audit history right now.</span>
            </div>
          ) : auditEntries.length === 0 ? (
            <div
              style={{
                padding: "24px 16px",
                borderRadius: "var(--radius-sm)",
                border: "1px dashed var(--border-hairline)",
                textAlign: "center",
                fontSize: "var(--text-xs)",
                color: "var(--text-secondary)",
              }}
            >
              {auditQuery.data?.unavailable
                ? "Workflow audit history is not yet available on this server."
                : "No workflow configuration changes recorded yet."}
            </div>
          ) : (
            <div className="table-wrap">
              <table className="data-table">
                <thead>
                  <tr>
                    <th>Recorded</th>
                    <th>Action</th>
                    <th>Workflow</th>
                    <th>Actor</th>
                    <th>Details</th>
                  </tr>
                </thead>
                <tbody>
                  {auditEntries.map((ev, idx) => {
                    const payload = (ev.payload && typeof ev.payload === "object" ? ev.payload : {}) as Record<string, unknown>;
                    const ts = String(ev.occurred_at ?? ev.recorded_at ?? ev.created_at ?? ev.timestamp ?? "")
                      .slice(0, 19)
                      .replace("T", " ");
                    const actionRaw = String(ev.event_type ?? ev.action ?? "updated");
                    const wfName = String(ev.workflow_name ?? payload.name ?? ev.workflow_id ?? payload.workflow_id ?? ev.aggregate_id ?? "—");
                    const ver = ev.version ?? payload.version;
                    const prevVer = ev.previous_version ?? payload.previous_version;
                    const hasVer = ver !== undefined && ver !== null && String(ver).trim() !== "";
                    const hasPrevVer =
                      prevVer !== undefined &&
                      prevVer !== null &&
                      String(prevVer).trim() !== "" &&
                      String(prevVer) !== String(ver);
                    const versionLabel = hasVer
                      ? hasPrevVer
                        ? `v${String(prevVer)} → v${String(ver)}`
                        : `v${String(ver)}`
                      : null;
                    const actor = formatWorkflowActor(
                      ev.actor_name,
                      ev.actor ?? ev.actor_id,
                      memberDisplayById,
                    );
                    const rawChangedFields = Array.isArray(ev.changed_fields)
                      ? ev.changed_fields
                      : Array.isArray(payload.changed_fields)
                        ? payload.changed_fields
                        : [];
                    const changedFields = rawChangedFields
                      .map((f) => String(f ?? "").trim())
                      .filter(Boolean);
                    const summary = String(ev.summary ?? payload.summary ?? payload.lane ?? "").trim();
                    const detailsText =
                      changedFields.length > 0
                        ? `Changed: ${changedFields.map(formatWorkflowFieldLabel).join(", ")}${summary ? ` · ${summary}` : ""}`
                        : summary || "Configuration snapshot saved";
                    return (
                      <tr key={String(ev.id ?? ev.event_id ?? ev.seq ?? idx)}>
                        <td className="mono nowrap" style={{ fontSize: "var(--text-xs)" }}>
                          {ts || "—"}
                        </td>
                        <td>
                          <span className="badge badge-teal">{formatEnumLabel(actionRaw)}</span>
                        </td>
                        <td>
                          <span style={{ fontWeight: 600 }}>{wfName}</span>
                          {versionLabel && (
                            <span className="badge badge-neutral mono" style={{ marginLeft: 6, fontSize: 10 }}>
                              {versionLabel}
                            </span>
                          )}
                        </td>
                        <td style={{ fontSize: "var(--text-xs)" }}>{actor}</td>
                        <td style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                          {detailsText}
                        </td>
                      </tr>
                    );
                  })}
                </tbody>
              </table>
            </div>
          )}
        </div>
      ) : (
      <>
      {!canManageWorkflows && (
        <div className="banner banner-info" style={{ marginBottom: 12 }} data-testid="wf-readonly-banner">
          <Lock size={14} style={{ flexShrink: 0 }} />
          <span>
            <strong>View-only CCB configuration</strong> — ECO Approver or Admin permission is required to modify workflow rules.
          </span>
        </div>
      )}
      <div className="split-panes" style={{ ["--split-panes-cols" as string]: "minmax(220px, 260px) 1fr" }}>
        {/* Left: Configured Workflows List */}
        <div style={{ display: "flex", flexDirection: "column", gap: 8 }}>
          <div style={{ fontSize: "var(--text-xs)", fontWeight: 650, color: "var(--text-muted)", letterSpacing: "0.04em" }}>
            CONFIGURED WORKFLOWS ({workflows.length})
          </div>
          {workflowsQuery.isLoading ? (
            <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>Loading workflows…</div>
          ) : (
            workflows.map((wf) => {
              const active = !isCreatingNew && selectedWorkflowId === wf.workflow_id;
              return (
                <div
                  key={wf.workflow_id}
                  data-testid={`wf-list-item-${wf.workflow_id}`}
                  onClick={() => loadWorkflowIntoForm(wf)}
                  style={{
                    padding: 10,
                    borderRadius: "var(--radius-sm)",
                    border: `1px solid ${active ? "var(--accent)" : "var(--border-hairline)"}`,
                    background: active ? "var(--bg-active)" : "var(--bg-panel)",
                    cursor: "pointer",
                    display: "flex",
                    flexDirection: "column",
                    gap: 4,
                  }}
                >
                  <div style={{ display: "flex", justifyContent: "space-between", alignItems: "flex-start", gap: 6 }}>
                    <strong style={{ fontSize: "var(--text-sm)" }}>
                      {wf.name}
                      {wf.version ? (
                        <span className="mono" style={{ marginLeft: 5, fontSize: "var(--text-xs)", color: "var(--text-muted)", fontWeight: 500 }}>
                          v{wf.version}
                        </span>
                      ) : null}
                    </strong>
                    {canManageWorkflows && !wf.is_default && (
                      <button
                        type="button"
                        className="btn-icon btn-ghost"
                        style={{ color: "var(--status-red)", padding: 2 }}
                        title="Delete workflow"
                        disabled={deletingId === wf.workflow_id}
                        onClick={(e) => {
                          e.stopPropagation();
                          void handleDelete(wf);
                        }}
                        data-testid={`wf-delete-btn-${wf.workflow_id}`}
                      >
                        <Trash2 size={12} />
                      </button>
                    )}
                  </div>
                  <div style={{ display: "flex", flexWrap: "wrap", gap: 4 }}>
                    <span className="badge badge-teal">{formatLaneLabel(wf.lane)}</span>
                    {wf.is_default && <span className="badge badge-green">Default</span>}
                    {wf.block_self_approval && <span className="badge badge-amber">No Self-Approval</span>}
                    {wf.sla_hours && wf.sla_hours > 0 && (
                      <span className="badge badge-neutral mono">
                        <Clock size={10} />
                        <span>{wf.sla_hours}h SLA</span>
                      </span>
                    )}
                  </div>
                  <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                    {countOf((wf.stages ?? []).length, "stage")} · {countOf((wf.required_checklist ?? []).length, "checklist item")}
                  </div>
                </div>
              );
            })
          )}
        </div>

        {/* Right: Workflow Editor Form */}
        <form
          id="eco-workflow-form"
          onSubmit={(e) => void handleSave(e)}
        >
          <fieldset
            disabled={!canManageWorkflows}
            style={{ border: "none", padding: 0, margin: 0, display: "flex", flexDirection: "column", gap: 14 }}
          >
          <div className="field-row" style={{ ["--field-row-cols" as string]: "1fr 190px 120px", gap: 10 }}>
            <label className="form-field">
              <span>Workflow Name</span>
              <input
                className="input"
                required
                value={name}
                onChange={(e) => setName(e.target.value)}
                placeholder="Standard Change Control Board (CCB)"
                data-testid="wf-name-input"
              />
            </label>
            <label className="form-field">
              <span>Review Lane</span>
              <select
                className="select"
                value={lane}
                onChange={(e) => setLane(e.target.value)}
                data-testid="wf-lane-select"
              >
                {LANE_OPTIONS.map((opt) => (
                  <option key={opt.value} value={opt.value}>
                    {opt.label}
                  </option>
                ))}
              </select>
            </label>
            <label className="form-field">
              <span>SLA (Hours)</span>
              <input
                type="number"
                min={1}
                className="input mono num"
                placeholder="e.g. 48"
                value={workflowSlaHours}
                onChange={(e) => setWorkflowSlaHours(e.target.value)}
                data-testid="wf-sla-hours-input"
              />
            </label>
          </div>

          <div style={{ display: "flex", gap: 18, flexWrap: "wrap" }}>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={blockSelfApproval}
                onChange={(e) => setBlockSelfApproval(e.target.checked)}
                data-testid="wf-block-self-approval-checkbox"
              />
              <span>Block self-approval (require independent reviewer)</span>
            </label>
            <label style={{ display: "inline-flex", alignItems: "center", gap: 6, fontSize: "var(--text-sm)", cursor: "pointer" }}>
              <input
                type="checkbox"
                checked={isDefault}
                onChange={(e) => setIsDefault(e.target.checked)}
              />
              <span>Default workflow for workspace</span>
            </label>
          </div>

          {/* CCB Approval Stages */}
          <div
            style={{
              border: "1px solid var(--border-hairline)",
              borderRadius: "var(--radius-sm)",
              padding: 10,
              display: "flex",
              flexDirection: "column",
              gap: 10,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650, fontSize: "var(--text-sm)" }}>
                <ShieldCheck size={14} style={{ color: "var(--accent-ink)" }} />
                <span>Sign-Off Stages ({stages.length})</span>
              </div>
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                data-testid="wf-add-stage-btn"
                onClick={() =>
                  setStages((prev) => {
                    const maxOrder = prev.reduce((max, s) => Math.max(max, Number(s.order) || 0), 0);
                    return [
                      ...prev,
                      {
                        stage_id: makeStageId(prev.length),
                        name: `Department Stage ${prev.length + 1}`,
                        order: maxOrder + 1,
                        mode: "sequential",
                        roles: ["engineer"],
                        min_approvals: 1,
                        sla_hours: 24,
                      },
                    ];
                  })
                }
              >
                <Plus size={12} />
                <span>Add Stage</span>
              </button>
            </div>

            {stages.map((st, idx) => (
              <div
                key={st.stage_id || idx}
                style={{
                  border: "1px solid var(--border-hairline)",
                  borderRadius: "var(--radius-sm)",
                  padding: 8,
                  background: "var(--bg-panel)",
                  display: "flex",
                  flexDirection: "column",
                  gap: 8,
                }}
              >
                <div className="field-row" style={{ ["--field-row-cols" as string]: "1fr 108px 60px 58px 72px 136px auto", gap: 6, alignItems: "end" }}>
                  <label className="form-field">
                    <span>Stage Name</span>
                    <input
                      className="input"
                      disabled={!canManageWorkflows}
                      value={st.name}
                      onChange={(e) =>
                        setStages((prev) =>
                          prev.map((s, i) => (i === idx ? { ...s, name: e.target.value } : s)),
                        )
                      }
                    />
                  </label>
                  <label className="form-field">
                    <span>Mode</span>
                    <select
                      className="select"
                      disabled={!canManageWorkflows}
                      value={st.mode || "parallel"}
                      onChange={(e) =>
                        setStages((prev) =>
                          prev.map((s, i) => (i === idx ? { ...s, mode: e.target.value } : s)),
                        )
                      }
                    >
                      <option value="parallel">Parallel</option>
                      <option value="sequential">Sequential</option>
                    </select>
                  </label>
                  <label className="form-field">
                    <span>Step #</span>
                    <input
                      type="number"
                      min={1}
                      disabled={!canManageWorkflows}
                      className="input mono num"
                      value={st.order ?? idx + 1}
                      onChange={(e) =>
                        setStages((prev) =>
                          prev.map((s, i) =>
                            i === idx ? { ...s, order: Math.max(1, Number(e.target.value) || 1) } : s,
                          ),
                        )
                      }
                    />
                  </label>
                  <label className="form-field">
                    <span>Min</span>
                    <input
                      type="number"
                      min={1}
                      disabled={!canManageWorkflows}
                      className="input mono num"
                      value={st.min_approvals ?? 1}
                      onChange={(e) =>
                        setStages((prev) =>
                          prev.map((s, i) =>
                            i === idx
                              ? { ...s, min_approvals: Math.max(1, Number(e.target.value) || 1) }
                              : s,
                          ),
                        )
                      }
                    />
                  </label>
                  <label className="form-field">
                    <span>SLA (h)</span>
                    <input
                      type="number"
                      min={1}
                      disabled={!canManageWorkflows}
                      className="input mono num"
                      placeholder="24"
                      value={st.sla_hours ?? ""}
                      onChange={(e) => {
                        const raw = e.target.value.trim();
                        const parsed = raw ? Math.max(1, Math.round(Number(raw) || 0)) : null;
                        setStages((prev) =>
                          prev.map((s, i) =>
                            i === idx ? { ...s, sla_hours: parsed && Number.isFinite(parsed) ? parsed : null } : s,
                          ),
                        );
                      }}
                      data-testid={`wf-stage-sla-${idx}`}
                    />
                  </label>
                  <label className="form-field">
                    <span>Escalate To</span>
                    <select
                      className="select"
                      disabled={!canManageWorkflows}
                      value={st.escalation_role ? canonicalRoleKey(st.escalation_role) : ""}
                      onChange={(e) =>
                        setStages((prev) =>
                          prev.map((s, i) =>
                            i === idx ? { ...s, escalation_role: e.target.value || null } : s,
                          ),
                        )
                      }
                      data-testid={`wf-stage-escalation-${idx}`}
                    >
                      <option value="">None</option>
                      {availableRoles.map((role) => (
                        <option key={role} value={role}>
                          {formatRoleLabel(role)}
                        </option>
                      ))}
                    </select>
                  </label>
                  <div style={{ display: "inline-flex", alignItems: "center", gap: 2 }}>
                    <button
                      type="button"
                      className="btn-icon btn-ghost"
                      disabled={!canManageWorkflows || idx === 0}
                      title="Move stage up"
                      aria-label={`Move stage ${idx + 1} up`}
                      onClick={() => moveStage(idx, -1)}
                      data-testid={`wf-stage-up-${idx}`}
                    >
                      <ArrowUp size={13} />
                    </button>
                    <button
                      type="button"
                      className="btn-icon btn-ghost"
                      disabled={!canManageWorkflows || idx === stages.length - 1}
                      title="Move stage down"
                      aria-label={`Move stage ${idx + 1} down`}
                      onClick={() => moveStage(idx, 1)}
                      data-testid={`wf-stage-down-${idx}`}
                    >
                      <ArrowDown size={13} />
                    </button>
                    <button
                      type="button"
                      className="btn-icon btn-ghost"
                      style={{ color: "var(--status-red)" }}
                      disabled={!canManageWorkflows || stages.length <= 1}
                      title="Remove stage"
                      onClick={() => setStages((prev) => prev.filter((_, i) => i !== idx))}
                    >
                      <Trash2 size={13} />
                    </button>
                  </div>
                </div>

                <div style={{ display: "flex", flexWrap: "wrap", gap: 4, alignItems: "center" }}>
                  <span style={{ fontSize: "var(--text-xs)", color: "var(--text-muted)", marginRight: 4 }}>
                    Required Roles:
                  </span>
                  {availableRoles.map((role) => {
                    const canon = canonicalRoleKey(role);
                    const checked = st.roles.some((r) => canonicalRoleKey(r) === canon);
                    return (
                      <button
                        key={canon}
                        type="button"
                        className={`btn ${checked ? "btn-primary" : ""}`}
                        style={{ padding: "2px 7px", fontSize: "var(--text-xs)" }}
                        onClick={() => toggleStageRole(idx, canon)}
                        data-testid={`wf-stage-${idx}-role-${canon}`}
                      >
                        {checked && <Check size={10} />}
                        <span>{formatRoleLabel(canon)}</span>
                      </button>
                    );
                  })}
                </div>
              </div>
            ))}
          </div>

          {/* Pre-Approval Checklist Items */}
          <div
            style={{
              border: "1px solid var(--border-hairline)",
              borderRadius: "var(--radius-sm)",
              padding: 10,
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center" }}>
              <div style={{ display: "flex", alignItems: "center", gap: 6, fontWeight: 650, fontSize: "var(--text-sm)" }}>
                <CheckSquare size={14} style={{ color: "var(--accent-ink)" }} />
                <span>Pre-Approval Checklist ({checklist.length})</span>
              </div>
              <button
                type="button"
                className="btn"
                style={{ padding: "3px 8px", fontSize: "var(--text-xs)" }}
                data-testid="wf-add-checklist-btn"
                onClick={() => setChecklist((prev) => [...prev, { label: "", required: true }])}
              >
                <Plus size={12} />
                <span>Add Checklist Item</span>
              </button>
            </div>

            {checklist.map((item, idx) => (
              <div
                key={idx}
                className="field-row"
                style={{
                  ["--field-row-cols" as string]: "1fr minmax(175px, 230px) auto auto",
                  gap: 8,
                  alignItems: "center",
                }}
              >
                <input
                  className="input"
                  disabled={!canManageWorkflows}
                  placeholder="e.g. Updated 2D drawing PDF attached and verified"
                  value={item.label}
                  onChange={(e) =>
                    setChecklist((prev) =>
                      prev.map((c, i) => (i === idx ? { ...c, label: e.target.value } : c)),
                    )
                  }
                />
                <select
                  className="select"
                  disabled={!canManageWorkflows}
                  aria-label={`Linked Fit Rule for checklist item ${idx + 1}`}
                  data-testid={`wf-checklist-rule-${idx}`}
                  value={item.linked_rule_id ?? ""}
                  onChange={(e) =>
                    setChecklist((prev) =>
                      prev.map((c, i) =>
                        i === idx ? { ...c, linked_rule_id: e.target.value || null } : c,
                      ),
                    )
                  }
                >
                  <option value="">No linked Fit Rule</option>
                  {fitRules.map((rule) => (
                    <option key={rule.rule_id} value={rule.rule_id}>
                      {rule.name} ({rule.part_id})
                    </option>
                  ))}
                  {item.linked_rule_id && !fitRules.some((r) => r.rule_id === item.linked_rule_id) && (
                    <option value={item.linked_rule_id}>{item.linked_rule_id}</option>
                  )}
                </select>
                <label style={{ display: "inline-flex", alignItems: "center", gap: 5, fontSize: "var(--text-xs)", whiteSpace: "nowrap" }}>
                  <input
                    type="checkbox"
                    disabled={!canManageWorkflows}
                    checked={item.required ?? true}
                    onChange={(e) =>
                      setChecklist((prev) =>
                        prev.map((c, i) => (i === idx ? { ...c, required: e.target.checked } : c)),
                      )
                    }
                  />
                  <span>Required</span>
                </label>
                <button
                  type="button"
                  className="btn-icon btn-ghost"
                  style={{ color: "var(--status-red)" }}
                  disabled={!canManageWorkflows}
                  onClick={() => setChecklist((prev) => prev.filter((_, i) => i !== idx))}
                >
                  <Trash2 size={13} />
                </button>
              </div>
            ))}
          </div>

          <div
            style={{
              border: "1px solid var(--border-hairline)",
              borderRadius: "var(--radius-sm)",
              padding: 10,
              display: "flex",
              flexDirection: "column",
              gap: 8,
            }}
          >
            <div style={{ display: "flex", justifyContent: "space-between", alignItems: "center", gap: 8, flexWrap: "wrap" }}>
              <span style={{ fontWeight: 650, fontSize: "var(--text-sm)" }}>
                Required Artifacts ({requiredArtifacts.length})
              </span>
              {canManageWorkflows && (
                <div style={{ display: "inline-flex", gap: 6, alignItems: "center" }}>
                  <select
                    className="select"
                    aria-label="Add required artifact"
                    data-testid="wf-add-artifact-select"
                    value={artifactToAdd}
                    onChange={(e) => {
                      const val = e.target.value;
                      if (val && !requiredArtifacts.includes(val)) {
                        setRequiredArtifacts((prev) => [...prev, val]);
                      }
                      setArtifactToAdd("");
                    }}
                    style={{ minWidth: 190 }}
                  >
                    <option value="">+ Add required artifact…</option>
                    {REQUIRED_ARTIFACT_OPTIONS.filter((opt) => !requiredArtifacts.includes(opt.value)).map(
                      (opt) => (
                        <option key={opt.value} value={opt.value}>
                          {opt.label}
                        </option>
                      ),
                    )}
                  </select>
                </div>
              )}
            </div>
            {requiredArtifacts.length === 0 ? (
              <div style={{ fontSize: "var(--text-xs)", color: "var(--text-secondary)" }}>
                Change orders in this lane need no files before approval.
              </div>
            ) : (
              <div style={{ display: "flex", flexWrap: "wrap", gap: 6 }}>
                {requiredArtifacts.map((code) => (
                  <span
                    key={code}
                    className="badge badge-teal"
                    data-testid={`wf-artifact-chip-${code}`}
                    style={{ display: "inline-flex", alignItems: "center", gap: 5 }}
                  >
                    <span>{formatArtifactOptionLabel(code)}</span>
                    {canManageWorkflows && (
                      <button
                        type="button"
                        aria-label={`Remove ${formatArtifactOptionLabel(code)}`}
                        onClick={() =>
                          setRequiredArtifacts((prev) => prev.filter((item) => item !== code))
                        }
                        style={{
                          border: "none",
                          background: "transparent",
                          padding: 0,
                          color: "inherit",
                          cursor: "pointer",
                          display: "inline-flex",
                        }}
                      >
                        <X size={11} />
                      </button>
                    )}
                  </span>
                ))}
              </div>
            )}
          </div>
          </fieldset>
        </form>
      </div>
      </>
      )}
    </DrawerModal>
  );
}
