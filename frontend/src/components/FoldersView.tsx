import { useState } from "react";
import type { RootSummary, RootSyncStatus, SyncStatusPayload } from "../types";
import { FolderIcon } from "./Icons";

interface FoldersViewProps {
  roots: RootSummary[];
  syncStatus: SyncStatusPayload;
  manualPath: string;
  setManualPath: (p: string) => void;
  rootError: string | null;
  onPickFolder: () => void;
  onAddPath: (p: string) => void;
  onToggleMonitoring: (enabled: boolean) => void;
  onScanRoot: (rootId: number) => void;
  onReconcileRoot: (rootId: number) => void;
  onPauseRoot: (rootId: number) => void;
  onResumeRoot: (rootId: number) => void;
  onRemoveRoot: (rootId: number) => void;
  embedded?: boolean;
}

function formatTimestamp(ts: number | null): string {
  if (!ts) return "Never";
  return new Date(ts * 1000).toLocaleString();
}

export function FoldersView({
  roots,
  syncStatus,
  manualPath,
  setManualPath,
  rootError,
  onPickFolder,
  onAddPath,
  onToggleMonitoring,
  onScanRoot,
  onReconcileRoot,
  onPauseRoot,
  onResumeRoot,
  onRemoveRoot,
  embedded = false,
}: FoldersViewProps) {
  const [confirmRemove, setConfirmRemove] = useState<RootSummary | null>(null);

  const syncByRoot = new Map<number, RootSyncStatus>();
  for (const s of syncStatus.roots) {
    syncByRoot.set(s.root_id, s);
  }

  return (
    <div className={embedded ? "" : "view-scroll"} style={embedded ? { display: "flex", flexDirection: "column", gap: "14px" } : undefined}>
      {!embedded && (
        <div className="page-header">
          <div>
            <h1 className="page-title">Indexed Folders</h1>
            <p className="page-subtitle">
              Choose which folders Findora indexes. Removing a folder removes it from Findora’s index only — files on disk are never deleted.
            </p>
          </div>
        </div>
      )}

      <div className="panel" style={{ display: "flex", alignItems: "center", gap: "8px", flexWrap: "wrap" }}>
        <button type="button" className="btn btn-primary" onClick={onPickFolder}>
          <FolderIcon size={15} />
          <span>Add Folder…</span>
        </button>
        <input
          type="text"
          className="field-input"
          style={{ flex: 1, minWidth: "240px" }}
          value={manualPath}
          onChange={(e) => setManualPath(e.target.value)}
          onKeyDown={(e) => {
            if (e.key === "Enter") {
              onAddPath(manualPath);
            }
          }}
          placeholder="/path/to/project/folder"
          aria-label="Folder path"
        />
        <button type="button" className="btn" onClick={() => onAddPath(manualPath)}>
          Add Path
        </button>
      </div>

      <div className="notice-bar">
        <span>
          <strong>Live Monitoring:</strong>{" "}
          {syncStatus.monitoring_enabled ? "Enabled (inotify)" : "Paused"}
        </span>
        <button
          type="button"
          className="btn btn-sm"
          onClick={() => onToggleMonitoring(!syncStatus.monitoring_enabled)}
        >
          {syncStatus.monitoring_enabled ? "Pause All" : "Resume All"}
        </button>
      </div>

      {rootError && (
        <div className="notice-bar error">
          <span>{rootError}</span>
        </div>
      )}

      {roots.length === 0 ? (
        <div className="panel">
          <strong>No folders selected yet.</strong>
          <div style={{ fontSize: "13px", color: "var(--text-secondary)", marginTop: "3px" }}>
            Click <strong>Add Folder…</strong> above or paste a path to start indexing.
          </div>
        </div>
      ) : (
        <div style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
          {roots.map((root) => {
            const sync = syncByRoot.get(root.id);
            const statusCls =
              root.status === "completed"
                ? "completed"
                : root.status === "scanning"
                  ? "scanning"
                  : root.status === "failed"
                    ? "failed"
                    : "";

            return (
              <div key={root.id} className="root-row">
                <div className="root-info">
                  <div className="root-name-row">
                    <strong style={{ fontSize: "14px" }}>{root.display_name}</strong>
                    <span className={`status-badge ${statusCls}`}>{root.status}</span>
                  </div>
                  <div style={{ fontSize: "12.5px", color: "var(--text-secondary)", marginTop: "2px", wordBreak: "break-all" }}>
                    {root.path}
                  </div>
                  <div style={{ fontSize: "12px", color: "var(--text-muted)", marginTop: "4px" }}>
                    {root.file_count} files · {root.dir_count} folders · Last scan:{" "}
                    {formatTimestamp(root.last_scan_at)}
                    {sync && (
                      <>
                        {" "}
                        · {sync.watch_active ? `Watching (${sync.watched_dirs} dirs)` : "Watch inactive"}
                        {sync.last_sync_at ? ` · Synced ${formatTimestamp(sync.last_sync_at)}` : ""}
                        {sync.needs_reconcile ? " · Reconcile recommended" : ""}
                      </>
                    )}
                  </div>
                  {(root.last_error || sync?.last_error) && (
                    <div style={{ fontSize: "12px", color: "var(--danger)", marginTop: "4px" }}>
                      {root.last_error ?? sync?.last_error}
                    </div>
                  )}
                </div>

                <div style={{ display: "flex", alignItems: "center", gap: "6px", flexShrink: 0 }}>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={root.paused || root.status === "scanning"}
                    onClick={() => onScanRoot(root.id)}
                  >
                    Scan
                  </button>
                  <button
                    type="button"
                    className="btn btn-sm"
                    disabled={root.paused}
                    onClick={() => onReconcileRoot(root.id)}
                  >
                    Reconcile
                  </button>
                  {root.paused ? (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onResumeRoot(root.id)}
                    >
                      Resume
                    </button>
                  ) : (
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => onPauseRoot(root.id)}
                    >
                      Pause
                    </button>
                  )}
                  <button
                    type="button"
                    className="btn btn-sm btn-danger-outline"
                    onClick={() => setConfirmRemove(root)}
                  >
                    Remove
                  </button>
                </div>
              </div>
            );
          })}
        </div>
      )}

      {confirmRemove && (
        <div
          className="modal-backdrop"
          role="dialog"
          aria-modal="true"
          aria-labelledby="remove-root-title"
        >
          <div className="modal-dialog">
            <h2 id="remove-root-title" style={{ margin: 0, fontSize: "16px" }}>
              Remove folder from index?
            </h2>
            <p style={{ margin: 0, fontSize: "13px", color: "var(--text-secondary)" }}>
              <strong>{confirmRemove.display_name}</strong> (<code>{confirmRemove.path}</code>) will be removed from Findora’s local index.
            </p>
            <p style={{ margin: 0, fontSize: "12.5px", color: "var(--text-muted)" }}>
              Your actual files and folders on disk will not be modified or deleted.
            </p>
            <div className="modal-actions">
              <button
                type="button"
                className="btn"
                onClick={() => setConfirmRemove(null)}
              >
                Cancel
              </button>
              <button
                type="button"
                className="btn btn-danger"
                onClick={() => {
                  onRemoveRoot(confirmRemove.id);
                  setConfirmRemove(null);
                }}
              >
                Remove from Index
              </button>
            </div>
          </div>
        </div>
      )}
    </div>
  );
}
