import { useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  LauncherSettings,
  LauncherStatePayload,
  RootSummary,
  ScanProgressEvent,
  ShortcutStatus,
} from "./types";

const DEFAULT_SETTINGS: LauncherSettings = {
  shortcut: "CTRL+SHIFT+space",
  start_hidden: false,
  hide_on_blur: false,
  exclusions: {
    excluded_dirs: [
      ".git",
      "node_modules",
      "target",
      "dist",
      "build",
      ".venv",
      "venv",
      "__pycache__",
      ".cache",
      "tmp",
      ".tmp",
    ],
    excluded_files: [".env", "id_rsa", "id_ed25519", "credentials.json"],
    excluded_extensions: ["pem", "key", "p12", "pfx"],
    excluded_prefixes: [".env."],
  },
};

type ViewMode = "launcher" | "folders" | "settings";

interface QuickAction {
  id: string;
  label: string;
  hint: string;
  run: () => void;
}

function formatTimestamp(ts: number | null): string {
  if (!ts) {
    return "Never scanned";
  }
  return new Date(ts * 1000).toLocaleString();
}

export function App() {
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [view, setView] = useState<ViewMode>("launcher");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [settings, setSettings] = useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [draftSettings, setDraftSettings] =
    useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [roots, setRoots] = useState<RootSummary[]>([]);
  const [manualPath, setManualPath] = useState("");
  const [rootError, setRootError] = useState<string | null>(null);
  const [shortcutStatus, setShortcutStatus] = useState<ShortcutStatus>({
    kind: "registering",
  });
  const [feedback, setFeedback] = useState<string | null>(null);

  const focusSearch = useCallback(() => {
    requestAnimationFrame(() => {
      inputRef.current?.focus();
    });
  }, []);

  const hideLauncher = useCallback(() => {
    void invoke("hide_launcher").catch(() => {});
  }, []);

  const refreshRoots = useCallback(() => {
    void invoke<RootSummary[]>("list_roots")
      .then((list) => setRoots(list))
      .catch(() => {});
  }, []);

  const retryShortcut = useCallback(() => {
    setFeedback(null);
    void invoke("retry_shortcut_registration").catch((err: unknown) => {
      setFeedback(`Retry failed: ${String(err)}`);
    });
  }, []);

  const addRootByPath = useCallback(
    (path: string) => {
      const trimmed = path.trim();
      if (!trimmed) {
        return;
      }
      setRootError(null);
      void invoke<RootSummary>("add_root", { path: trimmed })
        .then((added) => {
          setManualPath("");
          setRoots((prev) => [...prev, added]);
        })
        .catch((err: unknown) => {
          setRootError(String(err));
        });
    },
    []
  );

  const pickAndAddFolder = useCallback(() => {
    setRootError(null);
    void invoke<string | null>("pick_folder")
      .then((selected) => {
        if (selected) {
          addRootByPath(selected);
        }
      })
      .catch((err: unknown) => {
        setRootError(String(err));
      });
  }, [addRootByPath]);

  const quickActions: QuickAction[] = useMemo(
    () => [
      {
        id: "folders",
        label: `Manage Indexed Folders (${roots.length})`,
        hint: "Add / Scan / Pause",
        run: () => setView("folders"),
      },
      {
        id: "settings",
        label: "Launcher Settings & Exclusions",
        hint: "Ctrl+,",
        run: () => {
          setDraftSettings(settings);
          setView("settings");
        },
      },
      {
        id: "retry",
        label: "Re-register Wayland Global Shortcut",
        hint: settings.shortcut,
        run: retryShortcut,
      },
      {
        id: "hide",
        label: "Dismiss Launcher",
        hint: "Esc",
        run: hideLauncher,
      },
    ],
    [hideLauncher, retryShortcut, roots.length, settings]
  );

  useEffect(() => {
    focusSearch();

    void invoke<LauncherStatePayload>("get_launcher_state")
      .then((payload) => {
        setSettings(payload.settings);
        setDraftSettings(payload.settings);
        setShortcutStatus(payload.shortcut_status);
        setRoots(payload.roots);
      })
      .catch(() => {});

    const onWindowFocus = () => focusSearch();
    window.addEventListener("focus", onWindowFocus);

    let unlistenActivated: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;
    let unlistenProgress: (() => void) | undefined;

    void listen<string>("shortcut-activated", () => {
      setView("launcher");
      focusSearch();
    }).then((fn) => {
      unlistenActivated = fn;
    }).catch(() => {});

    void listen<ShortcutStatus>("shortcut-status", (event) => {
      setShortcutStatus(event.payload);
    }).then((fn) => {
      unlistenStatus = fn;
    }).catch(() => {});

    void listen<ScanProgressEvent>("scan-progress", (event) => {
      const p = event.payload;
      setRoots((prev) =>
        prev.map((r) =>
          r.id === p.root_id
            ? {
                ...r,
                status: p.status,
                file_count: p.files_discovered,
                dir_count: p.dirs_discovered,
                last_error: p.message,
              }
            : r
        )
      );
      if (p.status === "completed" || p.status === "failed" || p.status === "paused") {
        refreshRoots();
      }
    }).then((fn) => {
      unlistenProgress = fn;
    }).catch(() => {});

    return () => {
      window.removeEventListener("focus", onWindowFocus);
      unlistenActivated?.();
      unlistenStatus?.();
      unlistenProgress?.();
    };
  }, [focusSearch, refreshRoots]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        setView((prev) => {
          if (prev !== "settings") {
            setDraftSettings(settings);
            return "settings";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (view !== "launcher") {
          setView("launcher");
          focusSearch();
        } else {
          hideLauncher();
        }
        return;
      }

      if (view !== "launcher") {
        return;
      }

      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedIndex((prev) => (prev + 1) % quickActions.length);
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedIndex(
          (prev) => (prev - 1 + quickActions.length) % quickActions.length
        );
      } else if (event.key === "Enter" && query.trim().length === 0) {
        event.preventDefault();
        quickActions[selectedIndex]?.run();
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [focusSearch, hideLauncher, query, quickActions, selectedIndex, settings, view]);

  const handleSaveSettings = (event: React.FormEvent) => {
    event.preventDefault();
    setFeedback(null);
    void invoke<LauncherSettings>("update_settings", {
      newSettings: draftSettings,
    })
      .then((saved) => {
        setSettings(saved);
        setDraftSettings(saved);
        setFeedback("Settings saved.");
      })
      .catch((err: unknown) => {
        setFeedback(`Failed to save settings: ${String(err)}`);
      });
  };

  const totalFiles = roots.reduce((acc, r) => acc + r.file_count, 0);

  return (
    <div className="launcher-shell">
      <header className="search-bar">
        <input
          ref={inputRef}
          className="search-input"
          type="text"
          value={query}
          onChange={(e) => {
            setQuery(e.target.value);
            if (view !== "launcher") {
              setView("launcher");
            }
          }}
          placeholder="Describe what you're looking for..."
          aria-label="Search query"
          autoFocus
        />
        <button
          type="button"
          className={`icon-btn${view === "folders" ? " active" : ""}`}
          onClick={() => setView(view === "folders" ? "launcher" : "folders")}
        >
          Folders ({roots.length})
        </button>
        <button
          type="button"
          className={`icon-btn${view === "settings" ? " active" : ""}`}
          onClick={() => {
            if (view === "settings") {
              setView("launcher");
              focusSearch();
            } else {
              setDraftSettings(settings);
              setView("settings");
            }
          }}
        >
          Settings
        </button>
      </header>

      <main className="launcher-body">
        {view === "launcher" ? (
          <>
            {roots.length === 0 ? (
              <div className="notice-box">
                <strong>No folders selected yet:</strong> Findora only indexes
                directories you explicitly choose. Open{" "}
                <strong>Manage Indexed Folders</strong> to add your first
                folder.
              </div>
            ) : null}

            {query.trim().length > 0 ? (
              <div className="notice-box">
                <strong>{totalFiles} files discovered</strong> across{" "}
                {roots.length} root(s). Full-text and semantic retrieval will be
                enabled in Phases 3–4.
              </div>
            ) : null}

            {shortcutStatus.kind === "unavailable" ? (
              <div className="notice-box">
                <strong>Wayland Global Shortcut Unavailable:</strong>{" "}
                {shortcutStatus.reason}. Configure a manual KDE shortcut running{" "}
                <code>findora-desktop --activate</code>.
              </div>
            ) : null}

            <ul className="action-list" aria-label="Launcher actions">
              {quickActions.map((action, index) => (
                <li
                  key={action.id}
                  className={`action-item${index === selectedIndex ? " selected" : ""}`}
                  onClick={action.run}
                >
                  <span>{action.label}</span>
                  <span className="action-hint">{action.hint}</span>
                </li>
              ))}
            </ul>
          </>
        ) : view === "folders" ? (
          <>
            <div className="roots-toolbar">
              <button
                type="button"
                className="primary-btn"
                onClick={pickAndAddFolder}
              >
                Add Folder…
              </button>
              <input
                type="text"
                value={manualPath}
                onChange={(e) => setManualPath(e.target.value)}
                placeholder="/path/to/folder"
                aria-label="Folder path"
              />
              <button
                type="button"
                className="icon-btn"
                onClick={() => addRootByPath(manualPath)}
              >
                Add Path
              </button>
            </div>

            {rootError ? (
              <div className="notice-box error">{rootError}</div>
            ) : null}

            {roots.length === 0 ? (
              <div className="notice-box">
                No indexing roots configured. Click <strong>Add Folder…</strong>{" "}
                to choose a directory.
              </div>
            ) : (
              <ul className="root-list">
                {roots.map((root) => (
                  <li key={root.id} className="root-card">
                    <div className="root-header">
                      <span className="root-title">{root.display_name}</span>
                      <span className={`badge ${root.status}`}>
                        {root.status}
                      </span>
                    </div>
                    <div className="root-path">{root.path}</div>
                    {root.last_error ? (
                      <div className="notice-box error">{root.last_error}</div>
                    ) : null}
                    <div className="root-meta">
                      <span>
                        {root.file_count} files • {root.dir_count} dirs •{" "}
                        {formatTimestamp(root.last_scan_at)}
                      </span>
                      <div className="root-actions">
                        {root.paused ? (
                          <button
                            type="button"
                            className="icon-btn"
                            onClick={() => {
                              setRootError(null);
                              void invoke<RootSummary>("resume_root", {
                                rootId: root.id,
                              })
                                .then(refreshRoots)
                                .catch((err: unknown) =>
                                  setRootError(String(err))
                                );
                            }}
                          >
                            Resume
                          </button>
                        ) : (
                          <>
                            <button
                              type="button"
                              className="icon-btn"
                              onClick={() => {
                                setRootError(null);
                                void invoke("start_root_scan", {
                                  rootId: root.id,
                                }).catch((err: unknown) =>
                                  setRootError(String(err))
                                );
                              }}
                            >
                              Scan
                            </button>
                            <button
                              type="button"
                              className="icon-btn"
                              onClick={() => {
                                setRootError(null);
                                void invoke<RootSummary>("pause_root", {
                                  rootId: root.id,
                                })
                                  .then(refreshRoots)
                                  .catch((err: unknown) =>
                                    setRootError(String(err))
                                  );
                              }}
                            >
                              Pause
                            </button>
                          </>
                        )}
                        <button
                          type="button"
                          className="icon-btn danger"
                          onClick={() => {
                            setRootError(null);
                            void invoke("remove_root", { rootId: root.id })
                              .then(() =>
                                setRoots((prev) =>
                                  prev.filter((r) => r.id !== root.id)
                                )
                              )
                              .catch((err: unknown) =>
                                setRootError(String(err))
                              );
                          }}
                        >
                          Remove
                        </button>
                      </div>
                    </div>
                  </li>
                ))}
              </ul>
            )}
          </>
        ) : (
          <form className="settings-form" onSubmit={handleSaveSettings}>
            <label className="field">
              <span>Global Shortcut Trigger (XDG Portal format)</span>
              <input
                type="text"
                value={draftSettings.shortcut}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    shortcut: e.target.value,
                  })
                }
              />
            </label>

            <label className="field">
              <span>Excluded Directories (comma-separated)</span>
              <input
                type="text"
                value={draftSettings.exclusions.excluded_dirs.join(", ")}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    exclusions: {
                      ...draftSettings.exclusions,
                      excluded_dirs: e.target.value
                        .split(",")
                        .map((s) => s.trim())
                        .filter(Boolean),
                    },
                  })
                }
              />
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draftSettings.start_hidden}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    start_hidden: e.target.checked,
                  })
                }
              />
              <span>Start launcher hidden in background</span>
            </label>

            <label className="checkbox-row">
              <input
                type="checkbox"
                checked={draftSettings.hide_on_blur}
                onChange={(e) =>
                  setDraftSettings({
                    ...draftSettings,
                    hide_on_blur: e.target.checked,
                  })
                }
              />
              <span>Hide launcher when window loses focus</span>
            </label>

            <div className="settings-actions">
              <button type="submit" className="primary-btn">
                Save Settings
              </button>
              <button
                type="button"
                className="icon-btn"
                onClick={retryShortcut}
              >
                Retry Portal Registration
              </button>
            </div>

            {feedback ? <div className="notice-box">{feedback}</div> : null}

            <div className="notice-box">
              <strong>Manual KDE Shortcut Fallback:</strong> Bind a KDE System
              Settings custom shortcut to <code>findora-desktop --activate</code>.
            </div>
          </form>
        )}
      </main>

      <footer className="status-bar">
        <span>
          <span className={`status-dot ${shortcutStatus.kind}`} />
          {shortcutStatus.kind === "connected"
            ? `Shortcut: ${shortcutStatus.trigger}`
            : shortcutStatus.kind === "registering"
              ? "Registering shortcut…"
              : "Shortcut unavailable"}
        </span>
        <span>
          {roots.length} root(s) • {totalFiles} files • Esc hide
        </span>
      </footer>
    </div>
  );
}
