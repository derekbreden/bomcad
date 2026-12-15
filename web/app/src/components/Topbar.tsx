import { useEffect, useRef, useState } from "react";
import {
  HardDrive,
  Moon,
  PanelLeft,
  PanelRight,
  Rows3,
  Search,
  Sun,
  Terminal,
  UserCheck,
} from "lucide-react";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { useShowDeveloperBar, useShowSapCodes } from "../lib/preferences";
import { getProfileConfig } from "../lib/profiles";
import type { OfflineSyncState } from "../offline/useOfflineSync";
import type { StreamStatus } from "../api/sse";

interface TopbarProps {
  offlineSync: OfflineSyncState;
  streamStatus: StreamStatus;
  isColdStartGate?: boolean;
  onOpenBackupRestore?: () => void;
}

export function getUserInitials(name?: string | null, email?: string | null): string {
  const raw = (name || email || "").trim();
  const base = name ? raw.replace(/\([^)]*\)/g, " ") : (raw.split("@")[0] ?? "");
  const parts = base
    .split(/[\s._-]+/)
    .map((part) => part.replace(/[^a-zA-Z]/g, ""))
    .filter(Boolean);
  if (parts.length >= 2) {
    return `${parts[0][0]}${parts[1][0]}`.toUpperCase();
  }
  if (parts.length === 1) {
    return parts[0][0].toUpperCase();
  }
  const fallback = raw.replace(/[^a-zA-Z]/g, "");
  return fallback ? fallback[0].toUpperCase() : "U";
}

export function Topbar({ isColdStartGate = false, onOpenBackupRestore }: TopbarProps) {
  const {
    theme,
    setTheme,
    density,
    setDensity,
    sidebarOpen,
    setSidebarOpen,
    inspectorOpen,
    setInspectorOpen,
    inspected,
    setCommandPaletteOpen,
    setAuthModalOpen,
    setAgentConnectOpen,
    authUser,
    activeTenant,
    activeTenantProfile,
    isLiveServerConnected,
    hanaMeta,
    showAllWorkspaces,
  } = useAppState();
  const caps = useCapabilities();
  const [showSapCodes, setShowSapCodes] = useShowSapCodes();
  const [showDeveloperBar, setShowDeveloperBar] = useShowDeveloperBar();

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

  const isBooksCalm = profileConfig.isCalmBooksFirst && !showAllWorkspaces;
  const canConnectAgents = caps.can_manage_agents && !isBooksCalm;
  const canBackupOrRestore =
    (caps.can_download_backup || caps.can_restore_backup) &&
    isLiveServerConnected &&
    Boolean(onOpenBackupRestore);

  return (
    <header className="topbar">
      <div className="topbar-left">
        {!isColdStartGate ? (
          <>
            <button
              type="button"
              className="icon-btn"
              aria-label="Toggle navigation sidebar"
              title="Toggle sidebar (⌃⌘S)"
              aria-pressed={sidebarOpen}
              onClick={() => setSidebarOpen((v) => !v)}
            >
              <PanelLeft size={15} />
            </button>

            <button
              type="button"
              className="global-search"
              onClick={() => setCommandPaletteOpen(true)}
              aria-label="Open Command Palette"
            >
              <Search size={14} />
              <span className="global-search-placeholder">Search</span>
              <span className="kbd-hint">⌘K</span>
            </button>
          </>
        ) : (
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
        )}
      </div>

      <div className="topbar-right">
        {/* Quiet Ghost Density Toggle (no boxed topbar pill) */}
        {!isColdStartGate && (
          <button
            type="button"
            className="icon-btn"
            data-testid="density-toggle-btn"
            aria-label={`Display density: ${density}`}
            title={
              density === "comfortable"
                ? "Density: Comfortable (click for Dense)"
                : "Density: Dense (click for Comfortable)"
            }
            onClick={() => setDensity(density === "comfortable" ? "dense" : "comfortable")}
            style={{ color: density === "dense" ? "var(--accent-ink)" : undefined }}
          >
            <Rows3 size={15} />
          </button>
        )}

        {/* Quiet Ghost Theme Toggle */}
        <button
          type="button"
          className="icon-btn"
          data-testid="theme-toggle-btn"
          aria-label={theme === "dark" ? "Switch to light theme" : "Switch to dark theme"}
          title={theme === "dark" ? "Switch to light theme" : "Switch to dark theme"}
          onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
        >
          {theme === "dark" ? <Sun size={15} /> : <Moon size={15} />}
        </button>

        {/* Quiet User Menu */}
        {!isColdStartGate && (
          <div className="topbar-menu-wrap" ref={userMenuRef}>
            <button
              type="button"
              className="user-btn"
              data-testid="topbar-user-menu-btn"
              aria-haspopup="menu"
              aria-expanded={userMenuOpen}
              onClick={() => setUserMenuOpen((v) => !v)}
              title={authUser ? `Signed in as ${authUser.email}` : "Account & workspace tools"}
            >
              <span className="user-avatar" aria-hidden="true">
                {getUserInitials(authUser?.display_name, authUser?.email)}
              </span>
              <span className="user-btn-name">{authUser ? authUser.display_name : "Account"}</span>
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
                  <UserCheck size={14} />
                  <span>{authUser ? "Account & access" : "Sign in"}</span>
                </button>
                <div className="topbar-menu-divider" />
                <button
                  type="button"
                  role="menuitem"
                  className="topbar-menu-item"
                  onClick={() => {
                    setTheme(theme === "dark" ? "light" : "dark");
                    setUserMenuOpen(false);
                  }}
                >
                  {theme === "dark" ? <Sun size={14} /> : <Moon size={14} />}
                  <span>{theme === "dark" ? "Light appearance" : "Dark appearance"}</span>
                </button>
                <button
                  type="button"
                  role="menuitem"
                  className="topbar-menu-item"
                  onClick={() => {
                    setDensity(density === "comfortable" ? "dense" : "comfortable");
                    setUserMenuOpen(false);
                  }}
                >
                  <span>{density === "comfortable" ? "Dense layout" : "Comfortable layout"}</span>
                </button>
                <button
                  type="button"
                  role="switch"
                  aria-checked={showSapCodes}
                  className="topbar-menu-item topbar-menu-switch"
                  data-testid="toggle-show-sap-codes"
                  onClick={() => setShowSapCodes(!showSapCodes)}
                >
                  <span className="topbar-menu-switch-label">Show SAP transaction codes</span>
                  <span
                    className={`topbar-switch-track${showSapCodes ? " is-on" : ""}`}
                    aria-hidden="true"
                  >
                    <span className="topbar-switch-thumb" />
                  </span>
                </button>
                {canBackupOrRestore && (
                  <>
                    <div className="topbar-menu-divider" />
                    <button
                      type="button"
                      role="menuitem"
                      className="topbar-menu-item"
                      data-testid="topbar-user-menu-backup-restore"
                      onClick={() => {
                        setUserMenuOpen(false);
                        onOpenBackupRestore?.();
                      }}
                    >
                      <HardDrive size={14} />
                      <span>Backup &amp; Restore</span>
                    </button>
                  </>
                )}
                {canConnectAgents && (
                  <>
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
                      <Terminal size={14} style={{ color: "var(--accent-ink)" }} />
                      <span>Connect AI agent (MCP)</span>
                    </button>
                    <button
                      type="button"
                      role="switch"
                      aria-checked={showDeveloperBar}
                      className="topbar-menu-item topbar-menu-switch"
                      data-testid="toggle-show-developer-bar"
                      onClick={() => setShowDeveloperBar(!showDeveloperBar)}
                    >
                      <span className="topbar-menu-switch-label">Show developer bar</span>
                      <span
                        className={`topbar-switch-track${showDeveloperBar ? " is-on" : ""}`}
                        aria-hidden="true"
                      >
                        <span className="topbar-switch-thumb" />
                      </span>
                    </button>
                  </>
                )}
              </div>
            )}
          </div>
        )}

        {/* Contextual Inspector Trigger — only visible when a record is active or inspector is open */}
        {!isColdStartGate && (inspected || inspectorOpen) && (
          <button
            type="button"
            className="icon-btn"
            aria-label="Toggle Properties Inspector"
            aria-pressed={inspectorOpen}
            title="Details drawer (⌥⌘I)"
            onClick={() => setInspectorOpen((v) => !v)}
            style={{ color: inspectorOpen ? "var(--accent-ink)" : undefined }}
          >
            <PanelRight size={15} />
          </button>
        )}
      </div>
    </header>
  );
}
