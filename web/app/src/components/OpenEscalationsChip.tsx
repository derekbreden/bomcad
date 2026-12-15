import { useMemo } from "react";
import { useQuery } from "@tanstack/react-query";
import { bomcadApi } from "../api/client";
import { emitNavHints } from "../lib/navHints";
import { useAppState } from "../state/AppStateContext";

interface OpenEscalationsChipProps {
  departments?: string[];
  defaultFilterDepartment?: string;
  label?: string;
  className?: string;
}

export function OpenEscalationsChip({
  departments,
  defaultFilterDepartment,
  label,
  className,
}: OpenEscalationsChipProps) {
  const { activeTenant, activeCompany, isLiveServerConnected, navigate } = useAppState();

  const normalizedDepts = useMemo(
    () => (departments && departments.length > 0 ? departments.map((d) => d.trim().toLowerCase()) : null),
    [departments],
  );

  const escalationsQuery = useQuery({
    queryKey: ["hub-escalations-summary", activeTenant, activeCompany],
    queryFn: async () => {
      const res = await bomcadApi.listHubEscalations(activeTenant, {
        company: activeCompany,
        include_closed: false,
      });
      return res;
    },
    enabled: Boolean(isLiveServerConnected && activeTenant),
    staleTime: 20_000,
    retry: false,
  });

  const matchingCount = useMemo(() => {
    const raw = escalationsQuery.data as Record<string, unknown> | undefined;
    const list = raw && Array.isArray(raw.escalations) ? (raw.escalations as Array<Record<string, unknown>>) : [];
    return list.filter((item) => {
      const status = String(item.status ?? "open").toLowerCase();
      if (status === "resolved" || status === "closed") return false;
      if (!normalizedDepts) return true;
      const dept = String(item.department ?? "").trim().toLowerCase();
      return normalizedDepts.includes(dept);
    }).length;
  }, [escalationsQuery.data, normalizedDepts]);

  if (matchingCount <= 0) return null;

  const text =
    label ??
    `${matchingCount} open escalation${matchingCount === 1 ? "" : "s"}`;

  return (
    <button
      type="button"
      className={className ?? "btn btn-ghost btn-sm"}
      data-testid="open-escalations-chip"
      onClick={() => {
        if (!defaultFilterDepartment) {
          try {
            sessionStorage.removeItem("bomcad.sales.escalationDept");
          } catch {
            // ignore storage access issues
          }
        }
        emitNavHints({
          "bomcad.sales.tab": "escalations",
          ...(defaultFilterDepartment
            ? { "bomcad.sales.escalationDept": defaultFilterDepartment }
            : {}),
        });
        navigate("ops.sales");
      }}
      style={{
        display: "inline-flex",
        alignItems: "center",
        gap: 6,
        fontSize: 12,
        fontWeight: 500,
        color: "var(--warning, #b45309)",
        borderColor: "color-mix(in srgb, var(--warning, #d97706) 28%, var(--border-subtle))",
        background: "color-mix(in srgb, var(--warning, #d97706) 8%, var(--bg-surface))",
      }}
      title="Open Escalations Hub"
    >
      <span
        aria-hidden="true"
        style={{
          width: 6,
          height: 6,
          borderRadius: "50%",
          background: "var(--warning, #d97706)",
          flexShrink: 0,
        }}
      />
      <span>{text}</span>
    </button>
  );
}
