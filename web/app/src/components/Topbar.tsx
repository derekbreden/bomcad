import {
  Building2,
  ChevronRight,
  CloudOff,
  Columns2,
  Moon,
  PanelLeft,
  PanelRight,
  RefreshCw,
  Rows3,
  Search,
  Sun,
  UserCheck,
  Wifi,
} from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";
import { DESTINATIONS } from "../types/domain";
import type { OfflineSyncState } from "../offline/useOfflineSync";
import type { StreamStatus } from "../api/sse";

interface TopbarProps {
  offlineSync: OfflineSyncState;
  streamStatus: StreamStatus;
}

export function Topbar({ offlineSync, streamStatus }: TopbarProps) {
  const {
    area,
    destination,
    theme,
    setTheme,
    density,
    setDensity,
    sidebarOpen,
    setSidebarOpen,
    inspectorOpen,
    setInspectorOpen,
    setCommandPaletteOpen,
    setCreateTenantOpen,
    setAuthModalOpen,
    authUser,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    hanaMeta,
    pushToast,
  } = useAppState();

  const destMeta = DESTINATIONS.find((d) => d.id === destination);
  const destLabel = destMeta
    ? getDestinationDisplayLabel(destMeta.id, destMeta.shortLabel, activeTenantProfile, isLiveServerConnected)
    : destination;
  const profileConfig = getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
  });
  const tenantDisplayName = activeTenantObj?.legal_name || activeTenant;
  const queuedCount = offlineSync.queued.length;

  const handleManualSync = async () => {
    const res = await offlineSync.flushNow();
    pushToast({
      tone: res.failed === 0 ? "ok" : "warn",
      title: `Offline sync: ${res.flushed} synced, ${res.remaining} queued`,
      detail: res.errors[0]?.message,
    });
  };

  return (
    <header className="topbar">
      <div className="topbar-left">
        <button
          type="button"
          className="btn btn-icon btn-ghost"
          aria-label="Toggle navigation sidebar"
          title="Toggle Sidebar (⌃⌘S)"
          onClick={() => setSidebarOpen((v) => !v)}
          style={{ color: sidebarOpen ? "var(--accent)" : "var(--text-secondary)" }}
        >
          <PanelLeft size={16} />
        </button>

        <div className="brand-mark">
          <span className="brand-dot" aria-hidden="true">
            <svg width="14" height="14" viewBox="0 0 24 24" fill="none">
              <path
                d="M12 2.5L21 7.75V18.25L12 23.5L3 18.25V7.75L12 2.5Z"
                stroke="#FCFDFD"
                strokeWidth="2.2"
                strokeLinejoin="round"
              />
              <path d="M12 2.5V13M12 13L21 7.75M12 13L3 7.75" stroke="#FFB224" strokeWidth="2" />
            </svg>
          </span>
          <span>Bomcad</span>
        </div>

        <button
          type="button"
          className="btn btn-ghost"
          data-testid="topbar-tenant-pill"
          aria-label={`Active workspace ${tenantDisplayName} (${profileConfig.shortLabel}) — create new company vault`}
          title={`${tenantDisplayName} · ${profileConfig.label} — click to create a new company vault`}
          onClick={() => setCreateTenantOpen(true)}
          style={{
            padding: "3px 7px",
            gap: 6,
            border: "1px solid var(--border-hairline)",
            background: "var(--bg-card)",
            maxWidth: 260,
            minWidth: 0,
          }}
        >
          <Building2 size={12} style={{ color: "var(--accent)", flexShrink: 0 }} />
          <span
            style={{
              overflow: "hidden",
              textOverflow: "ellipsis",
              whiteSpace: "nowrap",
              fontSize: "var(--text-xs)",
              fontWeight: 600,
              color: "var(--text-primary)",
            }}
          >
            {tenantDisplayName}
          </span>
          <span className="badge badge-teal" data-testid="topbar-profile-pill">
            {profileConfig.shortLabel}
          </span>
        </button>

        <span className="breadcrumb-pill" aria-label="Current location">
          <ChevronRight size={13} />
          <span style={{ textTransform: "capitalize" }}>{area}</span>
          <ChevronRight size={13} />
          <strong style={{ color: "var(--text-primary)", fontWeight: 600 }}>{destLabel}</strong>
        </span>
      </div>

      <div className="topbar-center">
        <button
          type="button"
          className="cmd-trigger"
          onClick={() => setCommandPaletteOpen(true)}
          aria-label="Open Command Palette"
        >
          <span style={{ display: "inline-flex", alignItems: "center", gap: 7 }}>
            <Search size={13} />
            <span>Jump to view, part, invoice, or action…</span>
          </span>
          <span className="kbd">⌘K</span>
        </button>
      </div>

      <div className="topbar-right">
        {/* Honest Offline / Queued PWA Pill */}
        {!offlineSync.isOnline || queuedCount > 0 ? (
          <button
            type="button"
            className="badge badge-orange"
            data-testid="offline-status-badge"
            onClick={offlineSync.isOnline ? handleManualSync : undefined}
            title={
              offlineSync.isOnline
                ? "Click to flush queued IndexedDB field mutations now"
                : "Offline mode active — new service visits are safely saved in IndexedDB"
            }
            style={{ cursor: offlineSync.isOnline ? "pointer" : "default" }}
          >
            {offlineSync.isFlushing ? (
              <RefreshCw size={12} />
            ) : !offlineSync.isOnline ? (
              <CloudOff size={12} />
            ) : (
              <Wifi size={12} />
            )}
            <span className="num">
              {!offlineSync.isOnline
                ? `Offline · ${queuedCount} queued`
                : offlineSync.isFlushing
                  ? `Syncing · ${queuedCount} queued`
                  : `Sync Pending · ${queuedCount} queued`}
            </span>
          </button>
        ) : (
          <span
            className={`badge ${streamStatus === "live" ? "badge-green" : "badge-neutral"}`}
            title={
              streamStatus === "live"
                ? `Live SSE connected to /api/v2/tenants/${activeTenant}/stream`
                : "Online (local preview ready — sign in or start bomcad serve for live SSE)"
            }
          >
            <Wifi size={11} />
            <span>{streamStatus === "live" ? "Live SSE" : "Online"}</span>
          </span>
        )}

        {/* Density Segmented Switch: Comfortable | Dense */}
        <div className="segmented" role="group" aria-label="Display density">
          <button
            type="button"
            className={density === "comfortable" ? "active" : ""}
            onClick={() => setDensity("comfortable")}
            title="Comfortable density"
          >
            <Columns2 size={12} />
            <span>Comfortable</span>
          </button>
          <button
            type="button"
            className={density === "dense" ? "active" : ""}
            onClick={() => setDensity("dense")}
            title="Dense studio density"
          >
            <Rows3 size={12} />
            <span>Dense</span>
          </button>
        </div>

        {/* Theme Segmented Switch: Light | Dark */}
        <div className="segmented" role="group" aria-label="Color theme">
          <button
            type="button"
            className={theme === "light" ? "active" : ""}
            onClick={() => setTheme("light")}
            aria-label="Light theme"
            title="Light studio appearance"
          >
            <Sun size={12} />
            <span>Light</span>
          </button>
          <button
            type="button"
            className={theme === "dark" ? "active" : ""}
            onClick={() => setTheme("dark")}
            aria-label="Dark theme"
            title="Dark studio appearance"
          >
            <Moon size={12} />
            <span>Dark</span>
          </button>
        </div>

        {/* Auth Session */}
        <button
          type="button"
          className="btn"
          onClick={() => setAuthModalOpen(true)}
          title={authUser ? `Signed in as ${authUser.email}` : "Sign in or connect API token"}
        >
          <UserCheck size={13} />
          <span>{authUser ? authUser.display_name : "Sign In"}</span>
        </button>

        {/* Right-Side Properties Inspector Toggle */}
        <button
          type="button"
          className="btn btn-icon"
          aria-label="Toggle Properties Inspector"
          aria-pressed={inspectorOpen}
          title="Properties Inspector (⌥⌘I)"
          onClick={() => setInspectorOpen((v) => !v)}
          style={{
            color: inspectorOpen ? "var(--accent)" : "var(--text-secondary)",
            borderColor: inspectorOpen ? "var(--accent-border)" : undefined,
          }}
        >
          <PanelRight size={15} />
        </button>
      </div>
    </header>
  );
}
