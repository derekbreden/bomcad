import { useServerStatus } from "../api/useServerStatus";
import React, { useEffect, useState } from "react";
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
  Flag,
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
  ShoppingBag,
  ShoppingCart,
  Wrench,
} from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import { useAttentionCounts } from "../state/attention";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { useShowSapCodes } from "../lib/preferences";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";
import {
  DESTINATIONS,
  type BomcadArea,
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
  "ops.purchasing": <ShoppingBag size={15} />,
  "ops.mes": <Wrench size={15} />,
  "ops.quality": <ShieldCheck size={15} />,
  "ops.sales": <ShoppingCart size={15} />,
  "ops.escalations": <Flag size={15} />,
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

const DEST_SAP_TCODE: Partial<Record<DestinationId, string>> = {
  "eng.parts": "CV03N",
  "eng.materials": "CS03",
  "eng.eco": "CC01",
  "ops.review": "VKM3",
  "ops.planning": "MD04",
  "ops.inventory": "MMBE",
  "ops.purchasing": "ME21N",
  "ops.mes": "CO01",
  "ops.quality": "QA32",
  "ops.sales": "VA01",
  "ops.master": "MM03",
  "books.money-in": "FBL5N",
  "books.money-out": "FBL1N",
  "books.reports": "FB50",
};

interface SidebarNavEntry {
  id: DestinationId;
  label: string;
  description: string;
  icon: React.ReactNode;
  tcode?: string;
  count: number;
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

export function Sidebar() {
  const hosted = useServerStatus(false).data?.hosted;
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
    hanaMeta,
    showAllWorkspaces,
    setShowAllWorkspaces,
  } = useAppState();

  const [showSapCodes] = useShowSapCodes();
  const attention = useAttentionCounts();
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

  const navEntriesFor = (targetArea: BomcadArea): SidebarNavEntry[] => {
    const primaryIds = new Set<DestinationId>(profileConfig.primaryDestinationsByArea[targetArea]);
    return DESTINATIONS.filter(
      (d) => d.area === targetArea && (primaryIds.has(d.id) || d.id === destination),
    ).map((dest) => ({
      id: dest.id,
      label: getDestinationDisplayLabel(dest.id, dest.label, activeTenantProfile, isLiveServerConnected),
      description: dest.description,
      icon: DEST_ICON[dest.id],
      tcode: DEST_SAP_TCODE[dest.id],
      count: attention[dest.id] ?? 0,
    }));
  };

  const otherAreas = AREA_META.filter((m) => {
    if (m.id === area) return false;
    if (isCalmBooksFirstLive) return false;
    return navEntriesFor(m.id).length > 0;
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

  const open = (id: DestinationId) => {
    navigate(id);
    if (isMobileViewport) setSidebarOpen(false);
  };

  const primaryNavEntries = navEntriesFor(area);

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
        {!hosted && (
          <button
            type="button"
            className="icon-btn"
            style={{ width: 22, height: 22, minWidth: 22, padding: 0, flexShrink: 0, opacity: 0.72 }}
            title="Add a company"
            aria-label="Add a company"
            onClick={() => setCreateTenantOpen(true)}
          >
            <Plus size={13} />
          </button>
        )}
      </div>

      {/* The SAP system a company's copy came from, for companies that have one. */}
      {hanaMeta.active && (
        <div className="sidebar-hana-strip">
          <span className="mono" data-testid="sidebar-hana-mandt">
            {hanaMeta.sourceSystem} · MANDT {hanaMeta.mandt}
          </span>
          <span data-testid="sidebar-pii-masked" className={hanaMeta.piiMasked ? undefined : "sidebar-hana-warn"}>
            {hanaMeta.piiMasked ? "Personal data masked" : "Personal data shown"}
          </span>
        </div>
      )}

      {/* Primary Destinations + Stripe Progressive Module Accordions */}
      <nav className="nav-scroll" aria-label={`${currentAreaMeta.label} destinations`}>
        {primaryNavEntries.map((entry) => {
          const active = entry.id === destination;
          return (
            <button
              key={entry.id}
              type="button"
              className={`nav-item${active ? " active" : ""}`}
              data-testid={`sidebar-${entry.id}`}
              aria-current={active ? "page" : undefined}
              onClick={() => open(entry.id)}
              title={entry.description}
            >
              {entry.icon}
              <span className="nav-item-text">{entry.label}</span>
              {showSapCodes && entry.tcode && (
                <span className="nav-tcode mono" data-testid={`sidebar-tcode-${entry.id}`}>
                  {entry.tcode}
                </span>
              )}
              {entry.count > 0 && (
                <span className="nav-count nav-count--warn" data-testid={`sidebar-count-${entry.id}`}>
                  {entry.count}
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
              const modEntries = navEntriesFor(mod.id);
              const moduleCount = modEntries.reduce((sum, entry) => sum + entry.count, 0);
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
                    {!isOpen && moduleCount > 0 && (
                      <span
                        className="nav-count nav-count--warn"
                        data-testid={`sidebar-module-count-${mod.id}`}
                      >
                        {moduleCount}
                      </span>
                    )}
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
                      {modEntries.map((entry) => (
                        <button
                          key={entry.id}
                          type="button"
                          className="nav-subitem"
                          data-testid={`sidebar-${entry.id}`}
                          onClick={() => open(entry.id)}
                          title={entry.description}
                        >
                          <span className="nav-item-text">{entry.label}</span>
                          {showSapCodes && entry.tcode && (
                            <span className="nav-tcode mono" data-testid={`sidebar-tcode-${entry.id}`}>
                              {entry.tcode}
                            </span>
                          )}
                          {entry.count > 0 && (
                            <span
                              className="nav-count nav-count--warn"
                              data-testid={`sidebar-count-${entry.id}`}
                            >
                              {entry.count}
                            </span>
                          )}
                        </button>
                      ))}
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
