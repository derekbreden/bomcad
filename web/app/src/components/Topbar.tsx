import { inBrowserSample, personalStockCompany } from "../lib/browserSample";
import { carriedWorkUnread } from "../lib/carriedWork";
import { sampleCompanies, sampleDownload, studioFor } from "../lib/studios";
import { subscribeYourStock, yourStock, yourStockNotice, yourStockStatus } from "../lib/yourStock";
import { useEffect, useRef, useState, useSyncExternalStore } from "react";
import { HardDrive, Info, Moon, PanelLeft, PanelRight, Rows3, Search, Sun, Terminal, User, UserCheck } from "lucide-react";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import { isHanaSandboxTenant } from "../data/hanaSandboxData";
import { useShowSapCodes } from "../lib/preferences";
import { Updates } from "./Updates";
import { isTauriRuntime } from "../api/client";
import { WriteToDerek } from "./WriteToDerek";
import { TeamMembersModal } from "../areas/engineering/TeamMembersModal";
import { AboutDialog } from "./AboutDialog";
import { memberAccess } from "../lib/memberRoles";
import { getProfileConfig } from "../lib/profiles";
import type { OfflineSyncState } from "../offline/useOfflineSync";
import type { StreamStatus } from "../api/sse";

function subscribeAddress(refresh: () => void) {
  const events = ["bomcad:sample-address", "hashchange", "popstate"];
  events.forEach(event => window.addEventListener(event, refresh));
  return () => events.forEach(event => window.removeEventListener(event, refresh));
}

function GetBomcad({ stock }: { stock?: string }) {
  const { destination, activeTenant } = useAppState();
  const hash = useSyncExternalStore(subscribeAddress, () => window.location.hash);
  const query = stock !== undefined ? "?" + new URLSearchParams({ studio: "bom", start: "inventory", stock })
    : sampleDownload(destination, activeTenant, hash, new URLSearchParams(window.location.search));
  return <a className="btn btn-primary start-own" href={`../${query}#get`}>Get Bomcad</a>;
}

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

export function Topbar({ offlineSync, isColdStartGate = false, onOpenBackupRestore }: TopbarProps) {
  const {
    destination,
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
    activeRoles,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    hanaMeta,
    showAllWorkspaces,
  } = useAppState();
  const studio = studioFor(destination);
  const company = activeTenantObj?.legal_name;
  const caps = useCapabilities();
  const [showSapCodes, setShowSapCodes] = useShowSapCodes();

  const [userMenuOpen, setUserMenuOpen] = useState(false);
  const [teamOpen, setTeamOpen] = useState(false);
  const [aboutOpen, setAboutOpen] = useState(false);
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
  const canBackupOrRestore =
    (caps.can_download_backup || caps.can_restore_backup) &&
    isLiveServerConnected &&
    Boolean(onOpenBackupRestore);
  const stockStatus = useSyncExternalStore(subscribeYourStock, yourStockStatus);
  const stock = useSyncExternalStore(subscribeYourStock, yourStock);
  const ownStock = inBrowserSample && activeTenant === personalStockCompany.slug;
  const kept = ownStock && (stockStatus === "ready" || stockStatus === "elsewhere");
  const notice = carriedWorkUnread() ? "This link couldn’t be opened. Ask for the PDF or a new link."
    : ownStock ? yourStockNotice() : "";
  const keepsQuotes = inBrowserSample && activeTenant === sampleCompanies.hardware_d2c.slug;
  const sampleLabel = kept ? "" : keepsQuotes ? "Sample" : "Temporary sample";
  const sampleHint = kept ? undefined : keepsQuotes ? "Quotes stay on this computer. Other changes clear when you reload."
    : "Changes clear when you reload or leave the sample";

  return <>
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

            {company && (
              <button type="button" className="compact-workspace" title={company}
                aria-label={`Open navigation for ${company}`} aria-expanded={sidebarOpen}
                onClick={() => setSidebarOpen(v => !v)}>
                <small>{company}</small>
                <span>{studio?.title ?? "Company"}{inBrowserSample && sampleLabel && <small title={sampleHint}>{sampleLabel}</small>}</span>
              </button>
            )}
            {inBrowserSample ? (
              <span className="sample-label">{studio?.title} {sampleLabel && <small title={sampleHint}>{sampleLabel}</small>}</span>
            ) : (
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
            )}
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
        {!isColdStartGate && (
          <button
            type="button"
            className="icon-btn topbar-desktop-only"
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
          className={inBrowserSample ? "icon-btn" : "icon-btn topbar-desktop-only"}
          data-testid="theme-toggle-btn"
          aria-label={theme === "dark" ? "Switch to light theme" : "Switch to dark theme"}
          title={theme === "dark" ? "Switch to light theme" : "Switch to dark theme"}
          onClick={() => setTheme(theme === "dark" ? "light" : "dark")}
        >
          {theme === "dark" ? <Sun size={15} /> : <Moon size={15} />}
        </button>

        {!isColdStartGate && !isTauriRuntime() && isLiveServerConnected && !authUser?.localOwner && (
          <Updates busy={!offlineSync.isOnline || offlineSync.isFlushing || offlineSync.queued.length > 0} />
        )}
        <WriteToDerek destination={isColdStartGate ? undefined : destination} />
        {teamOpen && <TeamMembersModal open onClose={() => setTeamOpen(false)} />}
        {inBrowserSample && <GetBomcad stock={ownStock ? stock?.id ?? "" : undefined} />}
        {!isColdStartGate && !inBrowserSample && (
          <div className="topbar-menu-wrap" ref={userMenuRef}>
            <button
              type="button"
              className="user-btn"
              data-testid="topbar-user-menu-btn"
              aria-haspopup="menu"
              aria-expanded={userMenuOpen}
              onClick={() => setUserMenuOpen((v) => !v)}
              aria-label="Account"
            >
              <span className="user-avatar" aria-hidden="true">
                {authUser?.display_name ? getUserInitials(authUser.display_name) : <User size={13} />}
              </span>
              {authUser?.display_name && <span className="user-btn-name">{authUser.display_name}</span>}
            </button>

            {userMenuOpen && (
              <div className="topbar-menu-popover" role="menu" data-testid="topbar-user-menu">
                {authUser && (
                  <div className="topbar-menu-header">
                    {authUser.display_name && <div className="topbar-menu-header-name">{authUser.display_name}</div>}
                    {!authUser.localOwner && <div className="topbar-menu-header-email">{authUser.email}</div>}
                    <div className="topbar-menu-access">{memberAccess(authUser.localOwner, activeRoles)}</div>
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
                {!isBooksCalm && (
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
                )}
                {caps.can_manage_members && isLiveServerConnected && !authUser?.localOwner && (
                  <button type="button" role="menuitem" className="topbar-menu-item"
                    onClick={() => { setUserMenuOpen(false); setTeamOpen(true); }}>
                    <UserCheck size={14} />Team members
                  </button>
                )}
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
                {caps.can_manage_agents && (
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
                  </>
                )}
                <div className="topbar-menu-divider" />
                <button
                  type="button"
                  role="menuitem"
                  className="topbar-menu-item"
                  data-testid="topbar-user-menu-about"
                  onClick={() => {
                    setUserMenuOpen(false);
                    setAboutOpen(true);
                  }}
                >
                  <Info size={14} />
                  <span>About Bomcad</span>
                </button>
              </div>
            )}
            {aboutOpen && <AboutDialog busy={!offlineSync.isOnline || offlineSync.isFlushing || offlineSync.queued.length > 0} onClose={() => setAboutOpen(false)} />}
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
    {notice && <div className="banner banner-warn" role="alert">{notice}</div>}
  </>;
}
