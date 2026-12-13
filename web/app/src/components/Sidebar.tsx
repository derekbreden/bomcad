import React from "react";
import {
  Activity,
  ArrowDownLeft,
  ArrowUpRight,
  BookOpen,
  Boxes,
  Box,
  CheckCircle2,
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
  scopeLabel: string;
  shortcut: string;
  icon: React.ReactNode;
}> = [
  { id: "engineering", label: "Engineering", scopeLabel: "Project", shortcut: "⌃⌘1", icon: <Box size={14} /> },
  { id: "operations", label: "Operations", scopeLabel: "Workspace", shortcut: "⌃⌘2", icon: <Factory size={14} /> },
  { id: "books", label: "Books", scopeLabel: "Company", shortcut: "⌃⌘3", icon: <BookOpen size={14} /> },
];

const DEST_ICON: Record<DestinationId, React.ReactNode> = {
  "eng.parts": <Box size={14} />,
  "eng.cnc": <Cpu size={14} />,
  "eng.materials": <Layers size={14} />,
  "eng.fit": <Ruler size={14} />,
  "eng.eco": <GitCompare size={14} />,
  "ops.overview": <LayoutDashboard size={14} />,
  "ops.review": <Inbox size={14} />,
  "ops.planning": <Activity size={14} />,
  "ops.inventory": <Boxes size={14} />,
  "ops.mes": <Wrench size={14} />,
  "ops.quality": <ShieldCheck size={14} />,
  "ops.sales": <ShoppingCart size={14} />,
  "ops.master": <Database size={14} />,
  "ops.integrations": <Link2 size={14} />,
  "books.overview": <LayoutDashboard size={14} />,
  "books.money-in": <ArrowDownLeft size={14} />,
  "books.money-out": <ArrowUpRight size={14} />,
  "books.banking": <Landmark size={14} />,
  "books.reports": <FileBarChart2 size={14} />,
  "books.assets-tax": <Scale size={14} />,
};

interface SidebarProps {
  pendingReviewCount: number;
  cocBlockedCount: number;
  offlineQueuedCount: number;
}

export function Sidebar({ pendingReviewCount, cocBlockedCount, offlineQueuedCount }: SidebarProps) {
  const {
    area,
    setArea,
    destination,
    navigate,
    tenants,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    setActiveTenant,
    setCreateTenantOpen,
    isLiveServerConnected,
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
  } = useAppState();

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

  const primaryIds = new Set<DestinationId>(profileConfig.primaryDestinationsByArea[area]);
  const areaDestinations: DestinationDef[] = DESTINATIONS.filter(
    (d) => d.area === area && (primaryIds.has(d.id) || d.id === destination),
  );
  const hiddenCountInArea = profileConfig.secondaryDestinationsByArea[area].filter(
    (id) => id !== destination,
  ).length;
  const hasProfileHiddenRoutes = baseProfileConfig.hiddenByDefaultRoutes.length > 0;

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

  return (
    <aside className="sidebar" aria-label="Primary workspace navigation">
      {/* Level 1: Unified Area Switcher (All 3 areas always present) */}
      <div className="sidebar-level1">
        <div className="area-switcher" role="tablist" aria-label="Bomcad Areas">
          {AREA_META.map((item) => {
            const active = item.id === area;
            return (
              <button
                key={item.id}
                type="button"
                role="tab"
                aria-selected={active}
                title={`${item.label} (${item.shortcut})`}
                className={`area-btn${active ? " active" : ""}`}
                onClick={() => setArea(item.id)}
              >
                {item.icon}
                <span>{item.label}</span>
              </button>
            );
          })}
        </div>
      </div>

      {/* Level 2: Scope Selector (Project / Workspace / Company) */}
      <div className="sidebar-level2">
        <div className="scope-label-row">
          <span>{currentAreaMeta.scopeLabel}</span>
          <span className="mono">{activeTenantObj?.companies?.[0] ?? "US01"}</span>
        </div>
        <div className="scope-select-row">
          <select
            className="scope-select"
            aria-label={`${currentAreaMeta.scopeLabel} scope selector`}
            value={activeTenant}
            onChange={(e) => handleScopeChange(e.target.value)}
          >
            {tenants.map((t) => (
              <option key={t.slug} value={t.slug}>
                {t.legal_name ? `${t.legal_name}` : t.slug}
              </option>
            ))}
          </select>
          <button
            type="button"
            className="btn btn-icon"
            title="Create Company / Tenant"
            aria-label="Create Company or Tenant"
            onClick={() => setCreateTenantOpen(true)}
          >
            <Plus size={14} />
          </button>
        </div>
        <div className="scope-meta">
          <span className="mono" title="Tenant vault slug">
            {activeTenant}
          </span>
          <span>{profileConfig.shortLabel}</span>
        </div>
        {hanaMeta.active && (
          <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 2 }}>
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
      </div>

      {/* Level 3: Profile-Aware Area Destinations */}
      <nav className="sidebar-level3" aria-label={`${currentAreaMeta.label} destinations`}>
        <div className="nav-section-title">{currentAreaMeta.label}</div>
        {areaDestinations.length === 0 ? (
          <div
            style={{
              margin: "6px 4px",
              padding: "10px 10px",
              borderRadius: "var(--radius-sm)",
              border: "1px dashed var(--border-strong)",
              background: "var(--bg-card)",
              fontSize: "var(--text-xs)",
              color: "var(--text-secondary)",
              display: "flex",
              flexDirection: "column",
              gap: 6,
            }}
          >
            <div>
              {currentAreaMeta.label} workspaces are hidden by default for{" "}
              <strong>{profileConfig.shortLabel}</strong> vaults.
            </div>
            <button
              type="button"
              className="btn"
              style={{ width: "100%", fontSize: "var(--text-xs)" }}
              onClick={() => setShowAllWorkspaces(true)}
            >
              <Eye size={12} />
              <span>Show all workspaces</span>
            </button>
          </div>
        ) : (
          areaDestinations.map((dest) => {
            const active = dest.id === destination;
            const displayLabel = getDestinationDisplayLabel(
              dest.id,
              dest.label,
              activeTenantProfile,
              isLiveServerConnected,
            );
            let badge: { text: string; tone?: "alert" | "warn" } | null = null;
            if (dest.id === "ops.review" && pendingReviewCount > 0) {
              badge = { text: String(pendingReviewCount), tone: "warn" };
            } else if (dest.id === "ops.quality" && cocBlockedCount > 0) {
              badge = { text: `${cocBlockedCount} blocked`, tone: "alert" };
            } else if (dest.id === "ops.master" && profileConfig.showMasterCountBadge) {
              badge = { text: "21" };
            } else if (dest.id === "books.money-in" && offlineQueuedCount > 0) {
              badge = { text: `${offlineQueuedCount} q`, tone: "warn" };
            }

            return (
              <button
                key={dest.id}
                type="button"
                className={`nav-item${active ? " active" : ""}`}
                aria-current={active ? "page" : undefined}
                onClick={() => navigate(dest.id)}
                title={dest.description}
              >
                <span className="nav-item-label">
                  {DEST_ICON[dest.id]}
                  <span>{displayLabel}</span>
                </span>
                {badge ? (
                  <span className={`nav-badge${badge.tone ? ` ${badge.tone}` : ""}`}>
                    {badge.text}
                  </span>
                ) : dest.shortcut ? (
                  <span className="kbd" style={{ opacity: 0.7 }}>
                    {dest.shortcut}
                  </span>
                ) : null}
              </button>
            );
          })
        )}

        {hasProfileHiddenRoutes && (
          <div style={{ marginTop: "auto", paddingTop: 8 }}>
            <button
              type="button"
              className="nav-item"
              data-testid="toggle-all-workspaces-btn"
              aria-pressed={showAllWorkspaces}
              onClick={() => setShowAllWorkspaces(!showAllWorkspaces)}
              title={
                showAllWorkspaces
                  ? "Return to workspaces tailored for this business profile"
                  : "Reveal manufacturing, CAD, planning, and quality workspaces"
              }
              style={{
                border: "1px dashed var(--border-hairline)",
                fontSize: "var(--text-xs)",
                color: showAllWorkspaces ? "var(--accent)" : "var(--text-muted)",
              }}
            >
              <span className="nav-item-label">
                {showAllWorkspaces ? <EyeOff size={13} /> : <Eye size={13} />}
                <span>{showAllWorkspaces ? "Hide advanced workspaces" : "Show all workspaces"}</span>
              </span>
              {!showAllWorkspaces && (
                <span className="nav-badge">
                  +{hiddenCountInArea > 0 ? hiddenCountInArea : baseProfileConfig.hiddenByDefaultRoutes.length}
                </span>
              )}
            </button>
          </div>
        )}
      </nav>

      {/* Subtle Vault Footer */}
      <div className="sidebar-footer">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
            <CheckCircle2
              size={12}
              style={{ color: isLiveServerConnected ? "var(--status-green)" : "var(--status-orange)" }}
            />
            {isLiveServerConnected ? "SQLite WAL Live" : "Local Studio Preview"}
          </span>
          <span className="mono">v2.0</span>
        </div>
        <div style={{ display: "flex", justifyContent: "space-between", opacity: 0.85 }}>
          <span>Seq #{activeTenantObj?.last_seq ?? 0}</span>
          <span>⌃⌘1·2·3 · ⌘K</span>
        </div>
      </div>
    </aside>
  );
}
