import { useEffect, useRef, useState } from "react";
import {
  ChevronDown,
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
  Terminal,
  UserCheck,
  Wifi,
} from "lucide-react";
import { useAppState } from "../state/AppStateContext";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { getDestinationDisplayLabel, getProfileConfig } from "../lib/profiles";
import { DESTINATIONS } from "../types/domain";
import type { OfflineSyncState } from "../offline/useOfflineSync";
import type { StreamStatus } from "../api/sse";

interface TopbarProps {
  offlineSync: OfflineSyncState;
  streamStatus: StreamStatus;
  isColdStartGate?: boolean;
}

export function Topbar({ offlineSync, streamStatus, isColdStartGate = false }: TopbarProps) {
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
    setAuthModalOpen,
    setAgentConnectOpen,
    authUser,
    activeTenant,
    activeTenantProfile,
    isLiveServerConnected,
    hanaMeta,
    showAllWorkspaces,
    pushToast,
  } = useAppState();

  const [userMenuOpen, setUserMenuOpen] = useState(false);
  const userMenuRef = useRef<HTMLDivElement | null>(null);

  useEffect(() => {
    if (!userMenuOpen) return;
    const onPointerDown = (ev: MouseEvent) => {
      if (userMenuRef.current && !userMenuRef.current.contains(ev.target as Node)) {
        setUserMenuOpen(false);
      }
    };
    const onKeyDown = (ev: KeyboardEvent) => {
      if (ev.key === "Escape") setUserMenuOpen(false);
    };
    document.addEventListener("mousedown", onPointerDown);
    document.addEventListener("keydown", onKeyDown);
    return () => {
      document.removeEventListener("mousedown", onPointerDown);
      document.removeEventListener("keydown", onKeyDown);
    };
  }, [userMenuOpen]);

  const isOfflineHana = !isLiveServerConnected && isHanaSandboxTenant(activeTenant);
  const profileConfig = getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    isOfflineHanaTenant: isOfflineHana,
    showAllWorkspaces,
  });

  const destMeta = DESTINATIONS.find((d) => d.id === destination);
  const destLabel = destMeta
    ? getDestinationDisplayLabel(destMeta.id, destMeta.shortLabel, activeTenantProfile, isLiveServerConnected)
    : destination;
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
        {!isColdStartGate && (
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
        )}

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

        {!isColdStartGate && (
          <span className="breadcrumb-pill" aria-label="Current location">
            <ChevronRight size={13} style={{ flexShrink: 0 }} />
            <span style={{ textTransform: "capitalize" }}>{area}</span>
            <ChevronRight size={13} style={{ flexShrink: 0 }} />
            <strong style={{ color: "var(--text-primary)", fontWeight: 600 }}>{destLabel}</strong>
          </span>
        )}
      </div>

      {!isColdStartGate && (
        <div className="topbar-center">
          <button
            type="button"
            className="cmd-trigger"
            onClick={() => setCommandPaletteOpen(true)}
            aria-label="Open Command Palette"
          >
            <span
              style={{
                display: "inline-flex",
                alignItems: "center",
                gap: 7,
                minWidth: 0,
                overflow: "hidden",
              }}
            >
              <Search size={13} style={{ flexShrink: 0 }} />
              <span
                style={{
                  overflow: "hidden",
                  textOverflow: "ellipsis",
                  whiteSpace: "nowrap",
                }}
              >
                Jump to view, part, invoice, or action…
              </span>
            </span>
            <span className="kbd">⌘K</span>
          </button>
        </div>
      )}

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
                ? "Click to sync queued field updates now"
                : "Offline mode active — new field visits are saved locally until you reconnect"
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
            className={`badge ${
              streamStatus === "live" || isLiveServerConnected ? "badge-green" : "badge-neutral"
            }`}
            title={
              streamStatus === "live"
                ? "Live updates connected to your local Bomcad workspace"
                : isLiveServerConnected
                  ? "Connected to your local Bomcad workspace"
                  : "Local preview mode"
            }
          >
            <Wifi size={11} />
            <span>
              {streamStatus === "live"
                ? "Live"
                : isLiveServerConnected
                  ? "Connected"
                  : "Online"}
            </span>
          </span>
        )}

        {/* Connect External AI Agent (MCP) — shown directly on technical/all-module profiles */}
        {!isColdStartGate && profileConfig.showTopbarAgentsButton && (
          <button
            type="button"
            className="btn btn-ghost"
            data-testid="topbar-agents-btn"
            aria-label="Connect Agent"
            title="Connect Claude Code, Codex, Antigravity, or OpenCode via MCP"
            onClick={() => setAgentConnectOpen(true)}
            style={{ border: "1px solid var(--border-hairline)" }}
          >
            <Terminal size={13} style={{ color: "var(--accent)", flexShrink: 0 }} />
            <span>Agents</span>
          </button>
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

        {/* Auth Session / Calm User Menu */}
        {!isColdStartGate && !profileConfig.showTopbarAgentsButton ? (
          <div className="topbar-menu-wrap" ref={userMenuRef}>
            <button
              type="button"
              className="btn"
              data-testid="topbar-user-menu-btn"
              aria-haspopup="menu"
              aria-expanded={userMenuOpen}
              onClick={() => setUserMenuOpen((v) => !v)}
              title={authUser ? `Signed in as ${authUser.email}` : "Account & workspace tools"}
            >
              <UserCheck size={13} style={{ flexShrink: 0 }} />
              <span>{authUser ? authUser.display_name : "Sign In"}</span>
              <ChevronDown size={12} style={{ opacity: 0.7, flexShrink: 0 }} />
            </button>
            {userMenuOpen && (
              <div className="topbar-menu-popover" role="menu" data-testid="topbar-user-menu">
                {authUser && (
                  <div className="topbar-menu-header">
                    <div className="topbar-menu-header-name">{authUser.display_name}</div>
                    <div className="topbar-menu-header-email">{authUser.email}</div>
                  </div>
                )}
                <button
                  type="button"
                  role="menuitem"
                  className="topbar-menu-item"
                  onClick={() => {
                    setUserMenuOpen(false);
                    setAuthModalOpen(true);
                  }}
                >
                  <UserCheck size={13} style={{ flexShrink: 0 }} />
                  <span>{authUser ? "Account & Access" : "Sign In"}</span>
                </button>
                <div className="topbar-menu-divider" />
                <button
                  type="button"
                  role="menuitem"
                  className="topbar-menu-item"
                  data-testid="topbar-user-menu-agents"
                  onClick={() => {
                    setUserMenuOpen(false);
                    setAgentConnectOpen(true);
                  }}
                >
                  <Terminal size={13} style={{ color: "var(--accent)", flexShrink: 0 }} />
                  <span>Connect AI Agent (MCP)</span>
                </button>
              </div>
            )}
          </div>
        ) : (
          <button
            type="button"
            className="btn"
            onClick={() => setAuthModalOpen(true)}
            title={authUser ? `Signed in as ${authUser.email}` : "Sign in or connect access token"}
          >
            <UserCheck size={13} style={{ flexShrink: 0 }} />
            <span>{authUser ? authUser.display_name : "Sign In"}</span>
          </button>
        )}

        {/* Right-Side Properties Inspector Toggle */}
        {!isColdStartGate && (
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
        )}
      </div>
    </header>
  );
}
