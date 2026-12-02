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
import { UserGuide } from "./UserGuide";
import type {
  EmbeddingIndexStats,
  EmbeddingProgressEvent,
  EntryType,
  ExclusionConfig,
  ExclusionRule,
  ExclusionRuleType,
  LauncherSettings,
  LauncherStatePayload,
  MatchCategory,
  ModelPooling,
  ModelProfile,
  ModelStatus,
  RootSummary,
  RootSyncStatus,
  ScanProgressEvent,
  SearchFilters,
  SearchMode,
  SearchResponse,
  SearchResult,
  ShortcutStatus,
  SwitchModelResponse,
  SyncStatusPayload,
} from "./types";

const DEFAULT_MODEL_PROFILE: ModelProfile = {
  model_id: "BAAI/bge-small-en-v1.5",
  model_dir: null,
  expected_sha256:
    "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
  pooling: "auto",
  normalize: true,
  query_prefix: "Represent this sentence for searching relevant passages: ",
  max_length: 512,
};

const DEFAULT_SETTINGS: LauncherSettings = {
  shortcut: "CTRL+SHIFT+space",
  start_hidden: false,
  hide_on_blur: false,
  hide_after_open: true,
  default_search_mode: "hybrid",
  search_result_limit: 25,
  theme: "dark",
  onboarding_completed: false,
  exclusions: {
    excluded_dirs: [],
    excluded_files: [],
    excluded_extensions: [],
    excluded_prefixes: [],
    rules: [],
  },
  model_dir: null,
  expected_model_sha256:
    "828e1496d7fabb79cfa4dcd84fa38625c0d3d21da474a00f08db0f559940cf35",
  model_profile: DEFAULT_MODEL_PROFILE,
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

const EXAMPLE_QUERIES = [
  "Find my project where I implemented authentication",
  "Where is my networks assignment PDF?",
  "Find the file containing my BFS implementation",
  "Find the document about machine learning experiments",
];

type ViewMode = "launcher" | "folders" | "settings" | "help";
type SettingsTab =
  | "general"
  | "folders"
  | "search"
  | "ai"
  | "exclusions"
  | "shortcuts"
  | "privacy"
  | "about";

interface ResultActionItem {
  id: string;
  label: string;
  hint: string;
  run: (item: SearchResult) => void;
}

function formatTimestamp(ts: number | null): string {
  if (!ts) {
    return "Never";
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

function parentFolderLabel(relPath: string, rootName: string): string {
  const idx = relPath.lastIndexOf("/");
  if (idx <= 0) {
    return rootName;
  }
  return `${rootName}/${relPath.slice(0, idx)}`;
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
  const resultRefs = useRef<(HTMLLIElement | null)[]>([]);

  const [view, setView] = useState<ViewMode>("launcher");
  const [settingsTab, setSettingsTab] = useState<SettingsTab>("general");
  const [onboardingStep, setOnboardingStep] = useState(1);

  const [query, setQuery] = useState("");
  const [filters, setFilters] = useState<SearchFilters>(EMPTY_FILTERS);
  const [searchMode, setSearchMode] = useState<SearchMode>("hybrid");
  const [extInput, setExtInput] = useState("");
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

  const [actionMenuOpen, setActionMenuOpen] = useState(false);
  const [actionMenuIndex, setActionMenuIndex] = useState(0);
  const [diagnosticsJson, setDiagnosticsJson] = useState<string | null>(null);
  const [feedback, setFeedback] = useState<string | null>(null);

  // Exclusion rule builder state
  const [newRuleType, setNewRuleType] =
    useState<ExclusionRuleType>("file_name");
  const [newRulePattern, setNewRulePattern] = useState("");
  const [newRuleCase, setNewRuleCase] = useState(true);
  const [rulePreview, setRulePreview] = useState<string[] | null>(null);
  const [recPreview, setRecPreview] = useState<ExclusionConfig | null>(null);

  // Model manager draft state
  const [modelDraft, setModelDraft] = useState<ModelProfile>(
    DEFAULT_MODEL_PROFILE
  );
  const [modelTestStatus, setModelTestStatus] = useState<ModelStatus | null>(
    null
  );

  const hasActiveFilters =
    filters.root_id !== null ||
    filters.entry_type !== null ||
    (filters.extension !== null && filters.extension.trim().length > 0);
  const hasActiveSearch = query.trim().length > 0 || hasActiveFilters;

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

  const persistSettings = useCallback((next: LauncherSettings) => {
    return invoke<LauncherSettings>("update_settings", {
      newSettings: next,
    }).then((saved) => {
      setSettings(saved);
      setDraftSettings(saved);
      return saved;
    });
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
        .catch((err: unknown) => setActionFeedback(String(err)));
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
        .catch((err: unknown) => setActionFeedback(String(err)));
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
        .catch((err: unknown) => setActionFeedback(String(err)));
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
        .catch((err: unknown) => setActionFeedback(String(err)));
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
      .catch((err: unknown) => setActionFeedback(String(err)));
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
      .catch((err: unknown) => setActionFeedback(String(err)));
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
        label: "Reveal in Dolphin",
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
        label: "Copy Full Path",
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

  useEffect(() => {
    focusSearch();

    void invoke<LauncherStatePayload>("get_launcher_state")
      .then((payload) => {
        setSettings(payload.settings);
        setDraftSettings(payload.settings);
        setModelDraft(payload.settings.model_profile ?? DEFAULT_MODEL_PROFILE);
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
    if (view !== "folders" && !(view === "settings" && settingsTab === "folders")) {
      return;
    }
    refreshSyncStatus();
    const id = window.setInterval(refreshSyncStatus, 2000);
    return () => window.clearInterval(id);
  }, [refreshSyncStatus, settingsTab, view]);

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

      if (event.key === "F1") {
        event.preventDefault();
        setView((prev) => (prev === "help" ? "launcher" : "help"));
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
      if (
        activeHit &&
        event.ctrlKey &&
        !event.shiftKey &&
        event.key.toLowerCase() === "t"
      ) {
        event.preventDefault();
        handleOpenTerminal(activeHit.absolute_path);
        return;
      }
      if (
        activeHit &&
        event.ctrlKey &&
        event.shiftKey &&
        event.key.toLowerCase() === "c"
      ) {
        event.preventDefault();
        handleCopyPath(activeHit.absolute_path);
        return;
      }
      if (
        activeHit &&
        event.ctrlKey &&
        event.altKey &&
        event.key.toLowerCase() === "c"
      ) {
        event.preventDefault();
        handleCopyRelativePath(activeHit.absolute_path);
        return;
      }

      if (hasActiveSearch && searchResults.length > 0) {
        if (event.key === "ArrowDown") {
          event.preventDefault();
          setSelectedIndex((prev) => (prev + 1) % searchResults.length);
        } else if (event.key === "ArrowUp") {
          event.preventDefault();
          setSelectedIndex(
            (prev) => (prev - 1 + searchResults.length) % searchResults.length
          );
        } else if (event.key === "Enter" && activeHit) {
          event.preventDefault();
          handleOpenResult(activeHit.absolute_path);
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
    refreshEmbStats,
    refreshSyncStatus,
    resultActions,
    searchResults,
    selectedIndex,
    settings,
    view,
  ]);

  const syncByRootId = useMemo(() => {
    const map = new Map<number, RootSyncStatus>();
    for (const st of syncStatus.roots) {
      map.set(st.root_id, st);
    }
    return map;
  }, [syncStatus.roots]);

  const totalFiles = roots.reduce((acc, r) => acc + r.file_count, 0);
  const anyScanning = roots.some((r) => r.status === "scanning");

  const handleSaveSettings = (event: React.FormEvent) => {
    event.preventDefault();
    setFeedback(null);
    void persistSettings(draftSettings)
      .then(() => setFeedback("Settings saved."))
      .catch((err: unknown) => setFeedback(`Failed to save settings: ${String(err)}`));
  };

  const applyRecommendedExclusions = () => {
    void invoke<ExclusionConfig>("get_recommended_exclusions")
      .then((rec) => {
        setRecPreview(rec);
      })
      .catch((err: unknown) => setFeedback(String(err)));
  };

  const confirmRecommendedExclusions = () => {
    if (!recPreview) {
      return;
    }
    const mergedRules = [...draftSettings.exclusions.rules];
    for (const r of recPreview.rules) {
      if (!mergedRules.some((existing) => existing.id === r.id)) {
        mergedRules.push(r);
      }
    }
    const next: LauncherSettings = {
      ...draftSettings,
      exclusions: { ...draftSettings.exclusions, rules: mergedRules },
    };
    void persistSettings(next)
      .then(() => invoke<number>("apply_exclusions_and_reconcile"))
      .then((count) => {
        setRecPreview(null);
        refreshRoots();
        setFeedback(
          `Applied recommended exclusions and updated ${count} indexed folder(s). Original files on disk were not modified.`
        );
      })
      .catch((err: unknown) => setFeedback(String(err)));
  };

  const addUserExclusionRule = () => {
    const pat = newRulePattern.trim();
    if (!pat) {
      return;
    }
    const rule: ExclusionRule = {
      id: `user-${Date.now()}`,
      enabled: true,
      rule_type: newRuleType,
      pattern: pat,
      case_sensitive: newRuleCase,
      description: null,
    };
    const next: LauncherSettings = {
      ...draftSettings,
      exclusions: {
        ...draftSettings.exclusions,
        rules: [...draftSettings.exclusions.rules, rule],
      },
    };
    setNewRulePattern("");
    setRulePreview(null);
    void persistSettings(next)
      .then(() => setFeedback("Exclusion rule added. Click Apply & Update Index to clean matching entries."))
      .catch((err: unknown) => setFeedback(String(err)));
  };

  const toggleRuleEnabled = (ruleId: string) => {
    const next: LauncherSettings = {
      ...draftSettings,
      exclusions: {
        ...draftSettings.exclusions,
        rules: draftSettings.exclusions.rules.map((r) =>
          r.id === ruleId ? { ...r, enabled: !r.enabled } : r
        ),
      },
    };
    void persistSettings(next).catch((err: unknown) => setFeedback(String(err)));
  };

  const removeRule = (ruleId: string) => {
    const next: LauncherSettings = {
      ...draftSettings,
      exclusions: {
        ...draftSettings.exclusions,
        rules: draftSettings.exclusions.rules.filter((r) => r.id !== ruleId),
      },
    };
    void persistSettings(next).catch((err: unknown) => setFeedback(String(err)));
  };

  const renderFoldersManager = () => (
    <div className="panel-content">
      <div className="notice">
        <strong>Indexed Folders:</strong> Findora indexes only the folders you
        explicitly add here. Removing a folder removes it from Findora&apos;s
        index only — your files on disk are never deleted.
      </div>

      <div className="row-actions">
        <button type="button" className="btn-primary" onClick={pickAndAddFolder}>
          Add Folder…
        </button>
        <input
          type="text"
          style={{
            flex: 1,
            padding: "0.4rem 0.65rem",
            borderRadius: 6,
            border: "1px solid var(--border-strong)",
            background: "var(--bg)",
            color: "var(--text)",
          }}
          value={manualPath}
          onChange={(e) => setManualPath(e.target.value)}
          placeholder="/path/to/project/folder"
          aria-label="Folder path"
        />
        <button
          type="button"
          className="btn"
          onClick={() => addRootByPath(manualPath)}
        >
          Add Path
        </button>
      </div>

      <div className="notice">
        <strong>Live Monitoring:</strong>{" "}
        {syncStatus.monitoring_enabled ? "Enabled (inotify)" : "Paused"}{" "}
        <button
          type="button"
          className="btn"
          style={{ marginLeft: "0.5rem" }}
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
          {syncStatus.monitoring_enabled ? "Pause All" : "Enable All"}
        </button>
      </div>

      {rootError ? (
        <div className="notice notice-strong" role="alert">
          {rootError}
        </div>
      ) : null}

      {roots.length === 0 ? (
        <div className="notice">
          No folders selected yet. Click <strong>Add Folder…</strong> above to
          start indexing.
        </div>
      ) : (
        <ul className="list-col">
          {roots.map((root) => {
            const rSync = syncByRootId.get(root.id);
            return (
              <li key={root.id} className="result-card">
                <div className="result-top">
                  <span className="result-name">{root.display_name}</span>
                  <span className="pill">{root.status}</span>
                </div>
                <div className="result-meta-line">{root.path}</div>
                {root.last_error ? (
                  <div className="notice notice-strong">{root.last_error}</div>
                ) : null}
                {rSync?.last_error ? (
                  <div className="notice notice-strong">
                    Sync warning: {rSync.last_error}
                  </div>
                ) : null}
                <div className="result-bottom">
                  <span>
                    {root.file_count} files • {root.dir_count} folders • Last
                    scan: {formatTimestamp(root.last_scan_at)}
                    {rSync
                      ? ` • ${
                          rSync.watch_active
                            ? `Watching (${rSync.watched_dirs} dirs)`
                            : "Watcher stopped"
                        }`
                      : ""}
                    {rSync && rSync.last_sync_at
                      ? ` • Synced ${formatTimestamp(rSync.last_sync_at)}`
                      : ""}
                  </span>
                  <div className="row-actions">
                    {root.paused ? (
                      <button
                        type="button"
                        className="btn"
                        onClick={() => {
                          setRootError(null);
                          void invoke("resume_root", { rootId: root.id })
                            .then(() => {
                              refreshRoots();
                              refreshSyncStatus();
                            })
                            .catch((err: unknown) => setRootError(String(err)));
                        }}
                      >
                        Resume
                      </button>
                    ) : (
                      <>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => {
                            setRootError(null);
                            void invoke("start_root_scan", {
                              rootId: root.id,
                            }).catch((err: unknown) => setRootError(String(err)));
                          }}
                        >
                          Scan
                        </button>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => {
                            setRootError(null);
                            void invoke("trigger_root_reconcile", {
                              rootId: root.id,
                            })
                              .then(refreshSyncStatus)
                              .catch((err: unknown) => setRootError(String(err)));
                          }}
                        >
                          Reconcile
                        </button>
                        <button
                          type="button"
                          className="btn"
                          onClick={() => {
                            setRootError(null);
                            void invoke("pause_root", { rootId: root.id })
                              .then(() => {
                                refreshRoots();
                                refreshSyncStatus();
                              })
                              .catch((err: unknown) => setRootError(String(err)));
                          }}
                        >
                          Pause
                        </button>
                      </>
                    )}
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        setRootError(null);
                        void invoke("remove_root", { rootId: root.id })
                          .then(() => {
                            setRoots((prev) =>
                              prev.filter((r) => r.id !== root.id)
                            );
                            refreshSyncStatus();
                          })
                          .catch((err: unknown) => setRootError(String(err)));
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
    </div>
  );

  const renderExclusionsManager = () => (
    <div className="panel-content">
      <div className="notice notice-strong">
        <strong>Sensitive-File Warning:</strong> Files such as environment
        files (<code>.env</code>), private keys (<code>*.pem</code>,{" "}
        <code>*.key</code>, <code>id_rsa</code>), and credentials may contain
        sensitive information. Findora processes indexed content locally —
        review your exclusions before indexing.
      </div>

      <div className="row-actions">
        <button
          type="button"
          className="btn"
          onClick={applyRecommendedExclusions}
        >
          Review Recommended Exclusions
        </button>
        <button
          type="button"
          className="btn-primary"
          onClick={() => {
            setFeedback(null);
            void invoke<number>("apply_exclusions_and_reconcile")
              .then((count) => {
                refreshRoots();
                setFeedback(
                  `Updated index for ${count} folder(s) using your active exclusion rules. Original files on disk were not modified.`
                );
              })
              .catch((err: unknown) => setFeedback(String(err)));
          }}
        >
          Apply &amp; Update Index
        </button>
      </div>

      {recPreview ? (
        <div className="notice notice-strong">
          <h3>Confirm Recommended Exclusions ({recPreview.rules.length} rules)</h3>
          <p>
            Includes build caches (<code>.git</code>, <code>node_modules</code>,{" "}
            <code>target</code>, <code>.venv</code>) and common secret files (
            <code>.env</code>, <code>.env.*</code>, <code>*.pem</code>,{" "}
            <code>*.key</code>, <code>credentials.json</code>,{" "}
            <code>id_rsa</code>, <code>id_ed25519</code>).
          </p>
          <div className="row-actions">
            <button
              type="button"
              className="btn-primary"
              onClick={confirmRecommendedExclusions}
            >
              Confirm &amp; Apply Recommended Rules
            </button>
            <button
              type="button"
              className="btn"
              onClick={() => setRecPreview(null)}
            >
              Cancel
            </button>
          </div>
        </div>
      ) : null}

      <div className="notice">
        <h3>Add Custom Exclusion Rule</h3>
        <div className="row-actions" style={{ marginTop: "0.4rem" }}>
          <select
            className="filter-select"
            aria-label="Rule type"
            value={newRuleType}
            onChange={(e) =>
              setNewRuleType(e.target.value as ExclusionRuleType)
            }
          >
            <option value="file_name">File Name</option>
            <option value="dir_name">Directory Name</option>
            <option value="extension">Extension</option>
            <option value="glob">Glob Pattern (* / ?)</option>
            <option value="exact_path">Exact Relative Path</option>
          </select>
          <input
            type="text"
            className="filter-input"
            style={{ flex: 1, width: "auto" }}
            value={newRulePattern}
            onChange={(e) => setNewRulePattern(e.target.value)}
            placeholder="e.g. .env, *.log, secrets/, private/keys.txt"
            aria-label="Exclusion pattern"
          />
          <label className="checkbox-row" style={{ fontSize: "0.76rem" }}>
            <input
              type="checkbox"
              checked={newRuleCase}
              onChange={(e) => setNewRuleCase(e.target.checked)}
            />
            <span>Case-sensitive</span>
          </label>
          <button
            type="button"
            className="btn"
            onClick={() => {
              if (!newRulePattern.trim()) {
                return;
              }
              void invoke<string[]>("preview_exclusion_rule", {
                rule: {
                  id: "preview",
                  enabled: true,
                  rule_type: newRuleType,
                  pattern: newRulePattern.trim(),
                  case_sensitive: newRuleCase,
                  description: null,
                },
              })
                .then(setRulePreview)
                .catch((err: unknown) => setFeedback(String(err)));
            }}
          >
            Preview
          </button>
          <button
            type="button"
            className="btn-primary"
            onClick={addUserExclusionRule}
          >
            Add Rule
          </button>
        </div>
        {rulePreview ? (
          <div style={{ marginTop: "0.5rem" }}>
            <strong>Preview matches ({rulePreview.length} shown):</strong>{" "}
            {rulePreview.length === 0
              ? "No files in your indexed folders match this rule."
              : rulePreview.slice(0, 8).join(", ")}
          </div>
        ) : null}
      </div>

      {draftSettings.exclusions.rules.length === 0 ? (
        <div className="notice">
          <strong>No exclusion rules active.</strong> All files in your selected
          folders (including <code>.env</code> and config files) will be
          indexed.
        </div>
      ) : (
        <ul className="list-col">
          {draftSettings.exclusions.rules.map((rule) => (
            <li key={rule.id} className="rule-row">
              <div>
                <span className="pill" style={{ marginRight: "0.45rem" }}>
                  {rule.rule_type}
                </span>
                <code>{rule.pattern}</code>{" "}
                {rule.description ? (
                  <span style={{ color: "var(--text-muted)" }}>
                    — {rule.description}
                  </span>
                ) : null}
              </div>
              <div className="row-actions">
                <button
                  type="button"
                  className="btn"
                  onClick={() => toggleRuleEnabled(rule.id)}
                >
                  {rule.enabled ? "Enabled" : "Disabled"}
                </button>
                <button
                  type="button"
                  className="btn"
                  onClick={() => removeRule(rule.id)}
                >
                  Remove
                </button>
              </div>
            </li>
          ))}
        </ul>
      )}
    </div>
  );

  const renderLocalAiManager = () => (
    <div className="panel-content">
      <div className="notice">
        <strong>Active Model:</strong> {modelStatus?.model_id ?? "None"} •{" "}
        {modelStatus?.loaded
          ? `Loaded (${modelStatus.dimensions}d, verified=${String(modelStatus.verified)})`
          : `Not loaded — ${modelStatus?.error ?? "Keyword search remains fully active"}`}
        <br />
        <span>
          Directory: <code>{modelStatus?.model_dir ?? "default"}</code>
        </span>
        {modelStatus?.sha256 ? (
          <>
            <br />
            <span>
              SHA-256: <code>{modelStatus.sha256.slice(0, 16)}…</code>
            </span>
          </>
        ) : null}
        <br />
        <span>
          Vector Index: {embStats.embedded_files} files embedded •{" "}
          {embStats.pending_files} pending • {embStats.total_chunks} chunks
        </span>
        {embProgress ? (
          <div>
            Job: {embProgress.status} ({embProgress.files_processed} files,{" "}
            {embProgress.chunks_embedded} chunks)
          </div>
        ) : null}
      </div>

      <div className="row-actions">
        <button
          type="button"
          className="btn-primary"
          onClick={() => {
            setFeedback(null);
            void invoke("start_embedding_index", { rootId: null }).catch(
              (err: unknown) => setFeedback(String(err))
            );
          }}
        >
          Generate Embeddings
        </button>
        <button
          type="button"
          className="btn"
          onClick={() => void invoke("pause_embedding_index")}
        >
          Pause
        </button>
        <button
          type="button"
          className="btn"
          onClick={() =>
            void invoke("resume_embedding_index").catch((err: unknown) =>
              setFeedback(String(err))
            )
          }
        >
          Resume
        </button>
        <button
          type="button"
          className="btn"
          onClick={() => {
            void invoke<ModelStatus>("unload_model").then((st) => {
              setModelStatus(st);
              setFeedback("Model unloaded from memory.");
            });
          }}
        >
          Unload Model
        </button>
        <button
          type="button"
          className="btn"
          onClick={() => {
            void invoke<ModelStatus>("remove_model_registration").then((st) => {
              setModelStatus(st);
              setModelDraft({
                ...DEFAULT_MODEL_PROFILE,
                expected_sha256: null,
              });
              setFeedback(
                "Model registration cleared. Model files on disk were not deleted."
              );
            });
          }}
        >
          Remove Registration
        </button>
      </div>

      <div className="notice">
        <h3>Configure / Import Local ONNX Model</h3>
        <div
          style={{
            display: "grid",
            gridTemplateColumns: "1fr 1fr",
            gap: "0.55rem",
            marginTop: "0.45rem",
          }}
        >
          <label className="field">
            <span>Model Identifier</span>
            <input
              type="text"
              value={modelDraft.model_id}
              onChange={(e) =>
                setModelDraft({ ...modelDraft, model_id: e.target.value })
              }
            />
          </label>
          <label className="field">
            <span>Local Model Directory (blank = XDG default)</span>
            <input
              type="text"
              value={modelDraft.model_dir ?? ""}
              onChange={(e) =>
                setModelDraft({
                  ...modelDraft,
                  model_dir: e.target.value.trim() ? e.target.value : null,
                })
              }
              placeholder="~/.local/share/findora/models/bge-small-en-v1.5"
            />
          </label>
          <label className="field">
            <span>Expected model.onnx SHA-256 (optional)</span>
            <input
              type="text"
              value={modelDraft.expected_sha256 ?? ""}
              onChange={(e) =>
                setModelDraft({
                  ...modelDraft,
                  expected_sha256: e.target.value.trim()
                    ? e.target.value
                    : null,
                })
              }
              placeholder="Leave blank to accept any local ONNX export"
            />
          </label>
          <label className="field">
            <span>Pooling Strategy</span>
            <select
              value={modelDraft.pooling}
              onChange={(e) =>
                setModelDraft({
                  ...modelDraft,
                  pooling: e.target.value as ModelPooling,
                })
              }
            >
              <option value="auto">Auto (CLS for BGE, Mean otherwise)</option>
              <option value="cls">CLS Token Pooling</option>
              <option value="mean">Mean Pooling</option>
            </select>
          </label>
          <label className="field">
            <span>Query Instruction Prefix (optional)</span>
            <input
              type="text"
              value={modelDraft.query_prefix ?? ""}
              onChange={(e) =>
                setModelDraft({
                  ...modelDraft,
                  query_prefix: e.target.value ? e.target.value : null,
                })
              }
            />
          </label>
          <label className="checkbox-row" style={{ alignSelf: "end" }}>
            <input
              type="checkbox"
              checked={modelDraft.normalize}
              onChange={(e) =>
                setModelDraft({ ...modelDraft, normalize: e.target.checked })
              }
            />
            <span>L2-normalize output vectors</span>
          </label>
        </div>

        <div className="row-actions" style={{ marginTop: "0.65rem" }}>
          <button
            type="button"
            className="btn"
            onClick={() => {
              setFeedback(null);
              void invoke<ModelStatus>("test_model_profile", {
                profile: modelDraft,
              })
                .then((st) => {
                  setModelTestStatus(st);
                  setFeedback(
                    st.loaded
                      ? `Validation passed: ${st.model_id} (${st.dimensions}d) passed sample inference.`
                      : `Validation failed: ${st.error ?? "unknown error"}`
                  );
                })
                .catch((err: unknown) => setFeedback(String(err)));
            }}
          >
            Validate &amp; Test Sample Input
          </button>
          <button
            type="button"
            className="btn-primary"
            onClick={() => {
              setFeedback(null);
              void invoke<SwitchModelResponse>("switch_model_profile", {
                profile: modelDraft,
              })
                .then((res) => {
                  setModelStatus(res.status);
                  refreshEmbStats();
                  setFeedback(
                    res.needs_reembed
                      ? `Switched to ${res.status.model_id} (${res.status.dimensions}d). Incompatible vectors were cleared — click Generate Embeddings to re-embed.`
                      : `Loaded ${res.status.model_id} (${res.status.dimensions}d).`
                  );
                })
                .catch((err: unknown) => setFeedback(String(err)));
            }}
          >
            Save, Load &amp; Switch Model
          </button>
        </div>
        {modelTestStatus && !modelTestStatus.loaded ? (
          <div className="notice notice-strong" style={{ marginTop: "0.5rem" }}>
            {modelTestStatus.error}
          </div>
        ) : null}
      </div>

      <div className="notice">
        <h3>Recommended Models &amp; Compatibility Contract</h3>
        <p>
          Required files in directory: <code>model.onnx</code>,{" "}
          <code>tokenizer.json</code>, <code>config.json</code> (
          <code>hidden_size</code> 64–4096),{" "}
          <code>special_tokens_map.json</code>,{" "}
          <code>tokenizer_config.json</code>.
        </p>
        <table className="table-simple">
          <thead>
            <tr>
              <th>Model</th>
              <th>Dims / RAM</th>
              <th>Support Status</th>
              <th>Notes</th>
            </tr>
          </thead>
          <tbody>
            <tr>
              <td>
                <code>BAAI/bge-small-en-v1.5</code>
              </td>
              <td>384d / ~330 MiB</td>
              <td>Tested &amp; Supported</td>
              <td>Baseline English model; fast CPU inference, CLS pooling.</td>
            </tr>
            <tr>
              <td>
                <code>intfloat/e5-small-v2</code> /{" "}
                <code>BAAI/bge-base-en-v1.5</code>
              </td>
              <td>384d–768d / ~350–650 MiB</td>
              <td>Compatible in Principle (Untested)</td>
              <td>
                Standard ONNX Sentence-Transformer exports with 5 required
                files.
              </td>
            </tr>
            <tr>
              <td>GGUF / PyTorch-only / LLM chat models</td>
              <td>—</td>
              <td>Unsupported</td>
              <td>Missing ONNX encoder graph or tokenizer.json contract.</td>
            </tr>
          </tbody>
        </table>
      </div>
    </div>
  );

  return (
    <div className="app-shell">
      <header className="top-header">
        <div className="brand">
          <span className="brand-title">Findora</span>
          <span className="brand-tagline">Your filesystem, understood.</span>
        </div>
        <nav className="top-nav" aria-label="Primary navigation">
          <button
            type="button"
            className={`nav-btn${view === "launcher" ? " active" : ""}`}
            onClick={() => {
              setView("launcher");
              focusSearch();
            }}
          >
            Search
          </button>
          <button
            type="button"
            className={`nav-btn${view === "folders" ? " active" : ""}`}
            onClick={() => {
              refreshSyncStatus();
              setView("folders");
            }}
          >
            Folders ({roots.length})
          </button>
          <button
            type="button"
            className={`nav-btn${view === "settings" ? " active" : ""}`}
            onClick={() => {
              setDraftSettings(settings);
              refreshEmbStats();
              setView("settings");
            }}
          >
            Settings
          </button>
          <button
            type="button"
            className={`nav-btn${view === "help" ? " active" : ""}`}
            onClick={() => setView("help")}
          >
            Help
          </button>
        </nav>
      </header>

      {view === "launcher" ? (
        <>
          <div className="search-bar">
            <input
              ref={inputRef}
              className="search-input"
              type="text"
              value={query}
              onChange={(e) => setQuery(e.target.value)}
              placeholder="Describe what you remember about a file or project..."
              aria-label="Search query"
              autoFocus
            />
            {query ? (
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setQuery("");
                  focusSearch();
                }}
              >
                Clear
              </button>
            ) : null}
          </div>

          <div className="filter-bar">
            <select
              className="filter-select"
              aria-label="Search mode"
              value={searchMode}
              onChange={(e) => setSearchMode(e.target.value as SearchMode)}
            >
              <option value="hybrid">Hybrid Search</option>
              <option value="keyword_only">Keyword Search</option>
              <option value="semantic_only">Semantic Search</option>
            </select>

            <select
              className="filter-select"
              aria-label="Filter by folder"
              value={filters.root_id ?? ""}
              onChange={(e) =>
                setFilters({
                  ...filters,
                  root_id: e.target.value ? Number(e.target.value) : null,
                })
              }
            >
              <option value="">All Folders</option>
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

            {hasActiveFilters ? (
              <button
                type="button"
                className="btn"
                onClick={() => {
                  setFilters(EMPTY_FILTERS);
                  setExtInput("");
                }}
              >
                Reset Filters
              </button>
            ) : null}

            <span className="filter-meta">
              {searching
                ? "Searching…"
                : searchMeta
                  ? `${searchMeta.total} result(s) • ${searchMeta.ms.toFixed(1)} ms`
                  : `Mode: ${searchMode.replace("_", " ")}`}
            </span>
          </div>
        </>
      ) : null}

      <main className="main-body">
        {view === "launcher" ? (
          <>
            {actionFeedback ? (
              <div className="notice notice-strong" role="status" aria-live="polite">
                {actionFeedback}
              </div>
            ) : null}

            {searchError ? (
              <div className="notice notice-strong" role="alert">
                {searchError}
              </div>
            ) : null}

            {searchMode === "hybrid" && modelStatus && !modelStatus.loaded ? (
              <div className="notice">
                <strong>Keyword search active:</strong> No local embedding model
                is loaded, so conceptual semantic matching is unavailable.{" "}
                <button
                  type="button"
                  className="btn"
                  style={{ marginLeft: "0.4rem" }}
                  onClick={() => {
                    setSettingsTab("ai");
                    setView("settings");
                  }}
                >
                  Configure Local AI
                </button>
              </div>
            ) : null}

            {hasActiveSearch ? (
              roots.length === 0 ? (
                <div className="notice">
                  <strong>No indexed folders yet.</strong> Add a folder to let
                  Findora search its contents.{" "}
                  <button
                    type="button"
                    className="btn-primary"
                    style={{ marginLeft: "0.4rem" }}
                    onClick={() => setView("folders")}
                  >
                    Add Folder
                  </button>
                </div>
              ) : searching && searchResults.length === 0 ? (
                <div className="notice" role="status" aria-live="polite">
                  Searching your local index…
                </div>
              ) : searchResults.length === 0 ? (
                <div className="notice">
                  <strong>No matching files found</strong> for{" "}
                  <code>{query || "selected filters"}</code>. Try different
                  words, broaden your filters, or check your selected folders.
                  {anyScanning
                    ? " Findora is still preparing your files for search."
                    : ""}
                </div>
              ) : (
                <>
                  <ul
                    className="list-col"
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
                            <span className="pill">
                              {item.entry_type === "directory"
                                ? "Folder"
                                : item.extension
                                  ? `.${item.extension}`
                                  : "File"}
                            </span>
                            <span className="result-name">{item.name}</span>
                          </div>
                          <div className="row-actions">
                            <span className="pill pill-inverse">
                              {formatCategory(item.match_category)}
                            </span>
                          </div>
                        </div>

                        <div className="result-meta-line">
                          Parent:{" "}
                          {parentFolderLabel(item.relative_path, item.root_name)}{" "}
                          • Path: {item.relative_path} •{" "}
                          {formatBytes(item.size_bytes)} • Modified:{" "}
                          {formatTimestamp(item.modified_ts)}
                        </div>

                        {item.structured ? (
                          <div className="result-structured">
                            {item.structured.symbol_name
                              ? `${item.structured.language ?? "code"} • ${item.structured.symbol_kind ?? "symbol"} ${item.structured.symbol_name}${item.structured.start_line ? ` (L${item.structured.start_line}–L${item.structured.end_line ?? item.structured.start_line})` : ""}`
                              : item.structured.section_heading
                                ? `${item.structured.page_number ? `Page ${item.structured.page_number} • ` : ""}Heading: ${item.structured.section_heading}`
                                : null}
                          </div>
                        ) : null}

                        {item.snippet ? (
                          <div className="result-snippet">
                            {renderHighlightedSnippet(item.snippet)}
                          </div>
                        ) : null}

                        <div className="result-bottom">
                          <span>
                            {item.match_reason
                              ? `Matched: ${item.match_reason}`
                              : ""}
                          </span>
                          <div
                            className="row-actions"
                            onClick={(e) => e.stopPropagation()}
                          >
                            <button
                              type="button"
                              className="btn"
                              onClick={() =>
                                handleOpenResult(item.absolute_path)
                              }
                            >
                              Open
                            </button>
                            <button
                              type="button"
                              className="btn"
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
                    <div className="action-menu-wrap">
                      <div
                        className="action-menu"
                        role="menu"
                        aria-label="Result actions"
                      >
                        <div className="action-menu-header">
                          <span>
                            Actions for{" "}
                            <strong>
                              {searchResults[selectedIndex].name}
                            </strong>
                          </span>
                          <span className="kbd">Esc</span>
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
                            <span className="kbd">{act.hint}</span>
                          </button>
                        ))}
                      </div>
                    </div>
                  ) : null}
                </>
              )
            ) : (
              <>
                {!settings.onboarding_completed ? (
                  <section
                    className="onboarding-card"
                    aria-label="Getting Started"
                  >
                    <div className="onboarding-header">
                      <h2>Welcome to Findora</h2>
                      <button
                        type="button"
                        className="btn"
                        onClick={() =>
                          void persistSettings({
                            ...settings,
                            onboarding_completed: true,
                          })
                        }
                      >
                        Dismiss Guide
                      </button>
                    </div>
                    <div className="stepper">
                      {[
                        "1. Welcome",
                        "2. Folders",
                        "3. Exclusions",
                        "4. Local AI",
                        "5. Indexing",
                        "6. First Search",
                      ].map((label, i) => {
                        const stepNum = i + 1;
                        return (
                          <button
                            key={label}
                            type="button"
                            className={`step-pill${onboardingStep === stepNum ? " current" : stepNum < onboardingStep ? " done" : ""}`}
                            onClick={() => setOnboardingStep(stepNum)}
                          >
                            {label}
                          </button>
                        );
                      })}
                    </div>

                    {onboardingStep === 1 ? (
                      <div>
                        <p>
                          Findora helps you find files and projects by
                          describing what you remember about them. Everything
                          stays on your computer — only folders you choose are
                          indexed, and nothing is ever uploaded.
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={() => setOnboardingStep(2)}
                          >
                            Next: Select Folders →
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {onboardingStep === 2 ? (
                      <div>
                        <p>
                          Choose one or more project or document folders.
                          Findora only indexes locations you select ({roots.length}{" "}
                          selected so far).
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={pickAndAddFolder}
                          >
                            Add Folder…
                          </button>
                          <button
                            type="button"
                            className="btn"
                            onClick={() => setOnboardingStep(3)}
                          >
                            Next: Exclusions →
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {onboardingStep === 3 ? (
                      <div>
                        <p>
                          By default, Findora does not silently hide any files
                          (including <code>.env</code>). Files like passwords,
                          API keys, and private keys should be excluded if you
                          do not want them indexed.
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn"
                            onClick={() => {
                              setSettingsTab("exclusions");
                              setView("settings");
                            }}
                          >
                            Review Exclusions
                          </button>
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={() => setOnboardingStep(4)}
                          >
                            Next: Local AI →
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {onboardingStep === 4 ? (
                      <div>
                        <p>
                          Keyword search works immediately. Adding a local ONNX
                          embedding model improves conceptual natural-language
                          search, completely offline. You can skip this step and
                          add a model later.
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn"
                            onClick={() => {
                              setSettingsTab("ai");
                              setView("settings");
                            }}
                          >
                            Configure Local AI
                          </button>
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={() => setOnboardingStep(5)}
                          >
                            Skip / Next →
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {onboardingStep === 5 ? (
                      <div>
                        <p>
                          {roots.length === 0
                            ? "Add a folder in Step 2 to begin indexing."
                            : anyScanning
                              ? `Findora is preparing your files for search (${totalFiles} files discovered so far).`
                              : `Ready! ${roots.length} folder(s) and ${totalFiles} file(s) indexed.`}
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={() => setOnboardingStep(6)}
                          >
                            Next: First Search →
                          </button>
                        </div>
                      </div>
                    ) : null}

                    {onboardingStep === 6 ? (
                      <div>
                        <p>
                          Type a description or filename in the search bar above,
                          or try an example below.
                        </p>
                        <div className="row-actions">
                          <button
                            type="button"
                            className="btn-primary"
                            onClick={() => {
                              void persistSettings({
                                ...settings,
                                onboarding_completed: true,
                              });
                              focusSearch();
                            }}
                          >
                            Finish Onboarding
                          </button>
                        </div>
                      </div>
                    ) : null}
                  </section>
                ) : null}

                {roots.length === 0 ? (
                  <div className="notice">
                    <strong>No folders indexed yet.</strong> Add a folder to let
                    Findora search its contents.{" "}
                    <button
                      type="button"
                      className="btn"
                      style={{ marginLeft: "0.4rem" }}
                      onClick={() => setView("folders")}
                    >
                      Open Folders
                    </button>
                  </div>
                ) : anyScanning ? (
                  <div className="notice">
                    <strong>Indexing in progress:</strong> Findora is preparing
                    your files for search. You can already search completed
                    entries.
                  </div>
                ) : null}

                <div className="notice">
                  <strong>Try describing what you remember:</strong>
                  <ul className="example-list">
                    {EXAMPLE_QUERIES.map((ex) => (
                      <li key={ex}>
                        <button
                          type="button"
                          className="example-btn"
                          onClick={() => {
                            setQuery(ex);
                            focusSearch();
                          }}
                        >
                          &ldquo;{ex}&rdquo;
                        </button>
                      </li>
                    ))}
                  </ul>
                </div>
              </>
            )}
          </>
        ) : view === "folders" ? (
          renderFoldersManager()
        ) : view === "help" ? (
          <UserGuide
            onClose={() => {
              setView("launcher");
              focusSearch();
            }}
          />
        ) : (
          <div className="split-layout">
            <nav className="side-nav" aria-label="Settings sections">
              {(
                [
                  ["general", "General"],
                  ["folders", "Indexed Folders"],
                  ["search", "Search"],
                  ["ai", "Local AI"],
                  ["exclusions", "Exclusions"],
                  ["shortcuts", "Keyboard Shortcuts"],
                  ["privacy", "Privacy & Diagnostics"],
                  ["about", "About Findora"],
                ] as [SettingsTab, string][]
              ).map(([tabId, label]) => (
                <button
                  key={tabId}
                  type="button"
                  role="tab"
                  aria-selected={settingsTab === tabId}
                  className="side-tab"
                  onClick={() => setSettingsTab(tabId)}
                >
                  {label}
                </button>
              ))}
            </nav>

            <form className="panel-content" onSubmit={handleSaveSettings}>
              {feedback ? (
                <div className="notice notice-strong" role="status" aria-live="polite">
                  {feedback}
                </div>
              ) : null}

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
                  <div className="row-actions">
                    <button type="submit" className="btn-primary">
                      Save Settings
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={retryShortcut}
                    >
                      Retry Portal Registration
                    </button>
                    <button
                      type="button"
                      className="btn"
                      onClick={() => {
                        void persistSettings({
                          ...settings,
                          onboarding_completed: false,
                        }).then(() => {
                          setOnboardingStep(1);
                          setView("launcher");
                        });
                      }}
                    >
                      Restart Onboarding Guide
                    </button>
                  </div>
                </>
              ) : null}

              {settingsTab === "folders" ? renderFoldersManager() : null}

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
                      <option value="keyword_only">
                        Keyword &amp; Metadata Only
                      </option>
                      <option value="semantic_only">
                        Semantic Vectors Only
                      </option>
                    </select>
                  </label>
                  <label className="field">
                    <span>Maximum Results Per Query (5–100)</span>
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
                  <div className="row-actions">
                    <button type="submit" className="btn-primary">
                      Save Search Settings
                    </button>
                  </div>
                </>
              ) : null}

              {settingsTab === "ai" ? renderLocalAiManager() : null}

              {settingsTab === "exclusions" ? renderExclusionsManager() : null}

              {settingsTab === "shortcuts" ? (
                <div className="notice">
                  <h3>Keyboard Shortcuts</h3>
                  <table className="table-simple">
                    <thead>
                      <tr>
                        <th>Shortcut</th>
                        <th>Action</th>
                      </tr>
                    </thead>
                    <tbody>
                      <tr>
                        <td>
                          <span className="kbd">{settings.shortcut}</span>
                        </td>
                        <td>Toggle Findora launcher (Wayland GlobalShortcuts)</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">↑</span> /{" "}
                          <span className="kbd">↓</span>
                        </td>
                        <td>Move selection through search results</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Enter</span>
                        </td>
                        <td>Open selected file or folder</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Ctrl+K</span> /{" "}
                          <span className="kbd">Shift+Enter</span>
                        </td>
                        <td>Open Result Action Menu</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Ctrl+Enter</span>
                        </td>
                        <td>Reveal selected item in Dolphin</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Ctrl+T</span>
                        </td>
                        <td>Open terminal in containing directory</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Ctrl+Shift+C</span> /{" "}
                          <span className="kbd">Ctrl+Alt+C</span>
                        </td>
                        <td>Copy full path / Copy relative path</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Ctrl+,</span> /{" "}
                          <span className="kbd">Ctrl+Shift+F</span> /{" "}
                          <span className="kbd">F1</span>
                        </td>
                        <td>Settings / Folders / User Guide</td>
                      </tr>
                      <tr>
                        <td>
                          <span className="kbd">Esc</span>
                        </td>
                        <td>Close menu / Return to search / Clear / Hide</td>
                      </tr>
                    </tbody>
                  </table>
                </div>
              ) : null}

              {settingsTab === "privacy" ? (
                <>
                  <div className="notice">
                    <strong>Offline &amp; Privacy Guarantee:</strong> Findora
                    runs 100% locally. Indexed text, file paths, and queries
                    never leave your computer. Exported diagnostics mask your
                    home directory and username.
                  </div>
                  <div className="row-actions">
                    <button
                      type="button"
                      className="btn-primary"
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

              {settingsTab === "about" ? (
                <div className="notice">
                  <h3>Findora v0.1.1 — Your filesystem, understood.</h3>
                  <p>
                    A fully offline, local-first semantic filesystem search and
                    navigation utility for Linux (KDE Plasma 6 Wayland /
                    Debian-based systems).
                  </p>
                  <p>
                    No telemetry. No cloud APIs. Original files are never
                    modified or deleted.
                  </p>
                  <button
                    type="button"
                    className="btn"
                    onClick={() => setView("help")}
                  >
                    Open User Guide
                  </button>
                </div>
              ) : null}
            </form>
          </div>
        )}
      </main>

      <footer className="status-bar">
        <span>
          Shortcut:{" "}
          {shortcutStatus.kind === "connected"
            ? shortcutStatus.trigger
            : shortcutStatus.kind === "registering"
              ? "Registering…"
              : "Unavailable"}{" "}
          •{" "}
          {modelStatus?.loaded
            ? `Model: ${modelStatus.model_id} (${modelStatus.dimensions}d)`
            : "Model: None (Keyword-only)"}
        </span>
        <span>
          {syncStatus.monitoring_enabled
            ? `Sync: On (${syncStatus.roots.filter((r) => r.watch_active).length})`
            : "Sync: Off"}{" "}
          • {roots.length} folder(s) • {totalFiles} file(s) • Ctrl+K actions •
          F1 help
        </span>
      </footer>
    </div>
  );
}
