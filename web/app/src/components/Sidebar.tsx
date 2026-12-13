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
import {
  BUSINESS_PROFILE_META,
  DESTINATIONS,
  type BomcadArea,
  type BusinessProfile,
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
    setActiveTenant,
    setCreateTenantOpen,
    backendLive,
  } = useAppState();

  const currentAreaMeta = AREA_META.find((a) => a.id === area) ?? AREA_META[0];
  const areaDestinations = DESTINATIONS.filter((d) => d.area === area);
  const activeTenantObj = tenants.find((t) => t.slug === activeTenant) ?? tenants[0];
  const profileKey = (activeTenantObj?.business_profile ?? "smb_general") as BusinessProfile;
  const profileMeta = BUSINESS_PROFILE_META[profileKey];

  return (
    <aside className="sidebar" aria-label="Primary workspace navigation">
      {/* Level 1: Unified Area Switcher */}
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
            onChange={(e) => setActiveTenant(e.target.value)}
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
          <span>{profileMeta ? profileMeta.short : profileKey}</span>
        </div>
        {isHanaSandboxTenant(activeTenant) && (
          <div style={{ display: "flex", gap: 4, flexWrap: "wrap", marginTop: 2 }}>
            <span className="badge badge-teal mono" data-testid="sidebar-hana-mandt">
              BKQ · MANDT 100
            </span>
            <span className="badge badge-green" data-testid="sidebar-pii-masked">
              PII MASKED
            </span>
          </div>
        )}
      </div>

      {/* Level 3: Clean Area Destinations */}
      <nav className="sidebar-level3" aria-label={`${currentAreaMeta.label} destinations`}>
        <div className="nav-section-title">{currentAreaMeta.label}</div>
        {areaDestinations.map((dest) => {
          const active = dest.id === destination;
          let badge: { text: string; tone?: "alert" | "warn" } | null = null;
          if (dest.id === "ops.review" && pendingReviewCount > 0) {
            badge = { text: String(pendingReviewCount), tone: "warn" };
          } else if (dest.id === "ops.quality" && cocBlockedCount > 0) {
            badge = { text: `${cocBlockedCount} blocked`, tone: "alert" };
          } else if (dest.id === "ops.master") {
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
                <span>{dest.label}</span>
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
        })}
      </nav>

      {/* Subtle Vault Footer */}
      <div className="sidebar-footer">
        <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
          <span style={{ display: "inline-flex", alignItems: "center", gap: 5 }}>
            <CheckCircle2
              size={12}
              style={{ color: backendLive ? "var(--status-green)" : "var(--status-orange)" }}
            />
            {backendLive ? "SQLite WAL Live" : "Local Studio Preview"}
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
