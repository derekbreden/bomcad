/**
 * Collapsed 30px Full-Width Bottom Dock (Exact Stripe `>_ Developers` bar pattern).
 * - On calm Books-only workspaces (`ag_farm`, `local_service`) or non-admin roles:
 *   shows honest local save/sync state + Backup download (gated by `can_download_backup`) + Shortcuts.
 * - On technical/admin workspaces (`can_manage_agents`):
 *   houses `>_ Developers`, `Agents (MCP)`, `HANA Lineage` (only when active), and Canonical Deep-Link
 *   in a collapsible drawer so technical chrome costs ZERO vertical space above the fold.
 */
import { useState } from "react";
import { Check, ChevronDown, ChevronUp, CloudOff, Copy, Download, Terminal } from "lucide-react";
import { bomcadApi } from "../api/client";
import { triggerBlobDownload } from "../lib/format";
import { getProfileConfig } from "../lib/profiles";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import type { StreamStatus } from "../api/sse";
import type { OfflineSyncState } from "../offline/useOfflineSync";

interface BottomDockProps {
  offlineSync: OfflineSyncState;
  streamStatus: StreamStatus;
  isColdStartGate?: boolean;
}

export function BottomDock({ offlineSync, streamStatus, isColdStartGate = false }: BottomDockProps) {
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
  const showDevelopers = caps.can_manage_agents && !isBooksCalm;
  const queuedCount = offlineSync.queued.length;
  const companyLabel = activeTenantObj?.legal_name || activeTenant || "Workspace";
  const deepLink = `bomcad://${activeTenant}/${area}/${destination.split(".")[1] ?? destination}`;

  const handleCopyDeepLink = async () => {
    try {
      await navigator.clipboard.writeText(deepLink);
      setCopiedLink(true);
      window.setTimeout(() => setCopiedLink(false), 1600);
    } catch {
      pushToast({ tone: "info", title: "Deep link", detail: deepLink });
    }
  };

  const handleDownloadBackup = async () => {
    if (!isLiveServerConnected || !activeTenant || backingUp) return;
    setBackingUp(true);
    try {
      const backup = await bomcadApi.downloadTenantBackup(activeTenant);
      const blob = new Blob([JSON.stringify(backup, null, 2)], { type: "application/json" });
      triggerBlobDownload(blob, `${activeTenant}-backup.json`);
      pushToast({ tone: "ok", title: "Backup downloaded", detail: `${activeTenant}-backup.json` });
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
            <span className="dock-drawer-label">Canonical deep-link</span>
            <code className="dock-drawer-code mono">{deepLink}</code>
            <button type="button" className="btn btn-xs" onClick={handleCopyDeepLink}>
              {copiedLink ? <Check size={12} /> : <Copy size={12} />}
              <span>{copiedLink ? "Copied" : "Copy"}</span>
            </button>
          </div>
          <div className="dock-drawer-row">
            <span className="dock-drawer-label">Workspace & stream</span>
            <span className="mono" style={{ fontSize: 11.5, color: "var(--ink-secondary)" }}>
              {activeTenant} · {streamStatus === "live" ? "SSE live" : isLiveServerConnected ? "HTTP live" : "Local preview"}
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
                    ? "Synced"
                    : "Local preview"}
              </span>
            </span>
          )}
        </div>

        <div className="dock-right">
          {isBooksCalm && caps.can_download_backup && isLiveServerConnected && (
            <button
              type="button"
              className="dock-trigger"
              onClick={handleDownloadBackup}
              disabled={backingUp}
            >
              <Download size={12} />
              <span>{backingUp ? "Downloading…" : "Download backup"}</span>
            </button>
          )}

          {showDevelopers && (
            <>
              <button
                type="button"
                className="dock-trigger"
                data-testid="dock-agents-btn"
                onClick={() => setAgentConnectOpen(true)}
              >
                <span>Agents (MCP)</span>
              </button>
              {hanaMeta.active && (
                <span className="dock-status mono" data-testid="dock-hana-status">
                  {hanaMeta.sourceSystem} · MANDT {hanaMeta.mandt}
                </span>
              )}
            </>
          )}

          <button
            type="button"
            className="dock-trigger"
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
