import React, { useEffect, useRef, useState } from "react";
import { useQueryClient } from "@tanstack/react-query";
import { AlertTriangle, CheckCircle2, Download, HardDrive, Upload } from "lucide-react";
import { bomcadApi, formatApiError } from "../api/client";
import { triggerBlobDownload, countOf } from "../lib/format";
import { useAppState, useCapabilities } from "../state/AppStateContext";
import { DrawerModal } from "./DrawerModal";

export interface BackupRestoreModalProps {
  open: boolean;
  onClose: () => void;
}

function formatArchiveSize(bytes: number): string {
  if (bytes < 1024) return `${bytes} B`;
  if (bytes < 1024 * 1024) return `${(bytes / 1024).toFixed(1)} KB`;
  return `${(bytes / (1024 * 1024)).toFixed(2)} MB`;
}

export function BackupRestoreModal({ open, onClose }: BackupRestoreModalProps) {
  const queryClient = useQueryClient();
  const {
    activeTenant,
    activeTenantObj,
    isLiveServerConnected,
    pushToast,
    reportApiError,
  } = useAppState();
  const caps = useCapabilities();

  const fileInputRef = useRef<HTMLInputElement | null>(null);
  const [downloading, setDownloading] = useState(false);
  const [restoring, setRestoring] = useState(false);
  const [pendingFile, setPendingFile] = useState<File | null>(null);
  const [error, setError] = useState<string | null>(null);
  const [lastDownloaded, setLastDownloaded] = useState<{
    filename: string;
    sha256: string | null;
  } | null>(null);

  useEffect(() => {
    if (!open) {
      setPendingFile(null);
      setError(null);
      setLastDownloaded(null);
    }
  }, [open, activeTenant]);

  const companyLabel = activeTenantObj?.legal_name || activeTenant || "Workspace";
  const canDownload = caps.can_download_backup;
  const canRestore = caps.can_restore_backup;

  const handleClose = () => {
    if (!restoring) onClose();
  };

  const handleDownload = async () => {
    if (!isLiveServerConnected || !activeTenant || downloading || restoring) return;
    setDownloading(true);
    setError(null);
    try {
      const backup = await bomcadApi.downloadTenantBackup(activeTenant);
      triggerBlobDownload(backup.blob, backup.filename);
      setLastDownloaded({ filename: backup.filename, sha256: backup.sha256 });
      pushToast({
        tone: "ok",
        title: "Backup downloaded",
        detail: backup.filename,
      });
    } catch (err) {
      const formatted = formatApiError(err);
      setError(`${formatted.title}: ${formatted.message}`);
      reportApiError("Download backup", err);
    } finally {
      setDownloading(false);
    }
  };

  const handleFileChange = (ev: React.ChangeEvent<HTMLInputElement>) => {
    const file = ev.target.files?.[0] ?? null;
    ev.target.value = "";
    if (!file) return;
    setError(null);
    setPendingFile(file);
  };

  const handleConfirmRestore = async () => {
    if (!pendingFile || !isLiveServerConnected || !activeTenant || restoring) return;
    setRestoring(true);
    setError(null);
    try {
      const res = await bomcadApi.restoreTenantBackup(activeTenant, pendingFile);
      setPendingFile(null);
      await queryClient.invalidateQueries();
      pushToast({
        tone: "ok",
        title: "Backup restored",
        detail: `${res.event_count} ledger events & ${countOf(res.restored_attachments, "attachment")} restored. Pre-restore safety snapshot saved (${res.pre_restore_snapshot.filename}).`,
      });
      onClose();
    } catch (err) {
      const formatted = formatApiError(err);
      setError(`${formatted.title}: ${formatted.message}`);
      reportApiError("Restore backup", err);
    } finally {
      setRestoring(false);
    }
  };

  return (
    <DrawerModal
      open={open}
      onClose={handleClose}
      title="Backup & Restore"
      subtitle="Export a complete workspace archive or restore from an existing .tar.gz backup."
      variant="modal"
      width="md"
      testId="backup-restore-modal"
      footer={
        <button type="button" className="btn" disabled={restoring} onClick={handleClose}>
          Close
        </button>
      }
    >
      <div style={{ display: "flex", flexDirection: "column", gap: 14 }}>
        {error && <div className="banner banner-error">{error}</div>}

        <div className="backup-modal-meta">
          <div className="kv-list">
            <span className="kv-k">Workspace</span>
            <span className="kv-v">{companyLabel}</span>
            <span className="kv-k">Workspace ID</span>
            <span className="kv-v mono">{activeTenant || "—"}</span>
          </div>
        </div>

        {!isLiveServerConnected && (
          <div className="banner banner-info">
            <HardDrive size={15} style={{ color: "var(--accent-ink)", flexShrink: 0, marginTop: 1 }} />
            <span>
              Connect to a live Bomcad server to download or restore workspace backup archives.
            </span>
          </div>
        )}

        {canDownload && (
          <section className="backup-modal-section" aria-label="Download backup archive">
            <div className="backup-modal-section-head">
              <h3>Download Backup Archive</h3>
              <p>
                Saves a complete <code className="mono">.tar.gz</code> archive containing the
                workspace SQLite database and linked attachments.
              </p>
            </div>
            <div className="backup-modal-actions">
              <button
                type="button"
                className="btn btn-primary"
                data-testid="backup-modal-download-btn"
                disabled={!isLiveServerConnected || !activeTenant || downloading || restoring}
                onClick={() => void handleDownload()}
              >
                <Download size={14} />
                <span>{downloading ? "Downloading…" : "Download .tar.gz Backup"}</span>
              </button>
            </div>
            {lastDownloaded && (
              <div className="backup-modal-note" data-testid="backup-modal-download-result">
                <CheckCircle2 size={13} style={{ color: "var(--ok-ink)", flexShrink: 0 }} />
                <span>
                  Saved <code className="mono">{lastDownloaded.filename}</code>
                  {lastDownloaded.sha256 ? ` · SHA-256 ${lastDownloaded.sha256.slice(0, 12)}` : ""}
                </span>
              </div>
            )}
          </section>
        )}

        {canRestore && (
          <section className="backup-modal-section" aria-label="Restore backup archive">
            <div className="backup-modal-section-head">
              <h3>Restore from Backup</h3>
              <p>
                Upload a <code className="mono">.tar.gz</code> workspace backup archive. A
                pre-restore safety snapshot of your current workspace is saved automatically before
                any data changes.
              </p>
            </div>

            <input
              ref={fileInputRef}
              type="file"
              accept=".tar.gz,.tgz,application/gzip,application/x-gzip"
              data-testid="backup-modal-file-input"
              onChange={handleFileChange}
              style={{ display: "none" }}
            />

            {!pendingFile ? (
              <div className="backup-modal-actions">
                <button
                  type="button"
                  className="btn"
                  data-testid="backup-modal-select-file-btn"
                  disabled={!isLiveServerConnected || !activeTenant || restoring}
                  onClick={() => fileInputRef.current?.click()}
                >
                  <Upload size={14} />
                  <span>Select .tar.gz Archive</span>
                </button>
              </div>
            ) : (
              <div
                style={{ display: "flex", flexDirection: "column", gap: 10 }}
                data-testid="backup-modal-restore-confirm"
              >
                <div className="banner banner-warn">
                  <AlertTriangle
                    size={16}
                    style={{ color: "var(--status-orange)", flexShrink: 0, marginTop: 1 }}
                  />
                  <div>
                    <strong>This replaces your current workspace with the selected archive.</strong>{" "}
                    A pre-restore safety snapshot of your current workspace will be saved
                    automatically before any data changes.
                  </div>
                </div>

                <div className="kv-list">
                  <span className="kv-k">Workspace</span>
                  <span className="kv-v mono">{activeTenant}</span>
                  <span className="kv-k">Backup File</span>
                  <span className="kv-v mono">{pendingFile.name}</span>
                  <span className="kv-k">Archive Size</span>
                  <span className="kv-v mono">{formatArchiveSize(pendingFile.size)}</span>
                </div>

                <div className="backup-modal-actions">
                  <button
                    type="button"
                    className="btn"
                    disabled={restoring}
                    onClick={() => setPendingFile(null)}
                  >
                    Cancel Selection
                  </button>
                  <button
                    type="button"
                    className="btn btn-primary"
                    data-testid="backup-modal-confirm-restore-btn"
                    disabled={restoring || !isLiveServerConnected}
                    onClick={() => void handleConfirmRestore()}
                  >
                    <Upload size={14} />
                    <span>{restoring ? "Restoring Backup…" : "Confirm Restore Backup"}</span>
                  </button>
                </div>
              </div>
            )}
          </section>
        )}

        {!canDownload && !canRestore && (
          <div className="banner banner-info">
            Your current role does not include permission to download or restore workspace backups.
          </div>
        )}
      </div>
    </DrawerModal>
  );
}
