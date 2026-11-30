import { Fragment, useCallback, useEffect, useMemo, useRef, useState } from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  EntryType,
  LauncherSettings,
  LauncherStatePayload,
  MatchCategory,
  RootSummary,
  ScanProgressEvent,
  SearchFilters,
  SearchResponse,
  SearchResult,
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

const EMPTY_FILTERS: SearchFilters = {
  root_id: null,
  extension: null,
  entry_type: null,
  min_size_bytes: null,
  max_size_bytes: null,
  modified_after_ts: null,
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

function formatBytes(bytes: number): string {
  if (bytes < 1024) {
    return `${bytes} B`;
  }
  if (bytes < 1024 * 1024) {
    return `${(bytes / 1024).toFixed(1)} KB`;
  }
  return `${(bytes / (1024 * 1024)).toFixed(1)} MB`;
}

function formatCategory(cat: MatchCategory): string {
  switch (cat) {
    case "exact_filename":
      return "Exact Name";
    case "filename_prefix":
      return "Prefix";
    case "filename_substring":
      return "Filename";
    case "relative_path":
      return "Path";
    case "full_text":
      return "Content";
    case "metadata_filter":
      return "Filter";
  }
}

function renderHighlightedSnippet(snippet: string) {
  const parts = snippet.split(/(\[[^\]]+\])/g);
  return parts.map((part, idx) => {
    if (part.startsWith("[") && part.endsWith("]") && part.length > 2) {
      return <mark key={idx}>{part.slice(1, -1)}</mark>;
    }
    return <Fragment key={idx}>{part}</Fragment>;
  });
}

export function App() {
  const inputRef = useRef<HTMLInputElement>(null);
  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<SearchFilters>(EMPTY_FILTERS);
  const [extInput, setExtInput] = useState("");
  const [view, setView] = useState<ViewMode>("launcher");
  const [selectedIndex, setSelectedIndex] = useState(0);
  const [settings, setSettings] = useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [draftSettings, setDraftSettings] =
    useState<LauncherSettings>(DEFAULT_SETTINGS);
  const [roots, setRoots] = useState<RootSummary[]>([]);
  const [manualPath, setManualPath] = useState("");
  const [rootError, setRootError] = useState<string | null>(null);
  const [searchResults, setSearchResults] = useState<SearchResult[]>([]);
  const [searchMeta, setSearchMeta] = useState<{
    total: number;
    ms: number;
  } | null>(null);
  const [searching, setSearching] = useState(false);
  const [searchError, setSearchError] = useState<string | null>(null);
  const [actionFeedback, setActionFeedback] = useState<string | null>(null);
  const [shortcutStatus, setShortcutStatus] = useState<ShortcutStatus>({
    kind: "registering",
  });
  const [feedback, setFeedback] = useState<string | null>(null);

  const hasActiveSearch =
    query.trim().length > 0 ||
    filters.root_id !== null ||
    filters.entry_type !== null ||
    (filters.extension !== null && filters.extension.trim().length > 0);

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

  const addRootByPath = useCallback((path: string) => {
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
  }, []);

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

  const handleOpenResult = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke("open_result_path", { path }).catch((err: unknown) => {
      setActionFeedback(String(err));
    });
  }, []);

  const handleRevealResult = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke("reveal_result_path", { path }).catch((err: unknown) => {
      setActionFeedback(String(err));
    });
  }, []);

  const handleOpenFolder = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke("open_result_folder", { path }).catch((err: unknown) => {
      setActionFeedback(String(err));
    });
  }, []);

  const handleCopyPath = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke<string>("copy_result_path", { path })
      .then(async (validated) => {
        if (navigator.clipboard) {
          await navigator.clipboard.writeText(validated);
        }
        setActionFeedback(`Copied: ${validated}`);
      })
      .catch((err: unknown) => {
        setActionFeedback(String(err));
      });
  }, []);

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
    })
      .then((fn) => {
        unlistenActivated = fn;
      })
      .catch(() => {});

    void listen<ShortcutStatus>("shortcut-status", (event) => {
      setShortcutStatus(event.payload);
    })
      .then((fn) => {
        unlistenStatus = fn;
      })
      .catch(() => {});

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
      if (
        p.status === "completed" ||
        p.status === "failed" ||
        p.status === "paused"
      ) {
        refreshRoots();
      }
    })
      .then((fn) => {
        unlistenProgress = fn;
      })
      .catch(() => {});

    return () => {
      window.removeEventListener("focus", onWindowFocus);
      unlistenActivated?.();
      unlistenStatus?.();
      unlistenProgress?.();
    };
  }, [focusSearch, refreshRoots]);

  useEffect(() => {
    if (view !== "launcher" || !hasActiveSearch) {
      setSearchResults([]);
      setSearchMeta(null);
      setSearching(false);
      setSearchError(null);
      return;
    }

    setSearching(true);
    setSearchError(null);
    const timer = window.setTimeout(() => {
      void invoke<SearchResponse>("search", {
        query,
        filters,
        limit: 50,
      })
        .then((resp) => {
          setSearchResults(resp.results);
          setSearchMeta({
            total: resp.total_hits,
            ms: resp.query_time_ms,
          });
          setSelectedIndex(0);
        })
        .catch((err: unknown) => {
          setSearchError(String(err));
          setSearchResults([]);
        })
        .finally(() => {
          setSearching(false);
        });
    }, 120);

    return () => window.clearTimeout(timer);
  }, [filters, hasActiveSearch, query, view]);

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
        } else if (hasActiveSearch) {
          setQuery("");
          setFilters(EMPTY_FILTERS);
          setExtInput("");
          setSelectedIndex(0);
        } else {
          hideLauncher();
        }
        return;
      }

      if (view !== "launcher") {
        return;
      }

      const listLen = hasActiveSearch
        ? searchResults.length
        : quickActions.length;
      if (listLen === 0) {
        return;
      }

      if (event.key === "ArrowDown") {
        event.preventDefault();
        setSelectedIndex((prev) => (prev + 1) % listLen);
      } else if (event.key === "ArrowUp") {
        event.preventDefault();
        setSelectedIndex((prev) => (prev - 1 + listLen) % listLen);
      } else if (event.key === "Enter") {
        if (hasActiveSearch) {
          const hit = searchResults[selectedIndex];
          if (hit) {
            event.preventDefault();
            handleOpenResult(hit.absolute_path);
          }
        } else {
          event.preventDefault();
          quickActions[selectedIndex]?.run();
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    focusSearch,
    handleOpenResult,
    hasActiveSearch,
    hideLauncher,
    quickActions,
    searchResults,
    selectedIndex,
    settings,
    view,
  ]);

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
          placeholder="Search files, folders, or contents (e.g. syllabus ext:pdf)..."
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

      {view === "launcher" ? (
        <div className="filter-bar">
          <select
            className="filter-select"
            aria-label="Filter by root"
            value={filters.root_id ?? ""}
            onChange={(e) =>
              setFilters({
                ...filters,
                root_id: e.target.value ? Number(e.target.value) : null,
              })
            }
          >
            <option value="">All Roots</option>
            {roots.map((r) => (
              <option key={r.id} value={r.id}>
                {r.display_name}
              </option>
            ))}
          </select>

          <select
            className="filter-select"
            aria-label="Filter by type"
            value={filters.entry_type ?? ""}
            onChange={(e) =>
              setFilters({
                ...filters,
                entry_type: (e.target.value || null) as EntryType | null,
              })
            }
          >
            <option value="">All Types</option>
            <option value="file">Files</option>
            <option value="directory">Folders</option>
          </select>

          <input
            className="filter-input"
            type="text"
            value={extInput}
            onChange={(e) => {
              const v = e.target.value;
              setExtInput(v);
              setFilters({
                ...filters,
                extension: v.trim() ? v.trim() : null,
              });
            }}
            placeholder="ext (pdf, rs…)"
            aria-label="Filter by extension"
          />

          <span className="filter-meta">
            {searching
              ? "Searching…"
              : searchMeta
                ? `${searchMeta.total} hit(s) • ${searchMeta.ms.toFixed(1)} ms`
                : ""}
          </span>
        </div>
      ) : null}

      <main className="launcher-body">
        {view === "launcher" ? (
          <>
            {actionFeedback ? (
              <div className="notice-box">{actionFeedback}</div>
            ) : null}

            {searchError ? (
              <div className="notice-box error">{searchError}</div>
            ) : null}

            {hasActiveSearch ? (
              searching && searchResults.length === 0 ? (
                <div className="notice-box">Searching local index…</div>
              ) : searchResults.length === 0 ? (
                <div className="notice-box">
                  No matching files or content found for{" "}
                  <strong>{query || "selected filters"}</strong>.
                </div>
              ) : (
                <ul className="result-list" aria-label="Search results">
                  {searchResults.map((item, idx) => (
                    <li
                      key={item.entry_id}
                      className={`result-card${idx === selectedIndex ? " selected" : ""}`}
                      onClick={() => setSelectedIndex(idx)}
                      onDoubleClick={() => handleOpenResult(item.absolute_path)}
                    >
                      <div className="result-top">
                        <span className="result-name">{item.name}</span>
                        <span className={`badge ${item.match_category}`}>
                          {formatCategory(item.match_category)}
                        </span>
                      </div>
                      <div className="result-path">
                        {item.root_name}/{item.relative_path} •{" "}
                        {formatBytes(item.size_bytes)}
                      </div>
                      {item.snippet ? (
                        <div className="result-snippet">
                          {renderHighlightedSnippet(item.snippet)}
                        </div>
                      ) : null}
                      <div className="result-bottom">
                        <span>{item.match_reason}</span>
                        <div
                          className="result-actions"
                          onClick={(e) => e.stopPropagation()}
                        >
                          <button
                            type="button"
                            className="icon-btn"
                            onClick={() => handleOpenResult(item.absolute_path)}
                          >
                            Open
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            onClick={() =>
                              handleRevealResult(item.absolute_path)
                            }
                          >
                            Reveal
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            onClick={() => handleOpenFolder(item.absolute_path)}
                          >
                            Folder
                          </button>
                          <button
                            type="button"
                            className="icon-btn"
                            onClick={() => handleCopyPath(item.absolute_path)}
                          >
                            Copy
                          </button>
                        </div>
                      </div>
                    </li>
                  ))}
                </ul>
              )
            ) : (
              <>
                {roots.length === 0 ? (
                  <div className="notice-box">
                    <strong>No folders selected yet:</strong> Open{" "}
                    <strong>Manage Indexed Folders</strong> to add folders for
                    offline metadata and full-text search.
                  </div>
                ) : null}

                {shortcutStatus.kind === "unavailable" ? (
                  <div className="notice-box">
                    <strong>Wayland Global Shortcut Unavailable:</strong>{" "}
                    {shortcutStatus.reason}. Configure a manual KDE shortcut
                    running <code>findora-desktop --activate</code>.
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
            )}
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
          {roots.length} root(s) • {totalFiles} files • Enter open • Esc hide
        </span>
      </footer>
    </div>
  );
}
