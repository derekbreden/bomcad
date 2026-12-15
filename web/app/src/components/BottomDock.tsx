/**
 * Collapsed bottom status bar.
 * On calm Books-first workspaces (`ag_farm`, `local_service`) or non-admin roles,
 * displays local save status, backup download (when permitted), and shortcuts.
 * On technical/admin workspaces (`can_manage_agents`), houses the collapsible Developers
 * drawer, agent connection trigger, active HANA status, and workspace link.
 */
import { useState } from "react";
import { Check, ChevronDown, ChevronUp, CloudOff, Copy, Download, Terminal, Upload } from "lucide-react";
import { bomcadApi } from "../api/client";
import { triggerBlobDownload } from "../lib/format";
import { useShowDeveloperBar } from "../lib/preferences";
import { getProfileConfig } from "../lib/profiles";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import type { StreamStatus } from "../api/sse";
import type { OfflineSyncState } from "../offline/useOfflineSync";

interface BottomDockProps {
  offlineSync: OfflineSyncState;
  streamStatus: StreamStatus;
  isColdStartGate?: boolean;
  onOpenBackupRestore?: () => void;
}

export function BottomDock({
  offlineSync,
  streamStatus,
  isColdStartGate = false,
  onOpenBackupRestore,
}: BottomDockProps) {
  const {
    area,
    destination,
    activeTenant,
    activeTenantObj,
    activeTenantProfile,
    isLiveServerConnected,
    hanaMeta,
    showAllWorkspaces,
    setAgentConnectOpen,
    setCommandPaletteOpen,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();
  const [showDeveloperBar] = useShowDeveloperBar();

  const [devExpanded, setDevExpanded] = useState(false);
  const [copiedLink, setCopiedLink] = useState(false);
  const [backingUp, setBackingUp] = useState(false);

  if (isColdStartGate) return null;

  const profileConfig = getProfileConfig(activeTenantProfile, {
    isLive: isLiveServerConnected,
    hasHanaSandbox: hanaMeta.active,
    showAllWorkspaces,
  });

  const isBooksCalm = profileConfig.isCalmBooksFirst && !showAllWorkspaces;
  const showDevelopers = caps.can_manage_agents && !isBooksCalm && showDeveloperBar;
  const queuedCount = offlineSync.queued.length;
  const companyLabel = activeTenantObj?.legal_name || activeTenant || "Workspace";
  const deepLink = `bomcad://${activeTenant}/${area}/${destination.split(".")[1] ?? destination}`;

  const handleCopyDeepLink = async () => {
    try {
      await navigator.clipboard.writeText(deepLink);
      setCopiedLink(true);
      window.setTimeout(() => setCopiedLink(false), 1600);
    } catch {
      pushToast({ tone: "info", title: "Workspace link", detail: deepLink });
    }
  };

  const handleDownloadBackup = async () => {
    if (!isLiveServerConnected || !activeTenant || backingUp) return;
    setBackingUp(true);
    try {
      const backup = await bomcadApi.downloadTenantBackup(activeTenant);
      triggerBlobDownload(backup.blob, backup.filename);
      pushToast({ tone: "ok", title: "Backup downloaded", detail: backup.filename });
    } catch (err) {
      reportApiError("Download backup", err);
    } finally {
      setBackingUp(false);
    }
  };

  const handleManualSync = async () => {
    const res = await offlineSync.flushNow();
    pushToast({
      tone: res.failed === 0 ? "ok" : "warn",
      title: `Offline sync: ${res.flushed} synced, ${res.remaining} queued`,
      detail: res.errors[0]?.message,
    });
  };

  return (
    <div className="bottom-dock-wrap" data-testid="bottom-dock">
      {devExpanded && showDevelopers && (
        <div className="bottom-dock-drawer" data-testid="developers-drawer">
          <div className="dock-drawer-row">
            <span className="dock-drawer-label">Workspace link</span>
            <code className="dock-drawer-code mono">{deepLink}</code>
            <button type="button" className="btn btn-xs" onClick={handleCopyDeepLink}>
              {copiedLink ? <Check size={12} /> : <Copy size={12} />}
              <span>{copiedLink ? "Copied" : "Copy"}</span>
            </button>
          </div>
          <div className="dock-drawer-row">
            <span className="dock-drawer-label">Workspace & connection</span>
            <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
              {activeTenant} · {streamStatus === "live" ? "Live updates" : isLiveServerConnected ? "Connected" : "Local preview"}
              {hanaMeta.active ? ` · ${hanaMeta.sourceSystem} MANDT ${hanaMeta.mandt}` : ""}
            </span>
          </div>
        </div>
      )}

      <footer className="bottom-dock">
        <div className="dock-left">
          {showDevelopers && (
            <button
              type="button"
              className="dock-trigger"
              data-testid="dock-developers-btn"
              onClick={() => setDevExpanded((v) => !v)}
            >
              <Terminal size={13} />
              <span>Developers</span>
            </button>
          )}

          {!offlineSync.isOnline || queuedCount > 0 ? (
            <button
              type="button"
              className="dock-trigger dock-trigger--warn"
              data-testid="offline-status-badge"
              onClick={offlineSync.isOnline ? handleManualSync : undefined}
            >
              <CloudOff size={12} />
              <span className="num">
                {!offlineSync.isOnline
                  ? `Offline · ${queuedCount} queued`
                  : offlineSync.isFlushing
                    ? `Syncing · ${queuedCount} queued`
                    : `Sync Pending · ${queuedCount} queued`}
              </span>
            </button>
          ) : (
            <span className="dock-status" data-testid="dock-sync-status">
              <span className="live-dot" />
              <span>
                {isBooksCalm
                  ? `Saved locally · ${companyLabel}`
                  : streamStatus === "live" || isLiveServerConnected
                    ? "Saved locally"
                    : "Local preview"}
              </span>
            </span>
          )}
        </div>

        <div className="dock-right">
          {caps.can_download_backup && isLiveServerConnected && (
            <button
              type="button"
              className="dock-trigger"
              data-testid="dock-download-backup-btn"
              onClick={handleDownloadBackup}
              disabled={backingUp}
            >
              <Download size={12} />
              <span>{backingUp ? "Downloading…" : "Download backup"}</span>
            </button>
          )}

          {caps.can_restore_backup && isLiveServerConnected && onOpenBackupRestore && (
            <button
              type="button"
              className="dock-trigger"
              data-testid="dock-restore-backup-btn"
              onClick={onOpenBackupRestore}
              title="Restore workspace from a backup archive"
            >
              <Upload size={12} />
              <span>Restore</span>
            </button>
          )}

          {showDevelopers && (
            <>
              <button
                type="button"
                className="dock-trigger dock-hide-mobile"
                data-testid="dock-agents-btn"
                onClick={() => setAgentConnectOpen(true)}
              >
                <span>Connect Agent</span>
              </button>
              {hanaMeta.active && (
                <span className="dock-status mono dock-hide-mobile" data-testid="dock-hana-status">
                  {hanaMeta.sourceSystem} · MANDT {hanaMeta.mandt}
                </span>
              )}
            </>
          )}

          <button
            type="button"
            className="dock-trigger dock-hide-mobile"
            onClick={() => setCommandPaletteOpen(true)}
            title="Open quick jump & shortcuts (⌘K)"
          >
            <span>Shortcuts</span>
          </button>

          {showDevelopers && (
            <button
              type="button"
              className="dock-trigger"
              aria-label={devExpanded ? "Collapse developer dock" : "Expand developer dock"}
              onClick={() => setDevExpanded((v) => !v)}
            >
              {devExpanded ? <ChevronDown size={13} /> : <ChevronUp size={13} />}
            </button>
          )}
        </div>
      </footer>
    </div>
  );
}
