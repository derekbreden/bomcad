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
import { bomcadApi } from "../api/client";
import { useAppState } from "../state/AppStateContext";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { BOMCAD_NAV_HINT_EVENT, emitNavHints } from "../lib/navHints";
import { useShowSapCodes } from "../lib/preferences";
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

const DEST_SAP_TCODE: Partial<Record<DestinationId, string>> = {
  "eng.parts": "CV03N",
  "eng.materials": "CS03",
  "eng.eco": "CC01",
  "ops.review": "VKM3",
  "ops.planning": "MD04",
  "ops.inventory": "MMBE",
  "ops.mes": "CO01",
  "ops.quality": "QA32",
  "ops.sales": "VA01",
  "ops.master": "MM03",
  "books.money-in": "FBL5N",
  "books.money-out": "FBL1N",
  "books.reports": "FB50",
};

type OpsShortcutKey = "purchasing" | "escalations";

interface SidebarNavEntry {
  key: string;
  label: string;
  description: string;
  icon: React.ReactNode;
  active: boolean;
  tcode?: string;
  badge: { text: string; tone?: "alert" | "warn"; testId?: string } | null;
  testId?: string;
  onSelect: () => void;
}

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

  const [showSapCodes] = useShowSapCodes();
  const [activeOpsShortcut, setActiveOpsShortcut] = useState<OpsShortcutKey | null>(null);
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

  useEffect(() => {
    setActiveOpsShortcut((prev) => {
      if (prev === "purchasing" && destination === "ops.inventory") return prev;
      if (prev === "escalations" && destination === "ops.sales") return prev;
      return null;
    });
  }, [destination]);

  useEffect(() => {
    if (typeof window === "undefined") return;
    const onNavHint = (evt: Event) => {
      const detail = (evt as CustomEvent<Record<string, string>>).detail;
      if (!detail || typeof detail !== "object") return;
      if (detail["bomcad.inventory.tab"] === "purchasing") {
        setActiveOpsShortcut("purchasing");
      } else if (detail["bomcad.inventory.tab"]) {
        setActiveOpsShortcut((prev) => (prev === "purchasing" ? null : prev));
      }
      if (detail["bomcad.sales.tab"] === "escalations") {
        setActiveOpsShortcut("escalations");
      } else if (detail["bomcad.sales.tab"]) {
        setActiveOpsShortcut((prev) => (prev === "escalations" ? null : prev));
      }
    };
    window.addEventListener(BOMCAD_NAV_HINT_EVENT, onNavHint);
    return () => window.removeEventListener(BOMCAD_NAV_HINT_EVENT, onNavHint);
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
  const shouldLoadAuxCounts = liveAuthenticated && !isCalmBooksFirstLive;
  const shouldLoadQualityCounts = openQualityCount === undefined && shouldLoadAuxCounts;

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

  const ecosQuery = useQuery({
    queryKey: ["ecm-ecos", activeTenant],
    queryFn: () => bomcadApi.listEcos(activeTenant, { company: activeCompany }),
    enabled: shouldLoadAuxCounts,
    staleTime: 30_000,
    retry: false,
  });

  const escalationsQuery = useQuery({
    queryKey: ["hub-escalations-summary", activeTenant, activeCompany],
    queryFn: () =>
      bomcadApi.listHubEscalations(activeTenant, {
        company: activeCompany,
        include_closed: false,
      }),
    enabled: shouldLoadAuxCounts,
    staleTime: 20_000,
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
  const pendingEcoCount = Array.isArray(ecosQuery.data?.ecos)
    ? ecosQuery.data.ecos.filter((eco) => {
        const st = String(eco.status ?? "").trim().toLowerCase();
        return (
          st === "in_review" ||
          st === "changes_requested" ||
          st === "pending_review" ||
          st === "pending_approval" ||
          st === "submitted"
        );
      }).length
    : 0;
  const openEscalationCount = (() => {
    const raw = escalationsQuery.data as Record<string, unknown> | undefined;
    const list =
      raw && Array.isArray(raw.escalations)
        ? (raw.escalations as Array<Record<string, unknown>>)
        : [];
    return list.filter((item) => {
      const st = String(item.status ?? "open").trim().toLowerCase();
      return st !== "resolved" && st !== "closed";
    }).length;
  })();
  void cocBlockedCount;

  const destinationsForArea = (targetArea: BomcadArea): DestinationDef[] => {
    const primaryIds = new Set<DestinationId>(profileConfig.primaryDestinationsByArea[targetArea]);
    return DESTINATIONS.filter(
      (d) => d.area === targetArea && (primaryIds.has(d.id) || d.id === destination),
    );
  };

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

  const renderBadgeCount = (
    destId: DestinationId,
  ): { text: string; tone?: "alert" | "warn"; testId?: string } | null => {
    if (destId === "eng.eco" && pendingEcoCount > 0) {
      return { text: String(pendingEcoCount), tone: "warn", testId: "sidebar-eco-badge" };
    }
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

  const buildNavEntries = (targetArea: BomcadArea): SidebarNavEntry[] => {
    const dests = destinationsForArea(targetArea);
    const items: SidebarNavEntry[] = [];

    for (const dest of dests) {
      const displayLabel = getDestinationDisplayLabel(
        dest.id,
        dest.label,
        activeTenantProfile,
        isLiveServerConnected,
      );
      const isActive =
        dest.id === destination &&
        !(dest.id === "ops.inventory" && activeOpsShortcut === "purchasing") &&
        !(dest.id === "ops.sales" && activeOpsShortcut === "escalations");

      items.push({
        key: dest.id,
        label: displayLabel,
        description: dest.description,
        icon: DEST_ICON[dest.id],
        active: isActive,
        tcode: DEST_SAP_TCODE[dest.id],
        badge: renderBadgeCount(dest.id),
        onSelect: () => {
          if (dest.id === "ops.inventory" && destination === "ops.inventory" && activeOpsShortcut === "purchasing") {
            emitNavHints({ "bomcad.inventory.tab": "shelf" });
          } else if (dest.id === "ops.sales" && destination === "ops.sales" && activeOpsShortcut === "escalations") {
            emitNavHints({ "bomcad.sales.tab": "orders" });
          }
          setActiveOpsShortcut(null);
          navigate(dest.id);
          if (isMobileViewport) setSidebarOpen(false);
        },
      });

      if (dest.id === "ops.inventory") {
        items.push({
          key: "ops.purchasing",
          testId: "sidebar-ops-purchasing",
          label: "Purchasing",
          description: "Purchase orders, supplier requisitions, and buyer queue",
          icon: <ShoppingBag size={15} />,
          active: destination === "ops.inventory" && activeOpsShortcut === "purchasing",
          tcode: "ME21N",
          badge: null,
          onSelect: () => {
            setActiveOpsShortcut("purchasing");
            emitNavHints({ "bomcad.inventory.tab": "purchasing" });
            navigate("ops.inventory");
            if (isMobileViewport) setSidebarOpen(false);
          },
        });
      }

      if (dest.id === "ops.sales") {
        items.push({
          key: "ops.escalations",
          testId: "sidebar-ops-escalations",
          label: "Escalations",
          description: "Cross-department holds, exceptions, and resolution hub",
          icon: <Flag size={15} />,
          active: destination === "ops.sales" && activeOpsShortcut === "escalations",
          badge:
            openEscalationCount > 0
              ? {
                  text: String(openEscalationCount),
                  tone: "warn",
                  testId: "sidebar-escalations-badge",
                }
              : null,
          onSelect: () => {
            setActiveOpsShortcut("escalations");
            try {
              sessionStorage.removeItem("bomcad.sales.escalationDept");
            } catch {
              // Ignore restricted storage contexts.
            }
            emitNavHints({ "bomcad.sales.tab": "escalations" });
            navigate("ops.sales");
            if (isMobileViewport) setSidebarOpen(false);
          },
        });
      }
    }

    return items;
  };

  const primaryNavEntries = buildNavEntries(area);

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
        {primaryNavEntries.map((entry) => (
          <button
            key={entry.key}
            type="button"
            className={`nav-item${entry.active ? " active" : ""}`}
            data-testid={entry.testId}
            aria-current={entry.active ? "page" : undefined}
            onClick={entry.onSelect}
            title={entry.description}
          >
            {entry.icon}
            <span className="nav-item-text">{entry.label}</span>
            {showSapCodes && entry.tcode && (
              <span className="nav-tcode mono" data-testid={`sidebar-tcode-${entry.key}`}>
                {entry.tcode}
              </span>
            )}
            {entry.badge && (
              <span
                className={`nav-count${entry.badge.tone ? ` nav-count--${entry.badge.tone}` : ""}`}
                data-testid={entry.badge.testId}
              >
                {entry.badge.text}
              </span>
            )}
          </button>
        ))}

        {otherAreas.length > 0 && (
          <>
            <div className="nav-section-label">Modules</div>
            {otherAreas.map((mod) => {
              const isOpen = expandedModules[mod.id];
              const modEntries = buildNavEntries(mod.id);
              const moduleBadgeCount =
                mod.id === "engineering" && pendingEcoCount > 0 ? pendingEcoCount : 0;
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
                    {moduleBadgeCount > 0 && (
                      <span
                        className="nav-count nav-count--warn"
                        data-testid={`sidebar-module-badge-${mod.id}`}
                        title={`${moduleBadgeCount} pending ECO review${moduleBadgeCount === 1 ? "" : "s"}`}
                      >
                        {moduleBadgeCount}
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
                          key={entry.key}
                          type="button"
                          className="nav-subitem"
                          data-testid={entry.testId}
                          onClick={entry.onSelect}
                          title={entry.description}
                        >
                          <span className="nav-item-text">{entry.label}</span>
                          {showSapCodes && entry.tcode && (
                            <span className="nav-tcode mono" data-testid={`sidebar-tcode-${entry.key}`}>
                              {entry.tcode}
                            </span>
                          )}
                          {entry.badge && (
                            <span
                              className={`nav-count${entry.badge.tone ? ` nav-count--${entry.badge.tone}` : ""}`}
                              data-testid={entry.badge.testId}
                            >
                              {entry.badge.text}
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
