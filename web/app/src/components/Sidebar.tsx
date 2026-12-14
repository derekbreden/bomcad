import React, { useEffect, useState } from "react";
import { useQuery } from "@tanstack/react-query";
import {
  Activity,
  ArrowDownLeft,
  ArrowUpRight,
  BookOpen,
  Boxes,
  Box,
  CheckSquare,
  ChevronDown,
  ChevronRight,
  Cpu,
  Database,
  Eye,
  EyeOff,
  Factory,
  FileBarChart2,
  GitCompare,
  Inbox,
  Landmark,
  Layers,
  LayoutDashboard,
  Link2,
  Plus,
  Ruler,
  Scale,
  ShieldCheck,
  ShoppingCart,
  Wrench,
} from "lucide-react";
import { bomcadApi } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";
import {
  DESTINATIONS,
  type BomcadArea,
  type DestinationDef,
  type DestinationId,
} from "../types/domain";

const AREA_META: Array<{
  id: BomcadArea;
  label: string;
  icon: React.ReactNode;
}> = [
  { id: "engineering", label: "Engineering", icon: <Box size={15} /> },
  { id: "operations", label: "Operations", icon: <Factory size={15} /> },
  { id: "books", label: "Books", icon: <BookOpen size={15} /> },
];

const DEST_ICON: Record<DestinationId, React.ReactNode> = {
  "eng.parts": <Box size={15} />,
  "eng.cnc": <Cpu size={15} />,
  "eng.materials": <Layers size={15} />,
  "eng.fit": <Ruler size={15} />,
  "eng.eco": <GitCompare size={15} />,
  "ops.overview": <LayoutDashboard size={15} />,
  "ops.review": <Inbox size={15} />,
  "ops.planning": <Activity size={15} />,
  "ops.inventory": <Boxes size={15} />,
  "ops.mes": <Wrench size={15} />,
  "ops.quality": <ShieldCheck size={15} />,
  "ops.sales": <ShoppingCart size={15} />,
  "ops.issues": <CheckSquare size={15} />,
  "ops.master": <Database size={15} />,
  "ops.integrations": <Link2 size={15} />,
  "books.overview": <LayoutDashboard size={15} />,
  "books.money-in": <ArrowDownLeft size={15} />,
  "books.money-out": <ArrowUpRight size={15} />,
  "books.banking": <Landmark size={15} />,
  "books.reports": <FileBarChart2 size={15} />,
  "books.assets-tax": <Scale size={15} />,
};

interface SidebarProps {
  pendingReviewCount: number;
  cocBlockedCount: number;
  offlineQueuedCount: number;
  openQualityCount?: number;
}

function getCompanyInitials(name: string): string {
  const cleaned = name.replace(/\([^)]*\)/g, " ").trim();
  const parts = cleaned
    .split(/[\s._-]+/)
    .map((p) => p.replace(/[^a-zA-Z0-9]/g, ""))
    .filter(Boolean);
  if (parts.length === 0) return "B";
  if (parts.length === 1) return parts[0].slice(0, 2).toUpperCase();
  return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
}

export function Sidebar({
  pendingReviewCount,
  cocBlockedCount,
  offlineQueuedCount,
  openQualityCount,
}: SidebarProps) {
  const {
    area,
    destination,
    navigate,
    setSidebarOpen,
    tenants,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    setActiveTenant,
    setCreateTenantOpen,
    isLiveServerConnected,
    liveAuthenticated,
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
  } = useAppState();

  const [isMobileViewport, setIsMobileViewport] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth <= 780 : false,
  );
  const [expandedModules, setExpandedModules] = useState<Record<BomcadArea, boolean>>({
    engineering: false,
    operations: false,
    books: false,
  });

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onResize = () => setIsMobileViewport(window.innerWidth <= 780);
    window.addEventListener("resize", onResize);
    return () => window.removeEventListener("resize", onResize);
  }, []);

  const currentAreaMeta = AREA_META.find((a) => a.id === area) ?? AREA_META[0];
  const isOfflineHana = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);

  const profileConfig = getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isOfflineHana,
    showAllWorkspaces,
  });

  const baseProfileConfig = getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isOfflineHana,
    showAllWorkspaces: false,
  });

  const isCalmBooksFirstLive =
    profileConfig.isCalmBooksFirst && !showAllWorkspaces && isLiveServerConnected;
  const hasProfileHiddenRoutes = baseProfileConfig.hiddenByDefaultRoutes.length > 0;
  const activeCompany = activeTenantObj?.companies?.[0];
  const shouldLoadQualityCounts =
    openQualityCount === undefined && liveAuthenticated && !isCalmBooksFirstLive;

  const qualityNcrsQuery = useQuery({
    queryKey: ["quality-ncrs", activeTenant],
    queryFn: () => bomcadApi.listQualityNcrs(activeTenant, { company: activeCompany }),
    enabled: shouldLoadQualityCounts,
    staleTime: 30_000,
    retry: false,
  });

  const qualityCapasQuery = useQuery({
    queryKey: ["quality-capas", activeTenant],
    queryFn: () => bomcadApi.listQualityCapas(activeTenant, { company: activeCompany }),
    enabled: shouldLoadQualityCounts,
    staleTime: 30_000,
    retry: false,
  });

  const liveOpenNcrs = Array.isArray(qualityNcrsQuery.data?.ncrs)
    ? qualityNcrsQuery.data.ncrs.filter(
        (n) => String(n.status ?? "open").toLowerCase() !== "closed",
      ).length
    : 0;
  const liveOpenCapas = Array.isArray(qualityCapasQuery.data?.capas)
    ? qualityCapasQuery.data.capas.filter((c) => {
        const st = String(c.status ?? "open").toLowerCase();
        return !st.includes("closed") && !st.includes("verified");
      }).length
    : 0;
  const totalQualityAttentionCount = openQualityCount ?? (liveOpenNcrs + liveOpenCapas);
  void cocBlockedCount;

  const destinationsForArea = (targetArea: BomcadArea): DestinationDef[] => {
    const primaryIds = new Set<DestinationId>(profileConfig.primaryDestinationsByArea[targetArea]);
    return DESTINATIONS.filter(
      (d) => d.area === targetArea && (primaryIds.has(d.id) || d.id === destination),
    );
  };

  const primaryDestinations = destinationsForArea(area);
  const otherAreas = AREA_META.filter((m) => {
    if (m.id === area) return false;
    if (isCalmBooksFirstLive) return false;
    return destinationsForArea(m.id).length > 0;
  });

  const companyDisplayName = activeTenantObj?.legal_name || activeTenant || "Workspace";

  const handleScopeChange = (nextSlug: string) => {
    setActiveTenant(nextSlug);
    if (isLiveServerConnected && !showAllWorkspaces) {
      const nextTenant = tenants.find((t) => t.slug === nextSlug);
      if (nextTenant) {
        const nextCfg = getProfileConfig(nextTenant.business_profile, {
          isLive: true,
          hasHanaSandbox: Boolean(nextTenant.has_hana_sandbox),
          showAllWorkspaces: false,
        });
        if (nextCfg.hiddenByDefaultRoutes.includes(destination)) {
          navigate(nextCfg.defaultRoute);
        }
      }
    }
  };

  const renderBadgeCount = (destId: DestinationId): { text: string; tone?: "alert" | "warn" } | null => {
    if (destId === "ops.review" && pendingReviewCount > 0) {
      return { text: String(pendingReviewCount), tone: "warn" };
    }
    if (destId === "ops.quality" && totalQualityAttentionCount > 0) {
      return { text: String(totalQualityAttentionCount), tone: "warn" };
    }
    if (destId === "books.money-in" && offlineQueuedCount > 0) {
      return { text: `${offlineQueuedCount} q`, tone: "warn" };
    }
    return null;
  };

  const toggleModule = (mod: BomcadArea) => {
    setExpandedModules((prev) => ({ ...prev, [mod]: !prev[mod] }));
  };

  return (
    <aside className="sidebar" aria-label="Primary workspace navigation">
      {/* Borderless Stripe Company Switcher */}
      <div className="company-switcher-bar" style={{ padding: "0 6px 0 8px", gap: 2 }}>
        <div className="company-switcher-select-wrap" style={{ gap: 6, padding: "0 4px" }}>
          <span
            className="company-badge"
            aria-hidden="true"
            style={{ width: 20, height: 20, fontSize: 10 }}
          >
            {getCompanyInitials(companyDisplayName)}
          </span>
          <select
            className="company-switcher-native"
            aria-label="Company scope selector"
            title={companyDisplayName}
            style={{ paddingRight: 14 }}
            value={activeTenant}
            onChange={(e) => handleScopeChange(e.target.value)}
          >
            {tenants.map((t) => (
              <option key={t.slug} value={t.slug}>
                {t.legal_name ? t.legal_name : t.slug}
              </option>
            ))}
          </select>
          <span className="company-chevron" aria-hidden="true" style={{ right: 2 }}>
            <ChevronDown size={12} />
          </span>
        </div>
        <button
          type="button"
          className="icon-btn"
          style={{ width: 22, height: 22, minWidth: 22, padding: 0, flexShrink: 0, opacity: 0.72 }}
          title="New company"
          aria-label="Create Company or Tenant"
          onClick={() => setCreateTenantOpen(true)}
        >
          <Plus size={13} />
        </button>
      </div>

      {/* HANA Sandbox Context Pill — rendered ONLY when live/offline HANA sandbox is genuinely active */}
      {hanaMeta.active && (
        <div className="sidebar-hana-strip">
          <span className="badge badge-teal mono" data-testid="sidebar-hana-mandt">
            {hanaMeta.sourceSystem} · MANDT {hanaMeta.mandt}
          </span>
          <span
            className={`badge ${hanaMeta.piiMasked ? "badge-green" : "badge-orange"}`}
            data-testid="sidebar-pii-masked"
          >
            {hanaMeta.piiMasked ? "PII MASKED" : "PII UNMASKED"}
          </span>
        </div>
      )}

      {/* Primary Destinations + Stripe Progressive Module Accordions */}
      <nav className="nav-scroll" aria-label={`${currentAreaMeta.label} destinations`}>
        {primaryDestinations.map((dest) => {
          const active = dest.id === destination;
          const displayLabel = getDestinationDisplayLabel(
            dest.id,
            dest.label,
            activeTenantProfile,
            isLiveServerConnected,
          );
          const badge = renderBadgeCount(dest.id);

          return (
            <button
              key={dest.id}
              type="button"
              className={`nav-item${active ? " active" : ""}`}
              aria-current={active ? "page" : undefined}
              onClick={() => {
                navigate(dest.id);
                if (isMobileViewport) setSidebarOpen(false);
              }}
              title={dest.description}
            >
              {DEST_ICON[dest.id]}
              <span className="nav-item-text">{displayLabel}</span>
              {badge && (
                <span className={`nav-count${badge.tone ? ` nav-count--${badge.tone}` : ""}`}>
                  {badge.text}
                </span>
              )}
            </button>
          );
        })}

        {otherAreas.length > 0 && (
          <>
            <div className="nav-section-label">Modules</div>
            {otherAreas.map((mod) => {
              const isOpen = expandedModules[mod.id];
              const modDests = destinationsForArea(mod.id);
              return (
                <div key={mod.id} className="nav-accordion-group">
                  <button
                    type="button"
                    className="nav-accordion-btn"
                    data-testid={`sidebar-module-${mod.id}`}
                    aria-expanded={isOpen}
                    onClick={() => toggleModule(mod.id)}
                  >
                    <span className="nav-ico">{mod.icon}</span>
                    <span className="nav-item-text">{mod.label}</span>
                    <span className="acc-chev" aria-hidden="true">
                      {isOpen ? <ChevronDown size={13} /> : <ChevronRight size={13} />}
                    </span>
                  </button>
                  {isOpen && (
                    <div
                      className="nav-accordion-children open"
                      role="region"
                      aria-label={`${mod.label} destinations`}
                    >
                      {modDests.map((dest) => {
                        const displayLabel = getDestinationDisplayLabel(
                          dest.id,
                          dest.label,
                          activeTenantProfile,
                          isLiveServerConnected,
                        );
                        const badge = renderBadgeCount(dest.id);
                        return (
                          <button
                            key={dest.id}
                            type="button"
                            className="nav-subitem"
                            onClick={() => {
                              navigate(dest.id);
                              if (isMobileViewport) setSidebarOpen(false);
                            }}
                          >
                            <span className="nav-item-text">{displayLabel}</span>
                            {badge && (
                              <span
                                className={`nav-count${badge.tone ? ` nav-count--${badge.tone}` : ""}`}
                              >
                                {badge.text}
                              </span>
                            )}
                          </button>
                        );
                      })}
                    </div>
                  )}
                </div>
              );
            })}
          </>
        )}

        {hasProfileHiddenRoutes && (
          <div className="sidebar-expand-wrap">
            {isCalmBooksFirstLive ? (
              <button
                type="button"
                className="sidebar-calm-expand-link"
                data-testid="sidebar-show-eng-ops-link"
                aria-pressed={false}
                onClick={() => setShowAllWorkspaces(true)}
                title="Show Engineering, Planning, Inventory, and Work Orders"
              >
                <Eye size={13} />
                <span>More modules</span>
              </button>
            ) : (
              <button
                type="button"
                className="sidebar-calm-expand-link"
                data-testid="toggle-all-workspaces-btn"
                aria-pressed={showAllWorkspaces}
                onClick={() => setShowAllWorkspaces(!showAllWorkspaces)}
                title={
                  showAllWorkspaces
                    ? "Return to modules tailored for this business profile"
                    : "Reveal engineering, planning, and manufacturing modules"
                }
              >
                {showAllWorkspaces ? <EyeOff size={13} /> : <Eye size={13} />}
                <span>{showAllWorkspaces ? "Hide extra modules" : "More modules"}</span>
              </button>
            )}
          </div>
        )}
      </nav>
    </aside>
  );
}
