import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../api/client";
import { DEMO_PROPOSALS } from "../data/demoWorkspace";
import { departmentsOf, holdsRole, isReadOnlyMember, type Department } from "../lib/permissions";
import type { DestinationId, EcoRecordDto } from "../types/domain";
import { useAppState, useCapabilities } from "./AppStateContext";

/** For each destination, how many records there wait on the signed-in member. */
export type AttentionCounts = Partial<Record<DestinationId, number>>;

const ECO_IN_REVIEW = new Set(["in_review", "pending_review", "pending_approval", "submitted"]);

/** An ECO raised by another department: from a sales order, an NCR or a CAPA. */
export function isIncomingEcoRequest(eco: EcoRecordDto): boolean {
  return Boolean(eco.sales_order_id || eco.source_ncr_id || eco.source_capa_id);
}

function ecoStatus(eco: EcoRecordDto): string {
  return String(eco.status ?? "").trim().toLowerCase();
}

/** An ECO waiting on a change control board member's sign-off. */
export function ecoAwaitsReview(eco: EcoRecordDto): boolean {
  return ECO_IN_REVIEW.has(ecoStatus(eco));
}

/** An ECO waiting on Engineering to write it: sent back, or raised by another department. */
export function ecoAwaitsEngineering(eco: EcoRecordDto): boolean {
  const status = ecoStatus(eco);
  return status === "changes_requested" || (status === "draft" && isIncomingEcoRequest(eco));
}

function isOpenStatus(raw: unknown, closedWords: string[]): boolean {
  const status = String(raw ?? "open").trim().toLowerCase();
  return !closedWords.some((word) => status.includes(word));
}

/**
 * One rule per destination for what waits on the signed-in member, read from the same queries
 * the destinations themselves show. A member sees counts only for work their role can act on.
 */
export function useAttentionCounts(): AttentionCounts {
  const { activeTenant, activeTenantObj, activeRoles, liveAuthenticated, isLiveServerConnected } =
    useAppState();
  const caps = useCapabilities();
  const company = activeTenantObj?.companies?.[0];
  const readOnly = isReadOnlyMember(caps, activeRoles);
  const departments = new Set<Department>(departmentsOf(caps));
  const live = liveAuthenticated && Boolean(activeTenant);

  const writesEcos = departments.has("engineering");
  const reviewsEcos = caps.is_admin || caps.can_review_eco || caps.can_approve_eco;
  const worksQuality = departments.has("quality");

  const proposalsQuery = useQuery({
    queryKey: ["proposals-badge", activeTenant],
    queryFn: () => bomcadApi.listProposals(activeTenant),
    enabled: live && !readOnly,
    retry: false,
  });
  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company }),
    enabled: live && (writesEcos || reviewsEcos),
    staleTime: 30_000,
    retry: false,
  });
  const ncrsQuery = useQuery({
    queryKey: ["quality-ncrs", activeTenant],
    queryFn: () => bomcadApi.listQualityNcrs(activeTenant, { company }),
    enabled: live && worksQuality,
    staleTime: 30_000,
    retry: false,
  });
  const capasQuery = useQuery({
    queryKey: ["quality-capas", activeTenant],
    queryFn: () => bomcadApi.listQualityCapas(activeTenant, { company }),
    enabled: live && worksQuality,
    staleTime: 30_000,
    retry: false,
  });
  const escalationsQuery = useQuery({
    queryKey: ["hub-escalations-summary", activeTenant, company],
    queryFn: () => bomcadApi.listHubEscalations(activeTenant, { company }),
    enabled: live && departments.size > 0 && !readOnly,
    staleTime: 20_000,
    retry: false,
  });

  const counts: AttentionCounts = {};

  if (!readOnly) {
    if (isLiveServerConnected) {
      const proposals = proposalsQuery.data?.proposals ?? [];
      counts["ops.review"] = proposals.filter((p) => {
        const status = String(p.status ?? "").toLowerCase();
        if (status !== "verified" && status !== "pending_approval") return false;
        const required = Array.isArray(p.required_roles) ? p.required_roles.map(String) : [];
        return required.length === 0 || required.some((role) => holdsRole(role, caps, activeRoles));
      }).length;
    } else {
      counts["ops.review"] = DEMO_PROPOSALS.filter((p) => p.status === "verified").length;
    }
  }

  if (writesEcos || reviewsEcos) {
    counts["eng.eco"] = (ecosQuery.data?.ecos ?? []).filter(
      (eco) => (reviewsEcos && ecoAwaitsReview(eco)) || (writesEcos && ecoAwaitsEngineering(eco)),
    ).length;
  }

  if (worksQuality) {
    const openNcrs = (ncrsQuery.data?.ncrs ?? []).filter((n) => isOpenStatus(n.status, ["closed"]));
    const openCapas = (capasQuery.data?.capas ?? []).filter((c) =>
      isOpenStatus(c.status, ["closed", "verified"]),
    );
    counts["ops.quality"] = openNcrs.length + openCapas.length;
  }

  if (!readOnly && departments.size > 0) {
    const raw = escalationsQuery.data as { escalations?: Array<Record<string, unknown>> } | undefined;
    counts["ops.escalations"] = (raw?.escalations ?? []).filter((item) => {
      if (!isOpenStatus(item.status, ["resolved", "closed"])) return false;
      const department = String(item.department ?? "").trim().toLowerCase() as Department;
      return departments.has(department);
    }).length;
  }

  return counts;
}
