import { useQuery } from "@tanstack/react-query";
import { CheckCircle2 } from "lucide-react";
import { bomcadApi, formatApiError } from "../../api/client";
import { useQueryErrorToast } from "../../api/useQueryErrorToast";
import {
  DEMO_CM25_GANTT,
  DEMO_MD04_ROWS,
  DEMO_QUALITY_CERTS,
} from "../../data/demoWorkspace";
import { formatEnumLabel, formatStatusLabel } from "../../lib/enumLabels";
import { countOf } from "../../lib/format";
import { emitNavHints } from "../../lib/navHints";
import { departmentsOf } from "../../lib/permissions";
import { useAppState, useCapabilities } from "../../state/AppStateContext";
import { useAttentionCounts } from "../../state/attention";
import { DESTINATIONS, type DestinationId } from "../../types/domain";

const VALID_DESTINATION_IDS = new Set<string>(DESTINATIONS.map((d) => d.id));

function asDestinationId(raw: string | undefined): DestinationId | null {
  if (!raw) return null;
  return VALID_DESTINATION_IDS.has(raw) ? (raw as DestinationId) : null;
}

const NON_MFG_PROFILES = new Set(["ag_farm", "local_service", "smb_general"]);

/** Server alert text names SAP transactions; the person reads the screens that do that work. */
function stripSapTcodes(text: string): string {
  return text
    .replace(
      /\s*\((?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO|MMSTA|EKBE|EORD|AENR|DATUV|541\/543)(?:\s*\/\s*(?:MD04|MD07|CM25|COHV|CO01|CO02|CO27|ME51N|ME21N|VA01|MM01|MM02|CS02|CA02|MIGO|MMSTA|EKBE|EORD|AENR|DATUV|541\/543))*\)/gi,
      "",
    )
    .replace(/\b(?:MD07|MD04)\b/g, "Planning")
    .replace(/\bCM25\b/g, "Capacity Schedule")
    .replace(/\bCOHV\b/g, "Work Orders")
    .replace(/\bME51N\b/g, "Purchase Requisition")
    .replace(/\bVA01\b/g, "Sales Order")
    .replace(/\bEKBE\b/g, "Procurement History")
    .replace(/\bEORD\b/g, "Source List")
    .replace(/\bMMSTA\b/g, "Material Status")
    .replace(/\s{2,}/g, " ")
    .trim();
}

interface AttentionRow {
  id: string;
  severity: "err" | "warn";
  severityLabel: string;
  area: string;
  title: string;
  detail: string;
  destination: DestinationId | null;
  actionLabel: string;
}

const SETUP_STEPS: Array<{
  title: string;
  detail: string;
  actions: Array<{ label: string; destination: DestinationId; testId: string; primary?: boolean }>;
}> = [
  {
    title: "Add your parts, BOMs, and opening stock",
    detail: "Define parts and work centers in Master Data, or receive opening inventory onto the shelf.",
    actions: [
      { label: "Add parts & BOMs", destination: "ops.master", testId: "ops-setup-parts-btn", primary: true },
      { label: "Receive opening stock", destination: "ops.inventory", testId: "ops-setup-stock-btn" },
    ],
  },
  {
    title: "Create your first quote or sales order",
    detail: "Quote a customer job, confirm an order, and check part availability before committing a ship date.",
    actions: [{ label: "Open Sales & Orders", destination: "ops.sales", testId: "ops-setup-sales-btn" }],
  },
  {
    title: "Release a work order to the shop floor",
    detail: "Kit components from stock, clock setup and run time, and track actual job costs as parts ship.",
    actions: [{ label: "Open Work Orders", destination: "ops.mes", testId: "ops-setup-mes-btn" }],
  },
];

export function OpsOverviewView() {
  const {
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    liveAuthenticated,
    navigate,
  } = useAppState();
  const attention = useAttentionCounts();
  const departments = new Set(departmentsOf(useCapabilities()));
  const isNonMfg = NON_MFG_PROFILES.has(activeTenantProfile);

  const overviewQuery = useQuery({
    queryKey: ["overview", activeTenant, "operations"],
    queryFn: () => bomcadApi.getOverview(activeTenant, { area: "operations" }),
    enabled: liveAuthenticated,
    retry: false,
  });
  useQueryErrorToast("the operations overview", overviewQuery.error, liveAuthenticated);

  const companiesQuery = useQuery({
    queryKey: ["master", activeTenant, "companies"],
    queryFn: () => bomcadApi.listMaster(activeTenant, "companies", { include_archived: false }),
    enabled: liveAuthenticated && !activeTenantObj?.legal_name?.trim(),
    retry: false,
  });
  const firstCompany = companiesQuery.data?.items?.find((c) => !c.archived)?.data as
    | Record<string, unknown>
    | undefined;
  const workspaceName =
    activeTenantObj?.legal_name?.trim() ||
    String(firstCompany?.legal_name ?? firstCompany?.name ?? "").trim() ||
    "this company";

  const live = overviewQuery.data;
  const overviewErr = overviewQuery.isError ? formatApiError(overviewQuery.error) : null;
  const liveAlerts = Array.isArray(live?.alerts) ? live.alerts : [];
  const maintenance = live?.maintenance as
    | { active_breakdowns_count?: number; active_breakdowns?: number }
    | undefined;

  const blockedCoc = isLiveServerConnected
    ? Number(live?.quality?.coc_blocked_count ?? live?.coc_blocked_count ?? 0)
    : DEMO_QUALITY_CERTS.filter((c) => c.cocStatus === "COC_EVIDENCE_MISSING").length;
  const planningExceptions = isLiveServerConnected
    ? Number(live?.mrp?.md07_exceptions ?? live?.md07_exceptions ?? live?.shortages ?? 0)
    : DEMO_MD04_ROWS.filter((r) => r.exception !== null).length;
  const breakdowns = isLiveServerConnected
    ? Number(
        maintenance?.active_breakdowns_count ??
          maintenance?.active_breakdowns ??
          (live as { active_breakdowns?: number } | undefined)?.active_breakdowns ??
          live?.pm_outages ??
          0,
      )
    : DEMO_CM25_GANTT.flatMap((w) => w.bars).filter((b) => b.kind === "pm-outage").length;
  const remnantCount = Number(live?.inventory?.remnant_count ?? live?.remnant_count ?? 0);

  const masterCounts =
    live && typeof live.master_counts === "object" && live.master_counts !== null
      ? (live.master_counts as Record<string, unknown>)
      : {};
  const operationsRecordCount = [
    "item",
    "bom",
    "work_order",
    "sales_order",
    "quote_estimate",
    "purchase_order",
    "purchase_requisition",
    "planned_order",
  ].reduce((sum, key) => sum + Number(masterCounts[key] ?? 0), 0);

  const approvals = attention["ops.review"] ?? 0;
  const escalations = attention["ops.escalations"] ?? 0;
  const engineeringChanges = attention["eng.eco"] ?? 0;

  const openAttention = (row: AttentionRow) => {
    if (row.id === "coc-holds") emitNavHints({ "bomcad.quality.tab": "certs" });
    if (row.destination) navigate(row.destination);
  };

  const rows: AttentionRow[] = [];
  if (liveAlerts.length > 0) {
    liveAlerts.forEach((alert, idx) => {
      const severity = String(alert.severity ?? "warning").toLowerCase();
      const isErr = severity === "error" || severity === "critical";
      rows.push({
        id: String(alert.id ?? `alert-${idx}`),
        severity: isErr ? "err" : "warn",
        severityLabel: isErr ? "Action required" : formatStatusLabel(severity),
        area: alert.destination ? formatEnumLabel(alert.destination.replace(/^ops\./, "")) : "Operations",
        title: stripSapTcodes(alert.title),
        detail: alert.detail ? stripSapTcodes(alert.detail) : "",
        destination: asDestinationId(alert.destination),
        actionLabel: "Open",
      });
    });
  } else if (!isNonMfg) {
    if (blockedCoc > 0 && departments.has("quality")) {
      rows.push({
        id: "coc-holds",
        severity: "err",
        severityLabel: "Blocked",
        area: "Quality",
        title: `${countOf(blockedCoc, "certificate of conformance", "certificates of conformance")} blocked`,
        detail: "",
        destination: "ops.quality",
        actionLabel: "Inspect",
      });
    }
    if (breakdowns > 0 && departments.has("operations")) {
      rows.push({
        id: "breakdowns",
        severity: "warn",
        severityLabel: "Outage",
        area: "Capacity",
        title: `${countOf(breakdowns, "work center")} down for maintenance`,
        detail: "See which work orders moved on the capacity schedule.",
        destination: "ops.planning",
        actionLabel: "View schedule",
      });
    }
    if (planningExceptions > 0 && departments.has("operations")) {
      rows.push({
        id: "planning-exceptions",
        severity: "warn",
        severityLabel: "Shortage",
        area: "Planning",
        title: countOf(planningExceptions, "planning exception"),
        detail: "Material shortages and reschedule recommendations.",
        destination: "ops.planning",
        actionLabel: "Review",
      });
    }
  }
  if (engineeringChanges > 0) {
    rows.push({
      id: "engineering-changes",
      severity: "warn",
      severityLabel: "Waiting",
      area: "Engineering",
      title: `${countOf(engineeringChanges, "engineering change")} waiting for engineering`,
      detail: "Requests from sales and quality, changes in review, and changes sent back.",
      destination: "eng.eco",
      actionLabel: "Open",
    });
  }
  if (escalations > 0) {
    rows.push({
      id: "escalations",
      severity: "warn",
      severityLabel: "Escalation",
      area: "Escalations",
      title: `${countOf(escalations, "escalation")} for your department`,
      detail: "Holds and questions other teams routed to you.",
      destination: "ops.escalations",
      actionLabel: "Open",
    });
  }
  if (approvals > 0) {
    rows.push({
      id: "approvals",
      severity: "warn",
      severityLabel: "Waiting",
      area: "Approvals",
      title: `${countOf(approvals, "request")} waiting for your approval`,
      detail: "Approve or reject before they post.",
      destination: "ops.review",
      actionLabel: "Review",
    });
  }
  rows.sort((a, b) => (a.severity === b.severity ? 0 : a.severity === "err" ? -1 : 1));

  const isLoading = isLiveServerConnected && liveAuthenticated && overviewQuery.isLoading;
  const isBlankCompany =
    isLiveServerConnected &&
    liveAuthenticated &&
    !overviewQuery.isLoading &&
    !overviewErr &&
    !isNonMfg &&
    rows.length === 0 &&
    operationsRecordCount === 0 &&
    remnantCount === 0;

  return (
    <>
      <div className="page-header">
        <div className="page-header-left">
          <h1 className="page-title">Operations overview</h1>
        </div>
      </div>

      {isBlankCompany ? (
        <div className="card" data-testid="ops-overview-empty">
          <div className="card-header">
            <h2 className="card-title">Set up {workspaceName}</h2>
          </div>
          <ol className="setup-steps">
            {SETUP_STEPS.map((step, idx) => (
              <li key={step.title} className="setup-step">
                <span className="setup-step-number num" aria-hidden="true">
                  {idx + 1}
                </span>
                <div className="setup-step-text">
                  <div className="setup-step-title">{step.title}</div>
                  <div className="setup-step-detail">{step.detail}</div>
                </div>
                <div className="setup-step-actions">
                  {step.actions.map((action) => (
                    <button
                      key={action.testId}
                      type="button"
                      className={`btn${action.primary ? " btn-primary" : ""}`}
                      data-testid={action.testId}
                      onClick={() => navigate(action.destination)}
                    >
                      {action.label}
                    </button>
                  ))}
                </div>
              </li>
            ))}
          </ol>
        </div>
      ) : (
        <div className="card" data-testid="ops-overview-attention">
          <div className="card-header">
            <h2 className="card-title">Needs attention</h2>
          </div>
          {isLiveServerConnected && !liveAuthenticated ? (
            <div className="card-body cell-secondary">Sign in to see what needs attention.</div>
          ) : isLoading ? (
            <div className="card-body cell-muted">Loading…</div>
          ) : overviewErr ? (
            <div className="card-body">
              <div className="issue-row">
                <div className="issue-head">
                  <span>Could not load the overview ({overviewErr.title})</span>
                </div>
                <div className="issue-desc">{overviewErr.message}</div>
                <div className="issue-acts">
                  <button type="button" className="btn-link" onClick={() => void overviewQuery.refetch()}>
                    Try again
                  </button>
                </div>
              </div>
            </div>
          ) : rows.length === 0 ? (
            <div
              className="card-body"
              style={{ display: "flex", alignItems: "center", gap: 8, color: "var(--ink-secondary)" }}
            >
              <CheckCircle2 size={15} style={{ color: "var(--ok-dot)", flexShrink: 0 }} />
              <span>Nothing needs attention in {workspaceName.replace(/\.+$/, "")}.</span>
            </div>
          ) : (
            <ul className="attention-list">
              {rows.map((row) => (
                <li
                  key={row.id}
                  className="attention-item"
                  data-testid={`ops-attention-${row.id}`}
                  onClick={() => {
                    openAttention(row);
                  }}
                >
                  <span className={`status-signal ${row.severity}`}>
                    <span className="dot" />
                    <span>{row.severityLabel}</span>
                  </span>
                  <div className="attention-text">
                    <div className="attention-title">{row.title}</div>
                    <div className="attention-detail">
                      {row.area}
                      {row.detail ? ` · ${row.detail}` : ""}
                    </div>
                  </div>
                  {row.destination && (
                    <button
                      type="button"
                      className="btn"
                      onClick={(e) => {
                        e.stopPropagation();
                        openAttention(row);
                      }}
                    >
                      {row.actionLabel}
                    </button>
                  )}
                </li>
              ))}
            </ul>
          )}
        </div>
      )}
    </>
  );
}
