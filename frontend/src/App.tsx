import {
  Fragment,
  useCallback,
  useEffect,
  useMemo,
  useRef,
  useState,
} from "react";
import { invoke } from "@tauri-apps/api/core";
import { listen } from "@tauri-apps/api/event";
import type {
  EmbeddingIndexStats,
  EmbeddingProgressEvent,
  EntryType,
  LauncherSettings,
  LauncherStatePayload,
  MatchCategory,
  ModelStatus,
  RootSummary,
  RootSyncStatus,
  ScanProgressEvent,
  SearchFilters,
  SearchMode,
  SearchResponse,
  SearchResult,
  ShortcutStatus,
  SyncStatusPayload,
  ThemePreference,
} from "./types";

const DEFAULT_SETTINGS: LauncherSettings = {
  shortcut: "CTRL+SHIFT+space",
  start_hidden: false,
  hide_on_blur: false,
  hide_after_open: true,
  default_search_mode: "hybrid",
  search_result_limit: 25,
  theme: "system",
  onboarding_completed: false,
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
  model_dir: null,
  expected_model_sha256:
    "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
  embedding_batch_size: 16,
  chunk_config: {
    chunk_chars: 800,
    overlap_chars: 160,
    min_chunk_chars: 40,
  },
  monitoring_enabled: true,
  debounce_ms: 250,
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
type SettingsTab =
  | "general"
  | "search"
  | "ai"
  | "exclusions"
  | "monitoring"
  | "about";

interface QuickAction {
  id: string;
  label: string;
  hint: string;
  run: () => void;
}

interface ResultActionItem {
  id: string;
  label: string;
  hint: string;
  run: (item: SearchResult) => void;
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
    case "symbol_exact":
      return "Symbol";
    case "symbol_signature":
      return "Signature";
    case "document_heading":
      return "Heading";
    case "import_match":
      return "Import";
    case "full_text":
      return "Keyword";
    case "semantic":
      return "Semantic";
    case "hybrid":
      return "Hybrid";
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
  const [searchMode, setSearchMode] = useState<SearchMode>("hybrid");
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
  const [modelStatus, setModelStatus] = useState<ModelStatus | null>(null);
  const [embStats, setEmbStats] = useState<EmbeddingIndexStats>({
    total_chunks: 0,
    total_vectors: 0,
    embedded_files: 0,
    pending_files: 0,
  });
  const [embProgress, setEmbProgress] =
    useState<EmbeddingProgressEvent | null>(null);
  const [syncStatus, setSyncStatus] = useState<SyncStatusPayload>({
    monitoring_enabled: true,
    roots: [],
  });
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [actionMenuOpen, setActionMenuOpen] = useState(false);
  const [actionMenuIndex, setActionMenuIndex] = useState(0);
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const resultRefs = useRef<(HTMLLIElement | null)[]>([]);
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

  const refreshEmbStats = useCallback(() => {
    void invoke<EmbeddingIndexStats>("get_embedding_stats")
      .then((s) => setEmbStats(s))
      .catch(() => {});
  }, []);

  const refreshSyncStatus = useCallback(() => {
    void invoke<SyncStatusPayload>("get_sync_status")
      .then((s) => setSyncStatus(s))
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

  const handleOpenResult = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_result_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) {
            hideLauncher();
          }
        })
        .catch((err: unknown) => {
          setActionFeedback(String(err));
        });
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleRevealResult = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("reveal_result_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) {
            hideLauncher();
          }
        })
        .catch((err: unknown) => {
          setActionFeedback(String(err));
        });
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleOpenFolder = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_result_folder", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) {
            hideLauncher();
          }
        })
        .catch((err: unknown) => {
          setActionFeedback(String(err));
        });
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleOpenTerminal = useCallback(
    (path: string) => {
      setActionFeedback(null);
      void invoke("open_terminal_path", { path })
        .then(() => {
          setActionMenuOpen(false);
          if (settings.hide_after_open) {
            hideLauncher();
          }
        })
        .catch((err: unknown) => {
          setActionFeedback(String(err));
        });
    },
    [hideLauncher, settings.hide_after_open]
  );

  const handleCopyPath = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke<string>("copy_result_path", { path })
      .then(async (validated) => {
        if (navigator.clipboard) {
          await navigator.clipboard.writeText(validated);
        }
        setActionMenuOpen(false);
        setActionFeedback(`Copied path: ${validated}`);
      })
      .catch((err: unknown) => {
        setActionFeedback(String(err));
      });
  }, []);

  const handleCopyRelativePath = useCallback((path: string) => {
    setActionFeedback(null);
    void invoke<string>("get_relative_result_path", { path })
      .then(async (rel) => {
        if (navigator.clipboard) {
          await navigator.clipboard.writeText(rel);
        }
        setActionMenuOpen(false);
        setActionFeedback(`Copied relative path: ${rel}`);
      })
      .catch((err: unknown) => {
        setActionFeedback(String(err));
      });
  }, []);

  const resultActions: ResultActionItem[] = useMemo(
    () => [
      {
        id: "open",
        label: "Open File / Folder",
        hint: "Enter",
        run: (item) => handleOpenResult(item.absolute_path),
      },
      {
        id: "reveal",
        label: "Reveal in File Manager",
        hint: "Ctrl+Enter",
        run: (item) => handleRevealResult(item.absolute_path),
      },
      {
        id: "folder",
        label: "Open Containing Folder",
        hint: "Folder",
        run: (item) => handleOpenFolder(item.absolute_path),
      },
      {
        id: "terminal",
        label: "Open Terminal Here",
        hint: "Ctrl+T",
        run: (item) => handleOpenTerminal(item.absolute_path),
      },
      {
        id: "copy-abs",
        label: "Copy Absolute Path",
        hint: "Ctrl+Shift+C",
        run: (item) => handleCopyPath(item.absolute_path),
      },
      {
        id: "copy-rel",
        label: "Copy Relative Path",
        hint: "Ctrl+Alt+C",
        run: (item) => handleCopyRelativePath(item.absolute_path),
      },
    ],
    [
      handleCopyPath,
      handleCopyRelativePath,
      handleOpenFolder,
      handleOpenResult,
      handleOpenTerminal,
      handleRevealResult,
    ]
  );

  const persistPartialSettings = useCallback(
    (patch: Partial<LauncherSettings>) => {
      const next = { ...settings, ...patch };
      void invoke<LauncherSettings>("update_settings", { newSettings: next })
        .then((saved) => {
          setSettings(saved);
          setDraftSettings(saved);
        })
        .catch(() => {});
    },
    [settings]
  );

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
        label: "Settings, Local Model & Semantic Index",
        hint: "Ctrl+,",
        run: () => {
          setDraftSettings(settings);
          refreshEmbStats();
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
    [hideLauncher, refreshEmbStats, retryShortcut, roots.length, settings]
  );

  useEffect(() => {
    focusSearch();

    void invoke<LauncherStatePayload>("get_launcher_state")
      .then((payload) => {
        setSettings(payload.settings);
        setDraftSettings(payload.settings);
        setSearchMode(payload.settings.default_search_mode);
        setShortcutStatus(payload.shortcut_status);
        setRoots(payload.roots);
        setModelStatus(payload.model_status);
        setEmbStats(payload.embedding_stats);
        setSyncStatus(payload.sync_status);
      })
      .catch(() => {});

    const onWindowFocus = () => focusSearch();
    window.addEventListener("focus", onWindowFocus);

    let unlistenActivated: (() => void) | undefined;
    let unlistenStatus: (() => void) | undefined;
    let unlistenProgress: (() => void) | undefined;
    let unlistenModel: (() => void) | undefined;
    let unlistenEmb: (() => void) | undefined;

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

    void listen<ModelStatus>("model-status", (event) => {
      setModelStatus(event.payload);
    })
      .then((fn) => {
        unlistenModel = fn;
      })
      .catch(() => {});

    void listen<EmbeddingProgressEvent>("embedding-progress", (event) => {
      setEmbProgress(event.payload);
      if (
        event.payload.status === "completed" ||
        event.payload.status === "paused" ||
        event.payload.status === "cancelled" ||
        event.payload.status === "failed"
      ) {
        refreshEmbStats();
      }
    })
      .then((fn) => {
        unlistenEmb = fn;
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
        refreshEmbStats();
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
      unlistenModel?.();
      unlistenEmb?.();
    };
  }, [focusSearch, refreshEmbStats, refreshRoots]);

  useEffect(() => {
    if (settings.theme === "system") {
      delete document.documentElement.dataset.theme;
    } else {
      document.documentElement.dataset.theme = settings.theme;
    }
  }, [settings.theme]);

  useEffect(() => {
    void invoke("resize_launcher_window", {
      expanded: view !== "launcher",
    }).catch(() => {});
  }, [view]);

  useEffect(() => {
    resultRefs.current[selectedIndex]?.scrollIntoView({ block: "nearest" });
  }, [selectedIndex, searchResults.length]);

  useEffect(() => {
    if (view !== "launcher" || !hasActiveSearch) {
      setSearchResults([]);
      setSearchMeta(null);
      setSearching(false);
      setSearchError(null);
      setActionMenuOpen(false);
      return;
    }

    setSearching(true);
    setSearchError(null);
    const timer = window.setTimeout(() => {
      void invoke<SearchResponse>("search", {
        query,
        filters,
        mode: searchMode,
        limit: settings.search_result_limit || 25,
      })
        .then((resp) => {
          setSearchResults(resp.results);
          setSearchMeta({
            total: resp.total_hits,
            ms: resp.query_time_ms,
          });
          setSelectedIndex(0);
          setActionMenuOpen(false);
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
  }, [
    filters,
    hasActiveSearch,
    query,
    searchMode,
    settings.search_result_limit,
    view,
  ]);

  useEffect(() => {
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.ctrlKey && event.key === ",") {
        event.preventDefault();
        setActionMenuOpen(false);
        setView((prev) => {
          if (prev !== "settings") {
            setDraftSettings(settings);
            refreshEmbStats();
            return "settings";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "f") {
        event.preventDefault();
        setActionMenuOpen(false);
        setView((prev) => {
          if (prev !== "folders") {
            refreshSyncStatus();
            return "folders";
          }
          focusSearch();
          return "launcher";
        });
        return;
      }

      if (event.key === "Escape") {
        event.preventDefault();
        if (actionMenuOpen) {
          setActionMenuOpen(false);
          focusSearch();
        } else if (view !== "launcher") {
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

      const activeHit = hasActiveSearch ? searchResults[selectedIndex] : null;

      if (
        activeHit &&
        ((event.ctrlKey && event.key.toLowerCase() === "k") ||
          (event.shiftKey && event.key === "Enter") ||
          event.key === "F10")
      ) {
        event.preventDefault();
        setActionMenuIndex(0);
        setActionMenuOpen((prev) => !prev);
        return;
      }

      if (actionMenuOpen && activeHit) {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          setActionMenuIndex((prev) => (prev + 1) % resultActions.length);
          return;
        }
        if (event.key === "ArrowUp") {
          event.preventDefault();
          setActionMenuIndex(
            (prev) => (prev - 1 + resultActions.length) % resultActions.length
          );
          return;
        }
        if (event.key === "Enter") {
          event.preventDefault();
          resultActions[actionMenuIndex]?.run(activeHit);
          return;
        }
      }

      if (activeHit && event.ctrlKey && !event.shiftKey && event.key === "Enter") {
        event.preventDefault();
        handleRevealResult(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && !event.shiftKey && event.key.toLowerCase() === "t") {
        event.preventDefault();
        handleOpenTerminal(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && event.shiftKey && event.key.toLowerCase() === "c") {
        event.preventDefault();
        handleCopyPath(activeHit.absolute_path);
        return;
      }
      if (activeHit && event.ctrlKey && event.altKey && event.key.toLowerCase() === "c") {
        event.preventDefault();
        handleCopyRelativePath(activeHit.absolute_path);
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
        if (hasActiveSearch && activeHit) {
          event.preventDefault();
          handleOpenResult(activeHit.absolute_path);
        } else if (!hasActiveSearch) {
          event.preventDefault();
          quickActions[selectedIndex]?.run();
        }
      }
    };

    window.addEventListener("keydown", onKeyDown);
    return () => window.removeEventListener("keydown", onKeyDown);
  }, [
    actionMenuIndex,
    actionMenuOpen,
    focusSearch,
    handleCopyPath,
    handleCopyRelativePath,
    handleOpenResult,
    handleOpenTerminal,
    handleRevealResult,
    hasActiveSearch,
    hideLauncher,
    quickActions,
    refreshEmbStats,
    refreshSyncStatus,
    resultActions,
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

  const syncByRootId = useMemo(() => {
    const map = new Map<number, RootSyncStatus>();
    for (const st of syncStatus.roots) {
      map.set(st.root_id, st);
    }
    return map;
  }, [syncStatus.roots]);

  useEffect(() => {
    if (view !== "folders") {
      return;
    }
    refreshSyncStatus();
    const id = window.setInterval(refreshSyncStatus, 2000);
    return () => window.clearInterval(id);
  }, [view, refreshSyncStatus]);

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
          placeholder="Describe what you're looking for or type keywords..."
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
              refreshEmbStats();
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
            aria-label="Search mode"
            value={searchMode}
            onChange={(e) => setSearchMode(e.target.value as SearchMode)}
          >
            <option value="hybrid">Hybrid</option>
            <option value="keyword_only">Keyword</option>
            <option value="semantic_only">Semantic</option>
          </select>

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
              <div className="notice-box" role="status" aria-live="polite">
                {actionFeedback}
              </div>
            ) : null}

            {searchError ? (
              <div className="notice-box error" role="alert">
                {searchError}
              </div>
            ) : null}

            {hasActiveSearch ? (
              roots.length === 0 ? (
                <div className="notice-box">
                  <strong>No indexed folders yet.</strong> Add a folder in{" "}
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => setView("folders")}
                  >
                    Folders
                  </button>{" "}
                  so Findora can search your files offline.
                </div>
              ) : searching && searchResults.length === 0 ? (
                <div className="notice-box" role="status" aria-live="polite">
                  Searching local index…
                </div>
              ) : searchResults.length === 0 ? (
                <div className="notice-box">
                  No matching files or content found for{" "}
                  <strong>{query || "selected filters"}</strong>.
                  {modelStatus && !modelStatus.loaded
                    ? " (Semantic search unavailable: local model not loaded; using keyword/metadata search.)"
                    : ""}
                  {roots.some((r) => r.status === "scanning")
                    ? " Indexing is currently in progress."
                    : ""}
                </div>
              ) : (
                <>
                  <ul
                    className="result-list"
                    role="listbox"
                    aria-label="Search results"
                  >
                    {searchResults.map((item, idx) => (
                      <li
                        key={item.entry_id}
                        ref={(el) => {
                          resultRefs.current[idx] = el;
                        }}
                        role="option"
                        aria-selected={idx === selectedIndex}
                        className={`result-card${idx === selectedIndex ? " selected" : ""}`}
                        onClick={() => {
                          setSelectedIndex(idx);
                          setActionMenuOpen(false);
                        }}
                        onDoubleClick={() =>
                          handleOpenResult(item.absolute_path)
                        }
                      >
                        <div className="result-top">
                          <div className="result-title-group">
                            <span className={`kind-pill ${item.entry_type}`}>
                              {item.entry_type === "directory"
                                ? "Folder"
                                : item.extension
                                  ? `.${item.extension}`
                                  : "File"}
                            </span>
                            <span className="result-name">{item.name}</span>
                          </div>
                          <div className="result-badges">
                            {item.structured?.symbol_name ? (
                              <span className="kind-pill">Symbol</span>
                            ) : item.structured?.section_heading ? (
                              <span className="kind-pill">Section</span>
                            ) : null}
                            <span className={`badge ${item.match_category}`}>
                              {formatCategory(item.match_category)}
                            </span>
                          </div>
                        </div>
                        <div className="result-path">
                          {item.root_name}/{item.relative_path} •{" "}
                          {formatBytes(item.size_bytes)}
                        </div>
                        {item.structured ? (
                          <div className="result-structured">
                            {item.structured.symbol_name
                              ? `${item.structured.language ?? "code"} • ${item.structured.symbol_kind ?? "symbol"} ${item.structured.symbol_name}${item.structured.start_line ? ` (L${item.structured.start_line}–L${item.structured.end_line ?? item.structured.start_line})` : ""}`
                              : item.structured.section_heading
                                ? `${item.structured.page_number ? `Page ${item.structured.page_number} • ` : ""}Section: ${item.structured.section_heading}`
                                : null}
                          </div>
                        ) : null}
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
                              onClick={() =>
                                handleOpenResult(item.absolute_path)
                              }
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
                              onClick={() =>
                                handleOpenTerminal(item.absolute_path)
                              }
                            >
                              Terminal
                            </button>
                            <button
                              type="button"
                              className="icon-btn"
                              aria-haspopup="menu"
                              aria-expanded={
                                actionMenuOpen && idx === selectedIndex
                              }
                              onClick={() => {
                                setSelectedIndex(idx);
                                setActionMenuIndex(0);
                                setActionMenuOpen((prev) =>
                                  idx === selectedIndex ? !prev : true
                                );
                              }}
                            >
                              Actions ▾
                            </button>
                          </div>
                        </div>
                      </li>
                    ))}
                  </ul>

                  {actionMenuOpen && searchResults[selectedIndex] ? (
                    <div className="action-menu-backdrop">
                      <div
                        className="action-menu"
                        role="menu"
                        aria-label="Selected result actions"
                      >
                        <div className="action-menu-header">
                          <span>
                            Actions for{" "}
                            <strong>
                              {searchResults[selectedIndex].name}
                            </strong>
                          </span>
                          <span className="kbd-hint">Esc close</span>
                        </div>
                        {resultActions.map((act, actIdx) => (
                          <button
                            key={act.id}
                            type="button"
                            role="menuitem"
                            className={`action-menu-item${actIdx === actionMenuIndex ? " selected" : ""}`}
                            onClick={() =>
                              act.run(searchResults[selectedIndex])
                            }
                          >
                            <span>{act.label}</span>
                            <span className="kbd-hint">{act.hint}</span>
                          </button>
                        ))}
                      </div>
                    </div>
                  ) : null}
                </>
              )
            ) : (
              <>
                {!settings.onboarding_completed && roots.length === 0 ? (
                  <section
                    className="onboarding-card"
                    aria-label="Welcome to Findora"
                  >
                    <h2>Welcome to Findora (100% Local &amp; Offline)</h2>
                    <p style={{ margin: "0 0 0.35rem 0" }}>
                      Findora searches only the folders you explicitly select —
                      never your entire disk, and never sends data over the
                      network.
                    </p>
                    <ul>
                      <li>
                        <strong>Step 1:</strong> Add your first folder to
                        index names, metadata, code symbols, and document text.
                      </li>
                      <li>
                        <strong>Step 2:</strong> Optionally configure a local
                        ONNX model in Settings → Local AI for semantic search.
                      </li>
                      <li>
                        <strong>Step 3:</strong> Press{" "}
                        <span className="kbd-hint">{settings.shortcut}</span>{" "}
                        anytime to toggle Findora.
                      </li>
                    </ul>
                    <div className="settings-actions">
                      <button
                        type="button"
                        className="primary-btn"
                        onClick={() => {
                          persistPartialSettings({
                            onboarding_completed: true,
                          });
                          setView("folders");
                          pickAndAddFolder();
                        }}
                      >
                        Add First Folder…
                      </button>
                      <button
                        type="button"
                        className="icon-btn"
                        onClick={() =>
                          persistPartialSettings({
                            onboarding_completed: true,
                          })
                        }
                      >
                        Dismiss
                      </button>
                    </div>
                  </section>
                ) : roots.length === 0 ? (
                  <div className="notice-box">
                    <strong>No folders selected yet:</strong> Open{" "}
                    <strong>Manage Indexed Folders</strong> to add folders for
                    offline metadata, full-text, and semantic search.
                  </div>
                ) : null}

                {modelStatus && !modelStatus.loaded ? (
                  <div className="notice-box">
                    <strong>Keyword-only mode:</strong> Local embedding model is
                    not loaded ({modelStatus.error ?? "missing model files"}).
                    Metadata and FTS5 search remain fully active.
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

            <div className="notice-box">
              <strong>Live Filesystem Monitoring:</strong>{" "}
              {syncStatus.monitoring_enabled ? "Enabled (inotify)" : "Paused"}{" "}
              <button
                type="button"
                className="icon-btn"
                onClick={() => {
                  setRootError(null);
                  void invoke<SyncStatusPayload>("set_monitoring_enabled", {
                    enabled: !syncStatus.monitoring_enabled,
                  })
                    .then((st) => {
                      setSyncStatus(st);
                      setSettings((prev) => ({
                        ...prev,
                        monitoring_enabled: st.monitoring_enabled,
                      }));
                      setDraftSettings((prev) => ({
                        ...prev,
                        monitoring_enabled: st.monitoring_enabled,
                      }));
                    })
                    .catch((err: unknown) => setRootError(String(err)));
                }}
              >
                {syncStatus.monitoring_enabled
                  ? "Pause Monitoring"
                  : "Enable Monitoring"}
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
                {roots.map((root) => {
                  const rSync = syncByRootId.get(root.id);
                  return (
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
                      {rSync?.last_error ? (
                        <div className="notice-box error">
                          Sync warning: {rSync.last_error}
                        </div>
                      ) : null}
                      <div className="root-meta">
                        <span>
                          {root.file_count} files • {root.dir_count} dirs •{" "}
                          {formatTimestamp(root.last_scan_at)}
                          {rSync ? (
                            <>
                              {" "}
                              •{" "}
                              {rSync.watch_active
                                ? `Watching (${rSync.watched_dirs} dirs)`
                                : "Watcher stopped"}
                              {rSync.pending_events > 0 ||
                              rSync.processing_files > 0
                                ? ` • ${rSync.pending_events} queued / ${rSync.processing_files} syncing`
                                : ""}
                              {rSync.overflow_count > 0
                                ? ` • ${rSync.overflow_count} overflow(s)`
                                : ""}
                              {rSync.needs_reconcile
                                ? " • Reconcile needed"
                                : ""}
                              {rSync.last_sync_at
                                ? ` • Synced ${formatTimestamp(rSync.last_sync_at)}`
                                : ""}
                            </>
                          ) : null}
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
                                  .then(() => {
                                    refreshRoots();
                                    refreshSyncStatus();
                                  })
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
                                  void invoke("trigger_root_reconcile", {
                                    rootId: root.id,
                                  })
                                    .then(refreshSyncStatus)
                                    .catch((err: unknown) =>
                                      setRootError(String(err))
                                    );
                                }}
                              >
                                Reconcile
                              </button>
                              <button
                                type="button"
                                className="icon-btn"
                                onClick={() => {
                                  setRootError(null);
                                  void invoke<RootSummary>("pause_root", {
                                    rootId: root.id,
                                  })
                                    .then(() => {
                                      refreshRoots();
                                      refreshSyncStatus();
                                    })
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
                                .then(() => {
                                  setRoots((prev) =>
                                    prev.filter((r) => r.id !== root.id)
                                  );
                                  refreshSyncStatus();
                                })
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
                  );
                })}
              </ul>
            )}
          </>
        ) : (
          <form className="settings-form" onSubmit={handleSaveSettings}>
            <div
              className="settings-tabs"
              role="tablist"
              aria-label="Settings sections"
            >
              {(
                [
                  ["general", "General"],
                  ["search", "Search"],
                  ["ai", "Local AI"],
                  ["exclusions", "Exclusions"],
                  ["monitoring", "Monitoring"],
                  ["about", "About"],
                ] as [SettingsTab, string][]
              ).map(([tabId, label]) => (
                <button
                  key={tabId}
                  type="button"
                  role="tab"
                  aria-selected={settingsTab === tabId}
                  className="tab-btn"
                  onClick={() => setSettingsTab(tabId)}
                >
                  {label}
                </button>
              ))}
            </div>

            {settingsTab === "general" ? (
              <>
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
                  <span>Theme Preference</span>
                  <select
                    value={draftSettings.theme}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        theme: e.target.value as ThemePreference,
                      })
                    }
                  >
                    <option value="system">System Default</option>
                    <option value="dark">Dark</option>
                    <option value="light">Light</option>
                  </select>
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

                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.hide_after_open}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        hide_after_open: e.target.checked,
                      })
                    }
                  />
                  <span>Hide launcher after opening a result</span>
                </label>

                <div className="settings-actions">
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={retryShortcut}
                  >
                    Retry Portal Registration
                  </button>
                </div>
              </>
            ) : null}

            {settingsTab === "search" ? (
              <>
                <label className="field">
                  <span>Default Search Mode</span>
                  <select
                    value={draftSettings.default_search_mode}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        default_search_mode: e.target.value as SearchMode,
                      })
                    }
                  >
                    <option value="hybrid">
                      Hybrid (Keyword + Semantic + Structure)
                    </option>
                    <option value="keyword_only">Keyword &amp; Metadata Only</option>
                    <option value="semantic_only">Semantic Vectors Only</option>
                  </select>
                </label>

                <label className="field">
                  <span>Max Results Per Query (5–100)</span>
                  <input
                    type="number"
                    min={5}
                    max={100}
                    value={draftSettings.search_result_limit}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        search_result_limit: Number(e.target.value) || 25,
                      })
                    }
                  />
                </label>

                <div className="notice-box">
                  <strong>Keyboard Shortcuts:</strong>{" "}
                  <span className="kbd-hint">↑/↓</span> Select •{" "}
                  <span className="kbd-hint">Enter</span> Open •{" "}
                  <span className="kbd-hint">Ctrl+K</span> Action Menu •{" "}
                  <span className="kbd-hint">Ctrl+Enter</span> Reveal •{" "}
                  <span className="kbd-hint">Ctrl+T</span> Terminal •{" "}
                  <span className="kbd-hint">Ctrl+Shift+C</span> Copy Path •{" "}
                  <span className="kbd-hint">Ctrl+Alt+C</span> Relative Path
                </div>
              </>
            ) : null}

            {settingsTab === "ai" ? (
              <>
                <div className="notice-box">
                  <strong>
                    Local Model (
                    {modelStatus?.model_id ?? "BAAI/bge-small-en-v1.5"}):
                  </strong>{" "}
                  {modelStatus?.loaded
                    ? `Loaded (${modelStatus.dimensions}d, verified=${String(modelStatus.verified)})`
                    : `Not loaded — ${modelStatus?.error ?? "unavailable"}`}
                  <br />
                  <span>
                    Dir: <code>{modelStatus?.model_dir ?? "default"}</code> •
                    License: {modelStatus?.license ?? "MIT"}
                  </span>
                  <br />
                  <span>
                    Semantic Index: {embStats.embedded_files} embedded •{" "}
                    {embStats.pending_files} pending • {embStats.total_chunks}{" "}
                    chunks / {embStats.total_vectors} vectors
                  </span>
                  {embProgress ? (
                    <div>
                      Job: {embProgress.status} ({embProgress.files_processed}{" "}
                      files, {embProgress.chunks_embedded} chunks
                      {embProgress.message ? `, ${embProgress.message}` : ""})
                    </div>
                  ) : null}
                </div>

                <div className="settings-actions">
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => {
                      setFeedback(null);
                      void invoke<ModelStatus>("reload_model")
                        .then((st) => {
                          setModelStatus(st);
                          setFeedback(
                            st.loaded
                              ? "Local model verified and loaded."
                              : `Model unavailable: ${st.error ?? "unknown"}`
                          );
                        })
                        .catch((err: unknown) => setFeedback(String(err)));
                    }}
                  >
                    Verify &amp; Load Model
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => {
                      void invoke<ModelStatus>("unload_model").then(
                        setModelStatus
                      );
                    }}
                  >
                    Unload Model
                  </button>
                  <button
                    type="button"
                    className="primary-btn"
                    onClick={() => {
                      setFeedback(null);
                      void invoke("start_embedding_index", {
                        rootId: null,
                      }).catch((err: unknown) => setFeedback(String(err)));
                    }}
                  >
                    Index Embeddings
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => void invoke("pause_embedding_index")}
                  >
                    Pause
                  </button>
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => {
                      void invoke("resume_embedding_index").catch(
                        (err: unknown) => setFeedback(String(err))
                      );
                    }}
                  >
                    Resume
                  </button>
                  <button
                    type="button"
                    className="icon-btn danger"
                    onClick={() => {
                      void invoke<EmbeddingIndexStats>(
                        "clear_embedding_index"
                      ).then((st) => {
                        setEmbStats(st);
                        setFeedback("Cleared semantic vectors.");
                      });
                    }}
                  >
                    Clear Vectors
                  </button>
                </div>

                <label className="field">
                  <span>
                    Local Model Directory (leave blank for default XDG path)
                  </span>
                  <input
                    type="text"
                    value={draftSettings.model_dir ?? ""}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        model_dir: e.target.value.trim()
                          ? e.target.value
                          : null,
                      })
                    }
                    placeholder="~/.local/share/findora/models/bge-small-en-v1.5"
                  />
                </label>
              </>
            ) : null}

            {settingsTab === "exclusions" ? (
              <>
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

                <label className="field">
                  <span>Excluded Files (comma-separated)</span>
                  <input
                    type="text"
                    value={draftSettings.exclusions.excluded_files.join(", ")}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        exclusions: {
                          ...draftSettings.exclusions,
                          excluded_files: e.target.value
                            .split(",")
                            .map((s) => s.trim())
                            .filter(Boolean),
                        },
                      })
                    }
                  />
                </label>

                <label className="field">
                  <span>Excluded Extensions (comma-separated)</span>
                  <input
                    type="text"
                    value={draftSettings.exclusions.excluded_extensions.join(
                      ", "
                    )}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        exclusions: {
                          ...draftSettings.exclusions,
                          excluded_extensions: e.target.value
                            .split(",")
                            .map((s) => s.trim())
                            .filter(Boolean),
                        },
                      })
                    }
                  />
                </label>
              </>
            ) : null}

            {settingsTab === "monitoring" ? (
              <>
                <label className="checkbox-row">
                  <input
                    type="checkbox"
                    checked={draftSettings.monitoring_enabled}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        monitoring_enabled: e.target.checked,
                      })
                    }
                  />
                  <span>Enable live filesystem monitoring (inotify)</span>
                </label>

                <label className="field">
                  <span>Sync Debounce Window (ms, 50–5000)</span>
                  <input
                    type="number"
                    min={50}
                    max={5000}
                    value={draftSettings.debounce_ms}
                    onChange={(e) =>
                      setDraftSettings({
                        ...draftSettings,
                        debounce_ms: Number(e.target.value) || 250,
                      })
                    }
                  />
                </label>

                <div className="notice-box">
                  <strong>Active Watchers:</strong>{" "}
                  {syncStatus.roots.filter((r) => r.watch_active).length} /{" "}
                  {roots.length} roots •{" "}
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => setView("folders")}
                  >
                    Open Folder Dashboard
                  </button>
                </div>
              </>
            ) : null}

            {settingsTab === "about" ? (
              <>
                <div className="notice-box">
                  <strong>Findora v0.1.0</strong> — Offline Local Semantic
                  Filesystem Search
                  <br />
                  <span>
                    All indexing, SQLite FTS5/vector storage, AST parsing, and
                    ONNX inference run 100% locally. Findora never sends file
                    contents, queries, or telemetry over the network.
                  </span>
                </div>

                <div className="settings-actions">
                  <button
                    type="button"
                    className="icon-btn"
                    onClick={() => {
                      setFeedback(null);
                      void invoke<string>("export_diagnostics")
                        .then(async (json) => {
                          setDiagnosticsJson(json);
                          if (navigator.clipboard) {
                            await navigator.clipboard.writeText(json);
                          }
                          setFeedback(
                            "Redacted diagnostics generated and copied to clipboard."
                          );
                        })
                        .catch((err: unknown) => setFeedback(String(err)));
                    }}
                  >
                    Export Redacted Diagnostics
                  </button>
                </div>

                {diagnosticsJson ? (
                  <pre className="diagnostics-pre">{diagnosticsJson}</pre>
                ) : null}
              </>
            ) : null}

            <div className="settings-actions">
              <button type="submit" className="primary-btn">
                Save Settings
              </button>
              <button
                type="button"
                className="icon-btn"
                onClick={() => {
                  setView("launcher");
                  focusSearch();
                }}
              >
                Back to Search
              </button>
            </div>

            {feedback ? (
              <div className="notice-box" role="status" aria-live="polite">
                {feedback}
              </div>
            ) : null}
          </form>
        )}
      </main>

      <footer className="status-bar">
        <span>
          <span className={`status-dot ${shortcutStatus.kind}`} />
          {shortcutStatus.kind === "connected"
            ? `${shortcutStatus.trigger}`
            : shortcutStatus.kind === "registering"
              ? "Registering…"
              : "No shortcut"}{" "}
          •{" "}
          {modelStatus?.loaded
            ? `Model ready (${modelStatus.dimensions}d)`
            : "Keyword-only"}
        </span>
        <span>
          {syncStatus.monitoring_enabled
            ? `Sync: On (${syncStatus.roots.filter((r) => r.watch_active).length})`
            : "Sync: Off"}{" "}
          • {roots.length} root(s) • {totalFiles} files • Enter open • Ctrl+K
          actions • Esc hide
        </span>
      </footer>
    </div>
  );
}
