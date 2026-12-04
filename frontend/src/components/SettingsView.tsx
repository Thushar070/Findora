import { useEffect, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import type { CacheStats, LauncherSettings, SearchMode, ShortcutStatus } from "../types";
import { ExclusionsView } from "./ExclusionsView";
import { FoldersView } from "./FoldersView";
import { ModelsView } from "./ModelsView";

export type SettingsTab =
  | "general"
  | "folders"
  | "search"
  | "ai"
  | "exclusions"
  | "shortcuts"
  | "privacy"
  | "about";

interface SettingsViewProps {
  settingsTab: SettingsTab;
  setSettingsTab: (t: SettingsTab) => void;
  draftSettings: LauncherSettings;
  setDraftSettings: React.Dispatch<React.SetStateAction<LauncherSettings>>;
  shortcutStatus: ShortcutStatus;
  cacheStats: CacheStats | null;
  onRefreshCacheStats: () => void;
  feedback: string | null;
  diagnosticsJson: string | null;
  onSaveGeneralSettings: () => void;
  onRetryShortcut: () => void;
  onRestartOnboarding: () => void;
  onExportDiagnostics: () => void;
  onClearEmbeddings: () => void;
  foldersProps: React.ComponentProps<typeof FoldersView>;
  modelsProps: React.ComponentProps<typeof ModelsView>;
  exclusionsProps: React.ComponentProps<typeof ExclusionsView>;
}

const TABS: { id: SettingsTab; label: string }[] = [
  { id: "general", label: "General" },
  { id: "folders", label: "Indexed Folders" },
  { id: "search", label: "Search" },
  { id: "ai", label: "Local AI" },
  { id: "exclusions", label: "Exclusions" },
  { id: "shortcuts", label: "Keyboard Shortcuts" },
  { id: "privacy", label: "Privacy & Diagnostics" },
  { id: "about", label: "About Findora" },
];

function shortcutLabel(status: ShortcutStatus): string {
  switch (status.kind) {
    case "disabled":
      return "Disabled (first-launch default — enable above if desired)";
    case "registering":
      return "Registering with XDG Portal…";
    case "connected":
      return `Connected (${status.trigger})`;
    case "unavailable":
      return `Unavailable (${status.reason})`;
  }
}

function formatHitRate(hits: number, misses: number): string {
  const total = hits + misses;
  if (total === 0) return "0% (0/0)";
  return `${Math.round((hits / total) * 100)}% (${hits}/${total})`;
}

export function SettingsView({
  settingsTab,
  setSettingsTab,
  draftSettings,
  setDraftSettings,
  shortcutStatus,
  cacheStats,
  onRefreshCacheStats,
  feedback,
  diagnosticsJson,
  onSaveGeneralSettings,
  onRetryShortcut,
  onRestartOnboarding,
  onExportDiagnostics,
  onClearEmbeddings,
  foldersProps,
  modelsProps,
  exclusionsProps,
}: SettingsViewProps) {
  const [recordingShortcut, setRecordingShortcut] = useState(false);
  const [shortcutConflict, setShortcutConflict] = useState<string | null>(null);

  useEffect(() => {
    if (!draftSettings.shortcut_enabled || !draftSettings.shortcut.trim()) {
      setShortcutConflict(null);
      return;
    }
    void invoke<string | null>("check_shortcut_conflict", {
      trigger: draftSettings.shortcut,
    })
      .then((c) => setShortcutConflict(c))
      .catch(() => setShortcutConflict(null));
  }, [draftSettings.shortcut, draftSettings.shortcut_enabled]);

  useEffect(() => {
    if (!recordingShortcut) return;
    const onKey = (e: KeyboardEvent) => {
      e.preventDefault();
      e.stopPropagation();
      if (e.key === "Escape") {
        setRecordingShortcut(false);
        return;
      }
      if (["Control", "Shift", "Alt", "Meta"].includes(e.key)) {
        return;
      }
      const parts: string[] = [];
      if (e.ctrlKey) parts.push("CTRL");
      if (e.shiftKey) parts.push("SHIFT");
      if (e.altKey) parts.push("ALT");
      if (e.metaKey) parts.push("SUPER");
      const keyName = e.key === " " ? "space" : e.key.length === 1 ? e.key.toLowerCase() : e.key;
      parts.push(keyName);
      setDraftSettings((s) => ({
        ...s,
        shortcut_enabled: true,
        shortcut: parts.join("+"),
      }));
      setRecordingShortcut(false);
    };
    window.addEventListener("keydown", onKey, true);
    return () => window.removeEventListener("keydown", onKey, true);
  }, [recordingShortcut, setDraftSettings]);
  return (
    <div className="two-col-layout">
      <div className="subnav-col" role="tablist" aria-label="Settings sections">
        {TABS.map((t) => (
          <button
            key={t.id}
            type="button"
            role="tab"
            aria-selected={settingsTab === t.id}
            className={`subnav-btn${settingsTab === t.id ? " active" : ""}`}
            onClick={() => setSettingsTab(t.id)}
          >
            {t.label}
          </button>
        ))}
      </div>

      <div className="subview-content">
        <div className="page-header">
          <div>
            <h1 className="page-title">
              {TABS.find((t) => t.id === settingsTab)?.label ?? "Settings"}
            </h1>
            <p className="page-subtitle">
              Configure Findora behavior, indexing, local models, and desktop integration.
            </p>
          </div>
        </div>

        {feedback && (
          <div className="notice-bar">
            <span>{feedback}</span>
          </div>
        )}

        {settingsTab === "general" && (
          <div style={{ display: "flex", flexDirection: "column", gap: "14px" }}>
            <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
              <label className="check-row">
                <input
                  type="checkbox"
                  checked={draftSettings.shortcut_enabled}
                  onChange={(e) =>
                    setDraftSettings((s) => ({
                      ...s,
                      shortcut_enabled: e.target.checked,
                    }))
                  }
                />
                <span>
                  <strong>Enable global keyboard shortcut</strong> (disabled by default — optional)
                </span>
              </label>

              <div className="form-grid">
                <div className="form-field">
                  <label className="form-label" htmlFor="shortcut-input">
                    Global Shortcut Trigger (XDG Portal format)
                  </label>
                  <div style={{ display: "flex", gap: "6px" }}>
                    <input
                      id="shortcut-input"
                      className="field-input"
                      style={{ flex: 1 }}
                      disabled={!draftSettings.shortcut_enabled}
                      value={draftSettings.shortcut}
                      placeholder="e.g. CTRL+SHIFT+space"
                      onChange={(e) =>
                        setDraftSettings((s) => ({ ...s, shortcut: e.target.value }))
                      }
                    />
                    <button
                      type="button"
                      className="btn btn-sm"
                      onClick={() => setRecordingShortcut((r) => !r)}
                    >
                      {recordingShortcut ? "Press keys… (Esc)" : "Record"}
                    </button>
                  </div>
                </div>
                <div className="form-field">
                  <label className="form-label" htmlFor="debounce-input">
                    Sync Debounce Window (ms, 50–5000)
                  </label>
                  <input
                    id="debounce-input"
                    type="number"
                    min={50}
                    max={5000}
                    className="field-input"
                    value={draftSettings.debounce_ms}
                    onChange={(e) =>
                      setDraftSettings((s) => ({
                        ...s,
                        debounce_ms: Number(e.target.value) || 250,
                      }))
                    }
                  />
                </div>
              </div>

              {shortcutConflict && (
                <div className="notice-bar warning">
                  <span>
                    <strong>Shortcut Conflict:</strong> {shortcutConflict}
                  </span>
                </div>
              )}

              <div style={{ display: "flex", flexDirection: "column", gap: "8px", marginTop: "4px" }}>
                <label className="check-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.start_hidden}
                    onChange={(e) =>
                      setDraftSettings((s) => ({ ...s, start_hidden: e.target.checked }))
                    }
                  />
                  <span>Start launcher hidden in background</span>
                </label>
                <label className="check-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.hide_on_blur}
                    onChange={(e) =>
                      setDraftSettings((s) => ({ ...s, hide_on_blur: e.target.checked }))
                    }
                  />
                  <span>Hide launcher when window loses focus</span>
                </label>
                <label className="check-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.hide_after_open}
                    onChange={(e) =>
                      setDraftSettings((s) => ({ ...s, hide_after_open: e.target.checked }))
                    }
                  />
                  <span>Hide launcher after opening a result</span>
                </label>
                <label className="check-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.monitoring_enabled}
                    onChange={(e) =>
                      setDraftSettings((s) => ({
                        ...s,
                        monitoring_enabled: e.target.checked,
                      }))
                    }
                  />
                  <span>Enable live filesystem monitoring (inotify)</span>
                </label>
              </div>

              <div style={{ display: "flex", gap: "8px", flexWrap: "wrap", marginTop: "4px" }}>
                <button type="button" className="btn btn-primary" onClick={onSaveGeneralSettings}>
                  Save Settings
                </button>
                <button type="button" className="btn" onClick={onRetryShortcut}>
                  Retry Portal Registration
                </button>
                <button type="button" className="btn" onClick={onRestartOnboarding}>
                  Restart Onboarding Guide
                </button>
              </div>
            </div>

            <div className="panel-subtle" style={{ fontSize: "12.5px", color: "var(--text-secondary)" }}>
              <strong>Global Shortcut Status:</strong> {shortcutLabel(shortcutStatus)}
            </div>
          </div>
        )}

        {settingsTab === "folders" && <FoldersView {...foldersProps} embedded />}

        {settingsTab === "search" && (
          <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "14px" }}>
            <div className="form-grid">
              <div className="form-field">
                <label className="form-label" htmlFor="default-mode-select">
                  Default Search Mode
                </label>
                <select
                  id="default-mode-select"
                  className="field-select"
                  value={draftSettings.default_search_mode}
                  onChange={(e) =>
                    setDraftSettings((s) => ({
                      ...s,
                      default_search_mode: e.target.value as SearchMode,
                    }))
                  }
                >
                  <option value="hybrid">Hybrid (Keyword + Semantic + Structure)</option>
                  <option value="keyword_only">Keyword Only</option>
                  <option value="semantic_only">Semantic Only</option>
                </select>
              </div>
              <div className="form-field">
                <label className="form-label" htmlFor="result-limit-input">
                  Result Limit (5–100)
                </label>
                <input
                  id="result-limit-input"
                  type="number"
                  min={5}
                  max={100}
                  className="field-input"
                  value={draftSettings.search_result_limit}
                  onChange={(e) =>
                    setDraftSettings((s) => ({
                      ...s,
                      search_result_limit: Number(e.target.value) || 25,
                    }))
                  }
                />
              </div>
              <div className="form-field">
                <label className="form-label" htmlFor="batch-size-input">
                  Embedding Batch Size (1–32)
                </label>
                <input
                  id="batch-size-input"
                  type="number"
                  min={1}
                  max={32}
                  className="field-input"
                  value={draftSettings.embedding_batch_size}
                  onChange={(e) =>
                    setDraftSettings((s) => ({
                      ...s,
                      embedding_batch_size: Number(e.target.value) || 16,
                    }))
                  }
                />
              </div>
            </div>
            <div>
              <button type="button" className="btn btn-primary" onClick={onSaveGeneralSettings}>
                Save Search Preferences
              </button>
            </div>
          </div>
        )}

        {settingsTab === "ai" && <ModelsView {...modelsProps} embedded />}

        {settingsTab === "exclusions" && <ExclusionsView {...exclusionsProps} />}

        {settingsTab === "shortcuts" && (
          <div className="panel" style={{ padding: 0, overflow: "hidden" }}>
            <table className="shortcuts-table">
              <thead>
                <tr>
                  <th>Shortcut</th>
                  <th>Action</th>
                </tr>
              </thead>
              <tbody>
                <tr>
                  <td>
                    {draftSettings.shortcut_enabled && draftSettings.shortcut ? (
                      <kbd>{draftSettings.shortcut}</kbd>
                    ) : (
                      <span style={{ color: "var(--text-muted)" }}>Disabled</span>
                    )}
                  </td>
                  <td>Toggle Findora launcher (Wayland GlobalShortcuts)</td>
                </tr>
                <tr>
                  <td><kbd>↑</kbd> / <kbd>↓</kbd></td>
                  <td>Move selection through search results</td>
                </tr>
                <tr>
                  <td><kbd>Enter</kbd></td>
                  <td>Open selected file or folder</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl+K</kbd> / <kbd>Shift+Enter</kbd></td>
                  <td>Open Result Action Menu</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl+Enter</kbd></td>
                  <td>Reveal selected item in Dolphin</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl+T</kbd></td>
                  <td>Open terminal in containing directory</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl+Shift+C</kbd> / <kbd>Ctrl+Alt+C</kbd></td>
                  <td>Copy full path / Copy relative path</td>
                </tr>
                <tr>
                  <td><kbd>Ctrl+,</kbd> / <kbd>Ctrl+Shift+F</kbd> / <kbd>F1</kbd></td>
                  <td>Settings / Folders / User Guide</td>
                </tr>
                <tr>
                  <td><kbd>Esc</kbd></td>
                  <td>Close menu / Return to search / Clear / Hide</td>
                </tr>
              </tbody>
            </table>
          </div>
        )}

        {settingsTab === "privacy" && (
          <div style={{ display: "flex", flexDirection: "column", gap: "14px" }}>
            <div className="notice-bar success">
              <span>
                <strong>Offline & Privacy Guarantee:</strong> Findora runs 100% locally. Indexed text, file paths, embeddings, and queries never leave your computer. Exported diagnostics redact your home directory and username.
              </span>
            </div>

            <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
              <div style={{ display: "flex", alignItems: "center", justifyContent: "space-between" }}>
                <strong style={{ fontSize: "14px" }}>Multi-Layer Cache Statistics</strong>
                <button type="button" className="btn btn-sm" onClick={onRefreshCacheStats}>
                  Refresh Cache Stats
                </button>
              </div>
              {cacheStats ? (
                <div className="form-grid" style={{ fontSize: "12.5px" }}>
                  <div>
                    <strong>Metadata Cache:</strong> {formatHitRate(cacheStats.metadata_hits, cacheStats.metadata_misses)}
                  </div>
                  <div>
                    <strong>Extraction Cache:</strong> {formatHitRate(cacheStats.extraction_hits, cacheStats.extraction_misses)} ({cacheStats.extraction_cache_rows} rows)
                  </div>
                  <div>
                    <strong>Embedding Cache:</strong> {formatHitRate(cacheStats.embedding_hits, cacheStats.embedding_misses)} ({cacheStats.embedding_cache_rows} rows)
                  </div>
                  <div>
                    <strong>Query LRU Cache:</strong> {formatHitRate(cacheStats.query_hits, cacheStats.query_misses)} ({cacheStats.query_cache_entries} entries, gen {cacheStats.index_generation})
                  </div>
                </div>
              ) : (
                <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
                  Click Refresh Cache Stats to inspect cache hit rates and storage sizes.
                </div>
              )}
            </div>

            <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "12px" }}>
              <div style={{ display: "flex", gap: "8px", flexWrap: "wrap" }}>
                <button type="button" className="btn btn-primary" onClick={onExportDiagnostics}>
                  Export Redacted Diagnostics
                </button>
                <button type="button" className="btn btn-danger-outline" onClick={onClearEmbeddings}>
                  Clear Vector Embeddings
                </button>
              </div>
              {diagnosticsJson && (
                <pre
                  style={{
                    margin: 0,
                    padding: "12px",
                    borderRadius: "8px",
                    background: "var(--surface-subtle)",
                    border: "1px solid var(--border)",
                    fontSize: "12px",
                    overflowX: "auto",
                    maxHeight: "300px",
                  }}
                >
                  {diagnosticsJson}
                </pre>
              )}
            </div>
          </div>
        )}

        {settingsTab === "about" && (
          <div className="panel" style={{ display: "flex", flexDirection: "column", gap: "10px" }}>
            <div>
              <strong style={{ fontSize: "16px" }}>Findora</strong>
              <span className="status-badge completed" style={{ marginLeft: "8px" }}>
                v0.1.3
              </span>
            </div>
            <p style={{ margin: 0, fontSize: "13px", color: "var(--text-secondary)" }}>
              Offline, local-first semantic and keyword filesystem search for Linux (KDE Plasma 6 Wayland).
            </p>
            <div style={{ fontSize: "12.5px", color: "var(--text-muted)" }}>
              Built with Rust, SQLite FTS5, sqlite-vec, Tree-sitter, local ONNX Runtime, and Tauri 2.
            </div>
          </div>
        )}
      </div>
    </div>
  );
}
