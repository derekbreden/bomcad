import React, { useEffect, useState } from "react";
import {
  Activity,
  ArrowDownLeft,
  ArrowUpRight,
  BookOpen,
  Boxes,
  Box,
  Columns2,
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
  Moon,
  Plus,
  Rows3,
  Ruler,
  Scale,
  Search,
  ShieldCheck,
  ShoppingCart,
  Sun,
  Terminal,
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
    theme,
    setTheme,
    density,
    setDensity,
    setSidebarOpen,
    setCommandPaletteOpen,
    setAgentConnectOpen,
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

  const [isMobileViewport, setIsMobileViewport] = useState<boolean>(() =>
    typeof window !== "undefined" ? window.innerWidth <= 780 : false,
  );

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

  const primaryIds = new Set<DestinationId>(profileConfig.primaryDestinationsByArea[area]);
  const areaDestinations: DestinationDef[] = DESTINATIONS.filter(
    (d) => d.area === area && (primaryIds.has(d.id) || d.id === destination),
  );
  const hiddenCountInArea = profileConfig.secondaryDestinationsByArea[area].filter(
    (id) => id !== destination,
  ).length;
  const hasProfileHiddenRoutes = baseProfileConfig.hiddenByDefaultRoutes.length > 0;
  const isCalmBooksFirstLive =
    profileConfig.isCalmBooksFirst && !showAllWorkspaces && isLiveServerConnected;
  const visibleAreaMeta = isCalmBooksFirstLive
    ? AREA_META.filter(
        (item) =>
          profileConfig.primaryDestinationsByArea[item.id].length > 0 || item.id === area,
      )
    : AREA_META;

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
      {/* Level 1: Canonical Company Switcher at the very top */}
      <div className="sidebar-level2 sidebar-company-top">
        <div className="scope-label-row">
          <span>Company</span>
          {profileConfig.showCompanyCodeBadge && (
            <span className="mono" data-testid="sidebar-company-code">
              {activeTenantObj?.companies?.[0] ?? "US01"}
            </span>
          )}
        </div>
        <div className="scope-select-row">
          <select
            className="scope-select"
            aria-label="Company scope selector"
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
            title="New Company"
            aria-label="Create Company or Tenant"
            onClick={() => setCreateTenantOpen(true)}
          >
            <Plus size={14} />
          </button>
        </div>
        <div className="scope-meta">
          <span className="mono" title="Workspace ID">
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

      {/* Level 2: Area Switcher (omitted on calm Books-first workspaces when only 1 area is visible) */}
      {!(isCalmBooksFirstLive && visibleAreaMeta.length <= 1) && (
        <div className="sidebar-level1">
          <div
            className="area-switcher"
            role="tablist"
            aria-label="Bomcad Areas"
            style={{ gridTemplateColumns: `repeat(${visibleAreaMeta.length}, 1fr)` }}
          >
            {visibleAreaMeta.map((item) => {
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
      )}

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
              {currentAreaMeta.label} modules are tucked away by default for{" "}
              <strong>{profileConfig.shortLabel}</strong> workspaces.
            </div>
            <button
              type="button"
              className="btn"
              style={{ width: "100%", fontSize: "var(--text-xs)" }}
              onClick={() => setShowAllWorkspaces(true)}
            >
              <Eye size={12} />
              <span>More modules</span>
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
                onClick={() => {
                  navigate(dest.id);
                  if (isMobileViewport) setSidebarOpen(false);
                }}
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
          <div style={{ marginTop: "auto", paddingTop: 8, display: "flex", flexDirection: "column", gap: 4 }}>
            {isCalmBooksFirstLive ? (
              <button
                type="button"
                className="nav-item"
                data-testid="sidebar-show-eng-ops-link"
                aria-pressed={false}
                onClick={() => setShowAllWorkspaces(true)}
                title="Show Engineering, Planning, Inventory, and Work Orders"
                style={{
                  border: "1px dashed var(--border-hairline)",
                  fontSize: "var(--text-xs)",
                  color: "var(--text-muted)",
                }}
              >
                <span className="nav-item-label">
                  <Eye size={13} />
                  <span>Show Engineering &amp; Operations</span>
                </span>
                <span className="nav-badge">
                  +{baseProfileConfig.hiddenByDefaultRoutes.length}
                </span>
              </button>
            ) : (
              <button
                type="button"
                className="nav-item"
                data-testid="toggle-all-workspaces-btn"
                aria-pressed={showAllWorkspaces}
                onClick={() => setShowAllWorkspaces(!showAllWorkspaces)}
                title={
                  showAllWorkspaces
                    ? "Return to modules tailored for this business profile"
                    : "Reveal engineering, planning, and manufacturing modules"
                }
                style={{
                  border: "1px dashed var(--border-hairline)",
                  fontSize: "var(--text-xs)",
                  color: showAllWorkspaces ? "var(--accent)" : "var(--text-muted)",
                }}
              >
                <span className="nav-item-label">
                  {showAllWorkspaces ? <EyeOff size={13} /> : <Eye size={13} />}
                  <span>{showAllWorkspaces ? "Hide extra modules" : "More modules"}</span>
                </span>
                {!showAllWorkspaces && (
                  <span className="nav-badge">
                    +{hiddenCountInArea > 0 ? hiddenCountInArea : baseProfileConfig.hiddenByDefaultRoutes.length}
                  </span>
                )}
              </button>
            )}
          </div>
        )}
      </nav>

      {/* Mobile-only controls inside Sidebar drawer (Theme, Density, Search, Agents) */}
      {isMobileViewport && (
        <div className="sidebar-mobile-controls" data-testid="sidebar-mobile-controls">
          <div style={{ display: "flex", gap: 6 }}>
            <button
              type="button"
              className="btn"
              style={{ flex: 1 }}
              onClick={() => {
                setSidebarOpen(false);
                setCommandPaletteOpen(true);
              }}
            >
              <Search size={12} />
              <span>Search</span>
              <span className="kbd" style={{ marginLeft: "auto" }}>⌘K</span>
            </button>
            {profileConfig.showTopbarAgentsButton && (
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setSidebarOpen(false);
                  setAgentConnectOpen(true);
                }}
              >
                <Terminal size={12} style={{ color: "var(--accent)" }} />
                <span>Agents</span>
              </button>
            )}
          </div>

          <div style={{ display: "flex", gap: 6, flexWrap: "wrap" }}>
            <div className="segmented" role="group" aria-label="Mobile color theme" style={{ flex: 1 }}>
              <button
                type="button"
                style={{ flex: 1, justifyContent: "center" }}
                className={theme === "light" ? "active" : ""}
                onClick={() => setTheme("light")}
              >
                <Sun size={11} />
                <span>Light</span>
              </button>
              <button
                type="button"
                style={{ flex: 1, justifyContent: "center" }}
                className={theme === "dark" ? "active" : ""}
                onClick={() => setTheme("dark")}
              >
                <Moon size={11} />
                <span>Dark</span>
              </button>
            </div>

            <div className="segmented" role="group" aria-label="Mobile display density" style={{ flex: 1 }}>
              <button
                type="button"
                style={{ flex: 1, justifyContent: "center" }}
                className={density === "comfortable" ? "active" : ""}
                onClick={() => setDensity("comfortable")}
              >
                <Columns2 size={11} />
                <span>Comfy</span>
              </button>
              <button
                type="button"
                style={{ flex: 1, justifyContent: "center" }}
                className={density === "dense" ? "active" : ""}
                onClick={() => setDensity("dense")}
              >
                <Rows3 size={11} />
                <span>Dense</span>
              </button>
            </div>
          </div>
        </div>
      )}

      {/* Clean Plain-English Local Storage Status Footer */}
      <div className="sidebar-footer" data-testid="sidebar-connection-status">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between", gap: 6 }}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 6 }}>
            <span
              aria-hidden="true"
              style={{
                width: 7,
                height: 7,
                borderRadius: "50%",
                flexShrink: 0,
                background: isLiveServerConnected ? "var(--status-green)" : "var(--status-orange)",
              }}
            />
            <span>{isLiveServerConnected ? "Saved locally" : "Preview mode"}</span>
          </span>
          <span style={{ opacity: 0.85 }}>Open files · ⌘K</span>
        </div>
      </div>
    </aside>
  );
}
