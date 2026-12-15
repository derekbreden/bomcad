/**
 * The line along the bottom of the window: whether the company's work is saved or still waiting to
 * be sent, and the company's backup for those allowed to take or restore one. On a phone it shows
 * only while work waits to be sent; backup and restore are in the account menu there.
 */
import { useState } from "react";
import { CloudOff, Download, Upload } from "lucide-react";
import { bomcadApi } from "../api/client";
import { countOf, triggerBlobDownload } from "../lib/format";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import type { OfflineSyncState } from "../offline/useOfflineSync";

interface BottomDockProps {
  offlineSync: OfflineSyncState;
  onOpenBackupRestore?: () => void;
}

export function BottomDock({ offlineSync, onOpenBackupRestore }: BottomDockProps) {
  const { activeTenant, isLiveServerConnected, setCommandPaletteOpen, pushToast, reportApiError } = useAppState();
  const caps = useCapabilities();
  const [backingUp, setBackingUp] = useState(false);

  const queuedCount = offlineSync.queued.length;
  const waiting = !offlineSync.isOnline || queuedCount > 0;
  const changes = countOf(queuedCount, "change");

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

  const handleSendNow = async () => {
    const res = await offlineSync.flushNow();
    pushToast({
      tone: res.failed === 0 ? "ok" : "warn",
      title:
        res.remaining === 0
          ? `Sent ${countOf(res.flushed, "change")}`
          : `Sent ${countOf(res.flushed, "change")}; ${countOf(res.remaining, "change")} still waiting`,
      detail: res.errors[0]?.message,
    });
  };

  return (
    <div className={waiting ? "bottom-dock-wrap is-waiting" : "bottom-dock-wrap"} data-testid="bottom-dock">
      <footer className="bottom-dock">
        <div className="dock-left">
          {waiting ? (
            <button
              type="button"
              className="dock-trigger dock-trigger--warn"
              data-testid="offline-status-badge"
              onClick={offlineSync.isOnline ? handleSendNow : undefined}
            >
              <CloudOff size={12} />
              <span className="num">
                {!offlineSync.isOnline
                  ? `Offline · ${changes} waiting`
                  : offlineSync.isFlushing
                    ? `Sending ${changes}…`
                    : `${changes} waiting to send`}
              </span>
            </button>
          ) : (
            <span className="dock-status" data-testid="dock-sync-status">
              <span className="live-dot" />
              <span>{isLiveServerConnected ? "Saved" : "Not connected"}</span>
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
              title="Restore this company from a backup file"
            >
              <Upload size={12} />
              <span>Restore</span>
            </button>
          )}

          <button type="button" className="dock-trigger" onClick={() => setCommandPaletteOpen(true)} title="⌘K">
            <span>Shortcuts</span>
          </button>
        </div>
      </footer>
    </div>
  );
}
